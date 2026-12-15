//! Administrator routes: config read and apply, audit checkpoint, backup.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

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
    self, ApplyRequest, ApplyResponse, AuditRecordView, AuditRecordsResponse, BackupRequest,
    BackupResponse, CheckpointResponse, ConfigResponse,
};
use crate::backup::{self, BACKUP_CREATED_ACTION, BACKUP_REFUSED_ACTION};
use crate::configs;
use crate::server::{App, Core, Pods};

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
    // A LAN range that covers an address the node host holds would have the
    // egress service dial the host: refused here, where the host's addresses
    // are known (the rules module is pure and cannot know them).
    if let Some(index) =
        stratum_node_core::first_overlap(doc.config().egress_lan_cidrs(), &app.host_addresses)
    {
        return Err(ApiError::invalid(serde_json::json!([{
            "kind": "conflict",
            "path": "egress.lan_cidrs",
            "message": format!("entry {} holds an address of the node's host", index + 1),
        }])));
    }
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
            // A restore from Step 5 on stays held until released; only a
            // restore recorded before then ends with an apply.
            if runtime.restored_until_apply {
                runtime.restored = false;
                runtime.restored_until_apply = false;
            }
            project(app, runtime, doc.text());
            // Held first, whatever follows: a removal from the browser
            // origins or the stewards counts at once, even when the revision
            // waits for a restart or its activation fails (review FT-1, M2).
            runtime.held = Some(doc.clone());
            if activates {
                match store.set_active_revision(
                    value.revision(),
                    now,
                    Actor::Principal(verified.signer()),
                ) {
                    Ok(()) => runtime.run(doc),
                    Err(err) => {
                        tracing::error!(error = %err, "applied revision could not be activated");
                        runtime.degraded.insert("activation");
                    }
                }
            }
            // A live setting the gate reads from the directory (limits,
            // browser origins), or a removal held beside a restart-class
            // change, reaches it now, not at the end of its current long
            // poll.
            app.directory_changed();
            // `federation.egress_enabled` may have changed: the outbox and
            // the subscriptions look again now, not at their next poll.
            app.federation_wake.notify_waiters();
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

/// Default page size for `GET /api/v1/audit/records`.
pub(crate) const DEFAULT_AUDIT_TAIL_LIMIT: usize = 50;

/// Maximum page size for `GET /api/v1/audit/records` (TU30, TU31).
pub(crate) const MAX_AUDIT_TAIL_LIMIT: usize = 200;

/// Detail keys that identify a record's subject and never carry a secret,
/// token or key (TU31). Checked in order.
const SUBJECT_KEYS: &[&str] = &[
    "target",
    "member",
    "subject",
    "installation",
    "slot",
    "peer",
    "directory",
    "revision",
    "did",
    "lease",
    "job",
];

fn parse_audit_records_query(raw: Option<&str>) -> Result<(Option<u64>, usize), ApiError> {
    let mut after: Option<u64> = None;
    let mut limit: Option<usize> = None;
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok((None, DEFAULT_AUDIT_TAIL_LIMIT));
    };
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(ApiError::bad_request("invalid query parameter"));
        };
        match key {
            "after" => {
                if after.is_some() {
                    return Err(ApiError::bad_request("duplicate 'after' parameter"));
                }
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ApiError::bad_request(
                        "'after' must be a non-negative integer",
                    ));
                }
                let parsed = value
                    .parse::<u64>()
                    .map_err(|_| ApiError::bad_request("'after' must be a non-negative integer"))?;
                after = Some(parsed);
            }
            "limit" => {
                if limit.is_some() {
                    return Err(ApiError::bad_request("duplicate 'limit' parameter"));
                }
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ApiError::bad_request(format!(
                        "'limit' must be an integer between 1 and {MAX_AUDIT_TAIL_LIMIT}"
                    )));
                }
                let parsed = value.parse::<usize>().map_err(|_| {
                    ApiError::bad_request(format!(
                        "'limit' must be an integer between 1 and {MAX_AUDIT_TAIL_LIMIT}"
                    ))
                })?;
                if parsed == 0 || parsed > MAX_AUDIT_TAIL_LIMIT {
                    return Err(ApiError::bad_request(format!(
                        "'limit' must be between 1 and {MAX_AUDIT_TAIL_LIMIT}"
                    )));
                }
                limit = Some(parsed);
            }
            _ => {
                return Err(ApiError::bad_request(
                    "unknown query parameter; expected 'after' and/or 'limit'",
                ));
            }
        }
    }
    Ok((after, limit.unwrap_or(DEFAULT_AUDIT_TAIL_LIMIT)))
}

fn audit_subject(detail: &AuditDetail) -> Option<String> {
    SUBJECT_KEYS
        .iter()
        .find_map(|key| detail.get(*key).cloned())
}

/// `GET /api/v1/audit/records?after=<seq>&limit=<n>` (TU30, TU31).
///
/// Read-only, administrator-signed, bounded page of audit records oldest
/// first. Only allowlisted subject fields are returned, never raw detail maps.
pub(super) fn audit_records(
    app: &App,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<Response, ApiError> {
    let core = app.core();
    ctx.authenticate_admin(&core.store, now)?;
    let (after, limit) = parse_audit_records_query(ctx.query.as_deref())?;
    let cp = core
        .store
        .audit_checkpoint()
        .map_err(|e| ApiError::internal(&e))?;
    if after.is_some_and(|seq| seq >= cp.sequence()) {
        return Ok(json(
            StatusCode::OK,
            &AuditRecordsResponse {
                node_did: app.node_did,
                latest_sequence: cp.sequence(),
                has_more: false,
                records: Vec::new(),
            },
        ));
    }
    let from = after.map_or(0, |seq| seq + 1);
    let mut entries = core
        .store
        .audit_entries(from, limit + 1)
        .map_err(|e| ApiError::internal(&e))?;
    let has_more = entries.len() > limit;
    entries.truncate(limit);
    let records = entries
        .into_iter()
        .map(|entry| {
            let record = entry.record();
            AuditRecordView {
                sequence: entry.sequence(),
                time: record.time().as_secs(),
                kind: record.action().to_owned(),
                actor: record.actor().to_string(),
                subject: audit_subject(record.detail()),
            }
        })
        .collect();
    Ok(json(
        StatusCode::OK,
        &AuditRecordsResponse {
            node_did: app.node_did,
            latest_sequence: cp.sequence(),
            has_more,
            records,
        },
    ))
}

/// `POST /api/v1/backup` (E1.15, E2.22, E2.23).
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
///
/// On a node with pods the build is quiesced first (E2.22): one backup at a
/// time (a second gets 409), the writer lock is taken (a provisioning call
/// in flight finishes first; the reconciler, repair and cancel wait), pod
/// writes are paused in the directory, and the backup waits for the gate
/// that was paused to report itself drained and untainted. Any failure
/// there is 503 `gate_unavailable` and writes nothing. Writes are resumed on
/// every path, by a guard. The core lock is held only for the snapshot and
/// the record, so the directory keeps answering the gate meanwhile.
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
    let Some(pods) = app.pods.as_ref() else {
        if !app.signer.is_reconciled() {
            match crate::keysync::reconcile_held(app, &mut core, now) {
                Ok((_, changed)) => {
                    if changed {
                        app.directory_changed();
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "backup refused: key reconcile did not complete");
                    return Err(ApiError::keys_inconsistent(
                        "key reconciliation has not completed",
                    ));
                }
            }
        }
        let Core { store, .. } = &mut *core;
        let snapshot = |dest: &Path| store.snapshot_into(dest);
        let sources = backup::Sources {
            snapshot: &snapshot,
            scratch_dir: &app.state_dir,
            signer: &app.signer,
            pod_data_dir: None,
            still_quiet: None,
            hook: app.backup_testing.hook(),
        };
        let created = match backup::create(
            &sources,
            &backup_dir,
            &recipients,
            now,
            app.backup_testing.fault,
        ) {
            Ok(created) => created,
            Err(backup::BackupError::NoSignerRecipients) => {
                let mut detail = AuditDetail::new();
                detail.insert("reason".to_owned(), "no_signer_recipients".to_owned());
                let outcome = store
                    .record_operation(&mutation, BACKUP_REFUSED_ACTION, &detail, |_| {
                        ApiError::signer_backup_refused().stored()
                    })
                    .map_err(operation_error)?;
                tracing::info!("backup refused: no signer export recipient configured");
                return Ok(from_stored(outcome.into_response()));
            }
            Err(
                backup::BackupError::KeysInconsistent | backup::BackupError::KeyReconcilePending,
            ) => {
                return Err(ApiError::keys_inconsistent(
                    "signer key set disagrees with store snapshot",
                ));
            }
            Err(err) => return Err(ApiError::internal(&err)),
        };
        return record_backup(store, &mutation, &created);
    };
    drop(core);
    backup_with_pods(app, pods, &mutation, &backup_dir, &recipients, now)
}

/// The quiesced part of [`backup`] on a node with pods: the writer lock,
/// the pause, the wait for the drain, the backup itself and its record.
/// After the archive is built and before the backup is published, the gate
/// that drained must still be the gate reporting, drained and untainted;
/// otherwise the backup is 503 `gate_unavailable` and nothing is published.
fn backup_with_pods(
    app: &App,
    pods: &Pods,
    mutation: &Mutation,
    backup_dir: &Path,
    recipients: &[PqRecipient],
    now: UnixTime,
) -> Result<Response, ApiError> {
    let _running = BackupRunning::claim(&pods.backup_running)
        .ok_or_else(|| ApiError::conflict("a backup or an archive is already running"))?;
    let _writer = pods.writer.blocking_lock();
    if !app.signer.is_reconciled() {
        let mut core = app.core();
        let outcome = crate::keysync::reconcile_held(app, &mut core, now);
        if let Ok((_, true)) = &outcome {
            app.directory_changed();
        }
        drop(core);
        if let Err(err) = outcome {
            tracing::warn!(error = %err, "backup refused: key reconcile did not complete");
            return Err(ApiError::keys_inconsistent(
                "key reconciliation has not completed",
            ));
        }
    }
    let before = pods.directory.last_accepted_report();
    let paused_rev = pods.directory.pause();
    let _resume = ResumeWrites(&pods.directory);
    tracing::info!(
        rev = paused_rev,
        "backup: pod writes paused; waiting for the gate"
    );
    let drained = tokio::runtime::Handle::current().block_on(pods.directory.wait_drained(
        paused_rev,
        before,
        pods.drain_timeout,
        app.shutdown.subscribe(),
    ));
    let drained_gate = match drained {
        Ok(gate) => gate,
        Err(err) => {
            tracing::warn!(error = %err, "backup refused: the gate did not quiesce");
            return Err(ApiError::gate_unavailable(err.to_string()));
        }
    };
    let snapshot = |dest: &Path| app.core().store.snapshot_into(dest);
    let still_quiet = || {
        pods.directory
            .still_drained(&drained_gate, paused_rev)
            .map_err(|err| err.to_string())
    };
    let sources = backup::Sources {
        snapshot: &snapshot,
        scratch_dir: &app.state_dir,
        signer: &app.signer,
        pod_data_dir: Some(&pods.pod_data_dir),
        still_quiet: Some(&still_quiet),
        hook: app.backup_testing.hook(),
    };
    let created = match backup::create(
        &sources,
        backup_dir,
        recipients,
        now,
        app.backup_testing.fault,
    ) {
        Ok(created) => created,
        Err(backup::BackupError::NoSignerRecipients) => {
            let mut core = app.core();
            let mut detail = AuditDetail::new();
            detail.insert("reason".to_owned(), "no_signer_recipients".to_owned());
            let outcome = core
                .store
                .record_operation(mutation, BACKUP_REFUSED_ACTION, &detail, |_| {
                    ApiError::signer_backup_refused().stored()
                })
                .map_err(operation_error)?;
            tracing::info!("backup refused: no signer export recipient configured");
            return Ok(from_stored(outcome.into_response()));
        }
        Err(backup::BackupError::KeysInconsistent | backup::BackupError::KeyReconcilePending) => {
            return Err(ApiError::keys_inconsistent(
                "signer key set disagrees with store snapshot",
            ));
        }
        Err(backup::BackupError::GateUnavailable(reason)) => {
            tracing::warn!(reason = %reason, "backup refused: the gate did not stay quiet");
            return Err(ApiError::gate_unavailable(reason));
        }
        Err(err) => return Err(ApiError::internal(&err)),
    };
    let mut core = app.core();
    record_backup(&mut core.store, mutation, &created)
}

/// Records a finished backup, or discards it if the store answers with a
/// stored response or a refusal.
fn record_backup(
    store: &mut stratum_store::Store,
    mutation: &Mutation,
    created: &backup::CreatedBackup,
) -> Result<Response, ApiError> {
    let directory = created.path.display().to_string();
    let mut detail = AuditDetail::new();
    detail.insert("directory".to_owned(), dir_name(&created.path));
    detail.insert("manifest_event".to_owned(), created.manifest.id().to_hex());
    detail.insert("checkpoint".to_owned(), created.checkpoint.to_string());
    if let Some(facts) = created.pod_archive {
        detail.insert("pod_entries".to_owned(), facts.entries.to_string());
        detail.insert("pod_bytes".to_owned(), facts.bytes.to_string());
    }
    let body = BackupResponse {
        directory,
        manifest: &created.manifest,
        checkpoint: created.checkpoint.to_string(),
    };
    let recorded = store.record_operation(mutation, BACKUP_CREATED_ACTION, &detail, |_| {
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

/// Marks a backup or an archive as running for its lifetime; a second
/// claim, by either, fails.
pub(super) struct BackupRunning<'a>(&'a AtomicBool);

impl<'a> BackupRunning<'a> {
    pub(super) fn claim(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for BackupRunning<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Resumes pod writes when dropped, on every path out of a backup or an
/// archive.
pub(super) struct ResumeWrites<'a>(pub(super) &'a crate::directory::Directory);

impl Drop for ResumeWrites<'_> {
    fn drop(&mut self) {
        let rev = self.0.resume();
        tracing::info!(rev, "pod writes resumed");
    }
}

fn dir_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Removes a backup or archive directory this request built but must not
/// keep.
pub(super) fn discard(path: &PathBuf) {
    if let Err(err) = std::fs::remove_dir_all(path) {
        tracing::error!(error = %err, "unrecorded backup directory could not be removed");
    }
}
