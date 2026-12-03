//! Administrator routes: config read and apply, audit checkpoint, backup.

use std::path::PathBuf;

use axum::http::StatusCode;
use axum::response::Response;
use stratum_node_config::{preview as preview_changes, ApplyClass};
use stratum_node_core::{Revision, UnixTime};
use stratum_signer::PqRecipient;
use stratum_store::{Actor, ApplyError, AuditDetail, Mutation, OperationError, Outcome};

use super::bootstrap::project;
use super::context::{require_admin, Mutating, RequestCtx};
use super::error::{from_stored, json, stored_json, ApiError};
use super::parse_body;
use super::wire::{
    self, ApplyRequest, ApplyResponse, BackupRequest, BackupResponse, CheckpointResponse,
    ConfigResponse,
};
use crate::backup::{self, BACKUP_CREATED_ACTION, BACKUP_REFUSED_ACTION};
use crate::configs;
use crate::server::{App, Core};

fn apply_error(err: ApplyError) -> ApiError {
    match err {
        ApplyError::NotBound => ApiError::forbidden("no administrator is bound"),
        ApplyError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        ApplyError::Stale { .. } => ApiError::conflict("base revision is not the head"),
        ApplyError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

fn operation_error(err: OperationError) -> ApiError {
    match err {
        OperationError::NotBound => ApiError::forbidden("no administrator is bound"),
        OperationError::NotAdministrator => ApiError::forbidden("signer is not the administrator"),
        OperationError::OperationConflict(_) => {
            ApiError::conflict("operation id was used for a different request")
        }
        other => ApiError::internal(&other),
    }
}

/// `GET /api/v1/config`.
pub(super) fn config(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    let store = &core.store;
    ctx.authenticate_admin(store, now)?;
    let head = store.head_revision().map_err(|e| ApiError::internal(&e))?;
    let active = store
        .active_revision()
        .map_err(|e| ApiError::internal(&e))?
        .unwrap_or(Revision::new(0));
    let text = store
        .config_text(head)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(|| ApiError::internal(&"head revision has no text"))?;
    let doc = configs::parse_stored(&text)
        .ok_or_else(|| ApiError::internal(&"stored configuration does not validate"))?;
    Ok(json(
        StatusCode::OK,
        &ConfigResponse {
            head_revision: head,
            active_revision: active,
            public_config_hash: doc.public_hash().to_hex(),
            config: doc.public_config(),
            text,
        },
    ))
}

/// `POST /api/v1/config/apply` (E1.4, E1.8, E1.10).
pub(super) fn apply(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let Core { store, runtime } = &mut *core;
    let verified = match ctx.authenticate_mutation(store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: ApplyRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    let base_text = configs::revision_text(store, request.base_revision)
        .map_err(|e| ApiError::internal(&e))?
        .ok_or_else(|| ApiError::conflict("base revision does not exist"))?;
    let changes = wire::changes(request.changes);
    let result = preview_changes(&base_text, &changes)
        .map_err(|err| ApiError::invalid(wire::preview_error_list(&err)))?;
    let class = result.strictest_apply_class();
    let errors = wire::validation_error_list(result.errors());
    let Some(doc) = result.into_document() else {
        return Err(ApiError::invalid(errors));
    };
    let activates =
        configs::strictest_difference(&runtime.running, &doc).is_none_or(|c| c == ApplyClass::Live);
    let hash = doc.public_hash().to_hex();
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let outcome = store
        .apply_config(&mutation, request.base_revision, doc.text(), |applied| {
            stored_json(
                StatusCode::OK,
                &ApplyResponse {
                    revision: applied.revision(),
                    public_config_hash: hash.clone(),
                    strictest_apply_class: class,
                    restart_required: !activates,
                },
            )
        })
        .map_err(apply_error)?;
    match outcome {
        Outcome::Fresh { value, response } => {
            runtime.restored = false;
            project(app, runtime, doc.text());
            if activates {
                match store.set_active_revision(
                    value.revision(),
                    now,
                    Actor::Principal(verified.signer()),
                ) {
                    Ok(()) => runtime.running = doc,
                    Err(err) => {
                        tracing::error!(error = %err, "applied revision could not be activated");
                        runtime.degraded.insert("activation");
                    }
                }
            }
            Ok(from_stored(response))
        }
        Outcome::Replayed(response) => Ok(from_stored(response)),
        _ => Err(ApiError::internal(&"unknown store outcome")),
    }
}

/// `GET /api/v1/audit/checkpoint`.
pub(super) fn checkpoint(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let cp = core
        .store
        .audit_checkpoint()
        .map_err(|e| ApiError::internal(&e))?;
    Ok(json(
        StatusCode::OK,
        &CheckpointResponse {
            sequence: cp.sequence(),
            tail_hash: cp.tail_hash().to_hex(),
            checkpoint: cp.to_string(),
            node_did: app.node_did,
        },
    ))
}

/// `POST /api/v1/backup` (E1.15).
///
/// Order: signature, administrator, stored response by event ID, `node`,
/// then the recipient check. With no recipient the refusal is recorded as
/// the operation's stored result and nothing is built.
///
/// Otherwise the backup directory is built and published **before** the
/// operation ID is admitted by the store (round 3 review A10, accepted as
/// it stands): `record_operation` decides replay and conflict only after
/// [`backup::create`] has run. When the store answers with a stored response
/// (a retry of the same operation under a fresh signature) or refuses the
/// operation ID, the directory this request just built is surplus and is
/// removed, and the stored response or the refusal is returned. The cost
/// is wasted work on such a retry; a crash between publishing the
/// directory and recording the operation leaves one complete, valid but
/// unrecorded backup directory, and a retry builds another. This is the
/// store's A6 integration limit (external effects are not atomic with the
/// replay record) as seen from this handler.
pub(super) fn backup(app: &App, ctx: &RequestCtx, now: UnixTime) -> Result<Response, ApiError> {
    let mut core = app.core();
    let Core { store, runtime } = &mut *core;
    let verified = match ctx.authenticate_mutation(store, now, require_admin)? {
        Mutating::Stored(response) => return Ok(from_stored(response)),
        Mutating::Fresh(verified) => verified,
    };
    let request: BackupRequest = parse_body(ctx)?;
    if request.node != app.node_did {
        return Err(ApiError::forbidden("request names another node"));
    }
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(request.operation_id);
    let config = runtime.running.config();
    if config.age_recipients().is_empty() {
        let mut detail = AuditDetail::new();
        detail.insert("reason".to_owned(), "no_recipient".to_owned());
        let outcome = store
            .record_operation(&mutation, BACKUP_REFUSED_ACTION, &detail, |_| {
                ApiError::backup_refused().stored()
            })
            .map_err(operation_error)?;
        tracing::info!("backup refused: no recipient configured");
        return Ok(from_stored(outcome.into_response()));
    }
    let recipients = config
        .age_recipients()
        .iter()
        .map(|r| r.parse::<PqRecipient>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ApiError::internal(&e))?;
    let backup_dir = config.backup_dir().to_path_buf();
    let created = backup::create(
        store,
        &app.signer,
        &backup_dir,
        &recipients,
        now,
        app.backup_fault,
    )
    .map_err(|e| ApiError::internal(&e))?;
    let directory = created.path.display().to_string();
    let mut detail = AuditDetail::new();
    detail.insert("directory".to_owned(), dir_name(&created.path));
    detail.insert("manifest_event".to_owned(), created.manifest.id().to_hex());
    detail.insert("checkpoint".to_owned(), created.checkpoint.to_string());
    let body = BackupResponse {
        directory,
        manifest: &created.manifest,
        checkpoint: created.checkpoint.to_string(),
    };
    let recorded = store.record_operation(&mutation, BACKUP_CREATED_ACTION, &detail, |_| {
        stored_json(StatusCode::OK, &body)
    });
    match recorded {
        Ok(Outcome::Fresh { response, .. }) => {
            tracing::info!(directory = %dir_name(&created.path), "backup created");
            Ok(from_stored(response))
        }
        Ok(other) => {
            discard(&created.path);
            Ok(from_stored(other.into_response()))
        }
        Err(err) => {
            discard(&created.path);
            Err(operation_error(err))
        }
    }
}

fn dir_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Removes a backup directory this request built but must not keep.
fn discard(path: &PathBuf) {
    if let Err(err) = std::fs::remove_dir_all(path) {
        tracing::error!(error = %err, "unrecorded backup directory could not be removed");
    }
}
