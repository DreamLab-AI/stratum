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
//! 2. on a node with pods the claim a backup holds is taken, once the
//!    caller is the administrator and the request is well formed (409
//!    while a backup or an archive runs); without pods the core lock a
//!    backup holds for its whole run is the exclusion;
//! 3. in one store transaction: the replay check, the administrator check,
//!    the rename of the backup to `.deleting-<name>` (404 when there is no
//!    such backup, 409 when the entry is a link or not a directory), the
//!    `backup.deleted` audit record and its stored response, the commit;
//! 4. the tombstone is removed by descriptor, links unlinked and never
//!    followed.
//!
//! A stop after step 3's rename and before its commit leaves the backup
//! out of every listing and unrecorded; the same operation sent again
//! finds it and records the deletion. A stop after the commit leaves the
//! record and a tombstone; the same operation sent again answers with the
//! stored response and removes the tombstone, writing nothing more. A
//! half-removed tree is never listed, because the listing knows no
//! tombstone.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use stratum_node_core::{BackupList, DeleteBackupRequest, DeleteBackupResponse, UnixTime};
use stratum_store::{BackupDeleteError, Mutation, StoredResponse};

use super::admin::BackupRunning;
use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::lifecycle::check_node;
use super::{blocking, parse_body, Ctx};
use crate::backup::is_backup_name;
use crate::backups::{self, BackupDeleteStage, DeleteRefusal};
use crate::server::{App, Core};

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

/// `POST /api/v1/backups/delete`: order as the other administrator routes:
/// signature, administrator, stored response by event ID, body and `node`,
/// the name's grammar, then the store, which answers a resend of the
/// operation from its stored response and refuses any other reuse of the
/// ID.
fn handle_delete(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let verified = match ctx.authenticate_mutation(&core.store, now, require_admin)? {
        Mutating::Stored(response) => {
            // The same signed request again: the stored answer, after the
            // removal it recorded is finished.
            let name = parse_body::<DeleteBackupRequest>(ctx).ok().map(|r| r.name);
            let backup_dir = backup_dir(&core);
            drop(core);
            finish(&backup_dir, name.as_deref())?;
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
    // On a node with pods, the claim a backup or an archive holds for its
    // run is taken now, after the caller is known to be the administrator
    // and the request well formed, so a stranger cannot make a backup
    // refuse; a node without pods has the core lock a backup holds for its
    // whole run. The claim is not waited for: a backup holds it while it
    // waits for the core lock this request holds.
    let claim = app
        .pods
        .as_ref()
        .map(|pods| {
            BackupRunning::claim(&pods.backup_running)
                .ok_or_else(|| ApiError::conflict("a backup or an archive is already running"))
        })
        .transpose()?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(req.operation_id);
    let backup_dir = backup_dir(&core);
    let fault = &app.backup_testing.delete_fault;
    let Core { store, .. } = &mut *core;
    let outcome = store
        .record_backup_deleted(
            &mutation,
            &req.name,
            || {
                let checkpoint =
                    backups::take_out_of_service(&backup_dir, &req.name, &app.node_did)?;
                if backups::fires(fault, BackupDeleteStage::AfterRename) {
                    return Err(DeleteRefusal::Injected);
                }
                Ok(checkpoint)
            },
            |audit_sequence| {
                let response: StoredResponse = stored_json(
                    StatusCode::OK,
                    &DeleteBackupResponse {
                        deleted: true,
                        name: req.name.clone(),
                        audit_sequence,
                    },
                );
                response
            },
        )
        .map_err(delete_error)?;
    // The record is committed, or the answer is a replay: the core lock is
    // no longer needed for the removal, which can take long on a node with
    // pods; the claim, where there is one, is kept.
    drop(core);
    if backups::fires(fault, BackupDeleteStage::AfterRecord) {
        return Err(ApiError::internal(&"injected stop after the audit record"));
    }
    finish(&backup_dir, Some(&req.name))?;
    drop(claim);
    Ok(from_stored(outcome.response().clone()))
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
        BackupDeleteError::Effect(DeleteRefusal::NotFound) => ApiError::not_found(),
        BackupDeleteError::Effect(DeleteRefusal::NotABackup) => {
            ApiError::conflict("that entry is not a backup directory this node can delete")
        }
        BackupDeleteError::Effect(DeleteRefusal::Io(err)) => ApiError::internal(&err),
        BackupDeleteError::Effect(DeleteRefusal::Injected) => {
            ApiError::internal(&"injected stop after the rename")
        }
        BackupDeleteError::Database(err) => ApiError::internal(&err),
        _ => ApiError::internal(&"unknown store refusal"),
    }
}
