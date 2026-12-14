//! Administrator routes over the backups the node holds (Step 5, slice 5a):
//!
//! - `GET /api/v1/backups`: the finished backups in the backup directory,
//!   newest first, with whether each one's signed manifest verifies for
//!   this node. Nothing secret.
//! - `POST /api/v1/backups/delete`: the administrator's signed deletion of
//!   one backup, with an `operation_id`.
//!
//! The deletion's order, and what a stop at each point leaves:
//!
//! 1. the name is checked against the grammar of the names the node gives a
//!    published backup (400 before the filesystem is touched);
//! 2. the name's claim is taken: one deletion of a name runs at a time, on a
//!    node with pods or without (409 while another runs; nothing is
//!    written);
//! 3. in one store transaction: the replay check (a resend never needs more
//!    than the name's claim), the administrator check, then, on a node with
//!    pods, the claim a backup or an archive holds (409 while one runs;
//!    without pods the core lock a backup holds for its whole run is the
//!    exclusion), the rename of the backup to `.deleting-<name>` (404 when
//!    there is no such backup, 409 when the entry is a link or not a
//!    directory), the `backup.deleted` audit record and its stored
//!    response, the commit. If the record cannot be written for a reason
//!    that is not a crash, the rename is reversed;
//! 4. the tombstone is removed by descriptor, links unlinked and never
//!    followed, at any depth.
//!
//! A stop (a crash) after step 3's rename and before its commit leaves the
//! backup out of every listing and unrecorded; the next deletion of that
//! name, under any operation ID, records it and removes it, and at the next
//! start the node puts it back as a backup unless a deletion was recorded.
//! A stop after the commit leaves the record and a tombstone; the same
//! operation sent again answers with the stored response and removes the
//! tombstone; a new operation for that name finishes the removal, writes no
//! second record and answers 404 naming the record that holds the
//! deletion; the next start finishes it too. A half-removed tree is never
//! listed, because the listing knows no tombstone.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use stratum_node_core::{BackupList, DeleteBackupRequest, DeleteBackupResponse, UnixTime};
use stratum_store::{BackupDeleteError, BackupDeletion, Mutation, StoredResponse};

use super::admin::BackupRunning;
use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::lifecycle::check_node;
use super::{blocking, parse_body, Ctx};
use crate::backup::is_backup_name;
use crate::backups::{self, BackupDeleteStage, DeleteRefusal};
use crate::server::{App, Core};

use std::collections::HashSet;
use std::sync::Mutex;

pub(super) fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/backups", get(list_backups))
        .route("/api/v1/backups/delete", post(delete_backup))
}

async fn list_backups(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| {
        let backup_dir = {
            let core = app.core();
            ctx.authenticate_admin(&core.store, now)?;
            core.runtime.running.config().backup_dir().to_path_buf()
        };
        let backups =
            backups::list(&backup_dir, &app.node_did).map_err(|e| ApiError::internal(&e))?;
        Ok(json(StatusCode::OK, &BackupList { backups }))
    })
    .await
}

async fn delete_backup(State(app): State<App>, Extension(ctx): Ctx) -> Response {
    blocking(app, move |app, now| handle_delete(app, &ctx, now)).await
}

/// The claim on one backup name for the life of a deletion, released on
/// every path out.
struct NameClaim<'a> {
    set: &'a Mutex<HashSet<String>>,
    name: String,
}

impl<'a> NameClaim<'a> {
    fn take(set: &'a Mutex<HashSet<String>>, name: &str) -> Result<Self, ApiError> {
        let mut held = set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.insert(name.to_owned()) {
            Ok(Self {
                set,
                name: name.to_owned(),
            })
        } else {
            Err(ApiError::conflict(
                "that backup is being deleted by another request",
            ))
        }
    }
}

impl Drop for NameClaim<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.name);
    }
}

/// Tells a test's hook the deletion has reached `stage`, and whether an
/// injected stop is set for it.
fn reached(app: &App, stage: BackupDeleteStage) -> bool {
    if let Some(hook) = &app.backup_testing.delete_hook {
        (hook.0)(stage);
    }
    backups::fires(&app.backup_testing.delete_fault, stage)
}

/// `POST /api/v1/backups/delete`: order as the other administrator routes:
/// signature, administrator, stored response by event ID, body and `node`,
/// the name's grammar, the name's claim, then the store, which answers a
/// resend of the operation from its stored response and refuses any other
/// reuse of the ID.
fn handle_delete(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => {
            // The same signed request again: the stored answer, after the
            // removal it recorded is finished.
            let name = parse_body::<DeleteBackupRequest>(ctx)
                .ok()
                .map(|r| r.name)
                .filter(|name| is_backup_name(name));
            let backup_dir = backup_dir(&core);
            drop(core);
            if let Some(name) = name {
                let _claim = NameClaim::take(&app.deleting, &name)?;
                finish(&backup_dir, Some(&name))?;
            }
            return Ok(from_stored(response));
        }
        Mutating::Fresh(verified) => verified,
    };
    let req: DeleteBackupRequest = parse_body(ctx)?;
    check_node(app, &req.node)?;
    if !is_backup_name(&req.name) {
        return Err(ApiError::bad_request(
            "name is not the name of a backup this node made",
        ));
    }
    // One deletion of a name at a time, with or without pods, from before
    // the rename until the files are gone. Taken once the caller is known to
    // be the administrator and the request well formed, and not waited for.
    let _name_claim = NameClaim::take(&app.deleting, &req.name)?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(req.operation_id);
    let backup_dir = backup_dir(&core);
    // On a node with pods the claim a backup or an archive holds for its
    // run is taken inside the store's step, after the replay and
    // administrator checks, so a resend of a finished operation never needs
    // it and a stranger cannot make a backup refuse; without pods the core
    // lock a backup holds for its whole run is the exclusion. The claim is
    // not waited for: a backup holds it while it waits for the core lock
    // this request holds.
    let mut pod_claim: Option<BackupRunning<'_>> = None;
    let mut put_back_failed: Option<String> = None;
    let Core { store, .. } = &mut *core;
    let result = store.record_backup_deleted(
        &mutation,
        &req.name,
        || {
            if let Some(pods) = &app.pods {
                pod_claim = Some(
                    BackupRunning::claim(&pods.backup_running).ok_or(DeleteRefusal::Busy)?,
                );
            }
            let taken = backups::take_out_of_service(&backup_dir, &req.name, &app.node_did)?;
            if reached(app, BackupDeleteStage::AfterRename) {
                return Err(DeleteRefusal::Injected);
            }
            Ok(taken)
        },
        || {
            if let Err(err) = backups::put_back(&backup_dir, &req.name) {
                tracing::error!(directory = %req.name, error = %err, "could not put a backup back after its deletion failed");
                put_back_failed = Some(err.to_string());
            }
        },
        |audit_sequence| {
            if reached(app, BackupDeleteStage::BeforeCommit) {
                return Err(DeleteRefusal::Injected);
            }
            let response: StoredResponse = stored_json(
                StatusCode::OK,
                &DeleteBackupResponse {
                    deleted: true,
                    name: req.name.clone(),
                    audit_sequence,
                },
            );
            Ok(response)
        },
    );
    // The record is committed, the answer is a replay, or nothing was
    // written: the core lock is no longer needed, and the removal can take
    // long. The claims, where there are any, are kept until it is done.
    drop(core);
    let deletion = match result {
        Ok(deletion) => deletion,
        Err(error) => {
            return Err(match put_back_failed {
                Some(why) => ApiError::internal_saying(
                    &why,
                    format!(
                        "the deletion could not be recorded and the backup could not be put back: it is held as .deleting-{} and is not listed; send the same request again",
                        req.name
                    ),
                ),
                None => delete_error(error),
            });
        }
    };
    match deletion {
        BackupDeletion::Recorded(outcome) => {
            if reached(app, BackupDeleteStage::AfterRecord) {
                return Err(ApiError::internal(&"injected stop after the audit record"));
            }
            finish(&backup_dir, Some(&req.name))?;
            drop(pod_claim);
            Ok(from_stored(outcome.response().clone()))
        }
        BackupDeletion::AlreadyRecorded { sequence } => {
            finish(&backup_dir, Some(&req.name))?;
            drop(pod_claim);
            Err(ApiError::not_found_because(format!(
                "that backup was already deleted (audit record {sequence}); its removal is now finished"
            )))
        }
        _ => Err(ApiError::internal(&"unknown store outcome")),
    }
}

fn backup_dir(core: &Core) -> std::path::PathBuf {
    core.runtime.running.config().backup_dir().to_path_buf()
}

/// Removes the tombstone of `name`, if the request named one.
fn finish(backup_dir: &std::path::Path, name: Option<&str>) -> Result<(), ApiError> {
    if let Some(name) = name {
        backups::remove_tombstone(backup_dir, name).map_err(|e| ApiError::internal(&e))?;
    }
    Ok(())
}

fn delete_error(err: BackupDeleteError<DeleteRefusal>) -> ApiError {
    match err {
        BackupDeleteError::NotBound => ApiError::forbidden("no administrator is bound"),
        BackupDeleteError::NotAdministrator => {
            ApiError::forbidden("signer is not the administrator")
        }
        BackupDeleteError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        BackupDeleteError::Effect(DeleteRefusal::NotFound) => {
            ApiError::not_found_because("no backup of that name is held")
        }
        BackupDeleteError::Effect(DeleteRefusal::NotABackup) => {
            ApiError::conflict("that entry is not a backup directory this node can delete")
        }
        BackupDeleteError::Effect(DeleteRefusal::BothPresent) => ApiError::conflict(
            "both the backup and a .deleting- directory of its name exist, so the node cannot tell which is the backup; remove the .deleting- directory from the host once you are sure it is a stale copy",
        ),
        BackupDeleteError::Effect(DeleteRefusal::Busy) => {
            ApiError::conflict("a backup or an archive is already running")
        }
        BackupDeleteError::Effect(DeleteRefusal::Io(err)) => ApiError::internal(&err),
        BackupDeleteError::Effect(DeleteRefusal::Injected) => {
            ApiError::internal(&"injected stop")
        }
        BackupDeleteError::Database(err) => ApiError::internal(&err),
        _ => ApiError::internal(&"unknown store refusal"),
    }
}
