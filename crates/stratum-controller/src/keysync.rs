//! Keeping the signer's application keys in step with the store (Step 3b-1:
//! E3b.2, E3b.35a; review S01, S02, S04, S05).
//!
//! The contract has the controller retry the signer "until it answers that
//! the key is disabled at the current revision", and reconcile at every
//! start and on every new signer boot identifier. A change made after a
//! suspend, resume or remove can fail (the signer is down or answers an
//! error); a controller can start while the signer is unreachable; a window
//! call can be the first to see that the signer restarted. In each case the
//! key sync worker runs [`reconcile_now`] until every undestroyed key is
//! confirmed at its revision and the bridge is reconciled for the signer's
//! current boot.
//!
//! The worker waits between failed attempts with a doubling delay, from
//! [`SIGNER_RETRY_BASE`](crate::SIGNER_RETRY_BASE) up to
//! [`SIGNER_RETRY_CAP`], and logs every failed attempt with its number and
//! the next delay. `signer` stays in the readiness `degraded` set while a
//! reconcile has failed or found the keystore and the store disagreeing.
//!
//! A reconcile may destroy keys, and keys are created and destroyed only
//! under the writer lock (contract, Restore), so on a node with pods it is
//! taken first, before the core lock, as every other holder takes it.
//! Readiness only tries the lock, so a running backup never stalls
//! `/readyz`; it wakes the worker instead.

use std::time::Duration;

use stratum_node_core::UnixTime;

use crate::server::{App, Core};
use crate::signer_client::{ReconcileSummary, SignerBridge, SignerBridgeError};

/// The longest wait between two failed key sync attempts.
pub(crate) const SIGNER_RETRY_CAP: Duration = Duration::from_secs(30);

/// How [`reconcile_now`] takes the writer lock of a node with pods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriterLock {
    /// Wait for it (the worker).
    Wait,
    /// Take it only if it is free; otherwise do nothing (readiness).
    TryOnly,
}

/// Whether the bridge or any key in the store needs a reconcile.
pub(crate) fn needs_reconcile(app: &App) -> bool {
    if !app.signer.is_reconciled() {
        return true;
    }
    let core = app.core();
    SignerBridge::store_unsettled(&core.store).unwrap_or(true)
}

/// Reconciles the signer's keys with the store now.
///
/// Probes the signer before taking any lock, so an unreachable signer costs
/// no lock time. Then takes the writer lock (as `writer` says) and the core
/// lock, reconciles, and records the outcome in the readiness `degraded`
/// set. When the directory's `app_keys` list changed, announces a new
/// directory revision (review S05).
///
/// Returns `Ok(None)` when `writer` is [`WriterLock::TryOnly`] and the lock
/// is held; the worker is woken to do the work.
pub(crate) fn reconcile_now(
    app: &App,
    now: UnixTime,
    writer: WriterLock,
) -> Result<Option<ReconcileSummary>, SignerBridgeError> {
    if let Err(err) = app.signer.list_keys() {
        app.core().runtime.degraded.insert("signer");
        return Err(err);
    }
    let _writer = match (app.pods.as_ref(), writer) {
        (None, _) => None,
        (Some(pods), WriterLock::Wait) => Some(pods.writer.blocking_lock()),
        (Some(pods), WriterLock::TryOnly) => {
            if let Ok(guard) = pods.writer.try_lock() {
                Some(guard)
            } else {
                app.signer.request_sync();
                return Ok(None);
            }
        }
    };
    let mut core = app.core();
    let (summary, changed) = reconcile_held(app, &mut core, now)?;
    if changed {
        // Publish while Core is still held (lock order: writer -> Core ->
        // directory) so no directory reader can observe the updated store
        // under the previous revision.
        app.directory_changed();
    }
    drop(core);
    Ok(Some(summary))
}

/// The locked part of [`reconcile_now`], for a caller that already holds
/// the writer lock (on a node with pods) and the core lock: reconciles,
/// records the outcome in the `degraded` set, and returns whether the
/// directory's `app_keys` list changed. The caller announces the change
/// with [`App::directory_changed`] once it has released the core lock.
pub(crate) fn reconcile_held(
    app: &App,
    core: &mut Core,
    now: UnixTime,
) -> Result<(ReconcileSummary, bool), SignerBridgeError> {
    let before = core.store.directory_app_keys()?;
    let summary = match app.signer.reconcile_keys(&mut core.store, now) {
        Ok(summary) => summary,
        Err(err) => {
            core.runtime.degraded.insert("signer");
            return Err(err);
        }
    };
    if summary.is_clean() {
        core.runtime.degraded.remove("signer");
    } else {
        core.runtime.degraded.insert("signer");
    }
    let after = core.store.directory_app_keys()?;
    Ok((summary, before != after))
}

/// How one worker pass ended.
#[derive(Debug)]
enum Pass {
    /// Nothing is left to settle.
    Settled,
    /// Try again after the back-off; the reason is logged.
    Retry(String),
}

/// One worker pass, on a blocking thread.
fn pass(app: &App) -> Pass {
    if !needs_reconcile(app) {
        return Pass::Settled;
    }
    match reconcile_now(app, app.clock.now(), WriterLock::Wait) {
        Ok(Some(summary)) if summary.is_clean() && !needs_reconcile(app) => {
            tracing::info!(
                orphans = summary.orphans_destroyed,
                destroyed = summary.pending_destroyed,
                windows = summary.windows_reopened,
                "application keys settled with the signer"
            );
            Pass::Settled
        }
        Ok(Some(summary)) => Pass::Retry(format!(
            "signer keystore disagrees with the store ({} missing, {} damaged)",
            summary.missing_from_signer, summary.damaged_files
        )),
        Ok(None) => Pass::Retry("writer lock busy".to_owned()),
        Err(err) => Pass::Retry(err.to_string()),
    }
}

/// Runs the key sync worker until shutdown.
pub(crate) async fn run(app: App) {
    let mut shutdown = app.shutdown.subscribe();
    let base = app.signer_retry_base;
    let mut delay = base;
    let mut attempt: u32 = 0;
    loop {
        if *shutdown.borrow() {
            return;
        }
        let worker = app.clone();
        let outcome = tokio::task::spawn_blocking(move || pass(&worker)).await;
        let wait = match outcome {
            Ok(Pass::Settled) => {
                attempt = 0;
                delay = base;
                None
            }
            Ok(Pass::Retry(reason)) => {
                attempt = attempt.saturating_add(1);
                let this = delay;
                tracing::warn!(
                    attempt,
                    next_retry_ms = u64::try_from(this.as_millis()).unwrap_or(u64::MAX),
                    reason = %reason,
                    "application keys not settled with the signer; retrying"
                );
                delay = delay.saturating_mul(2).min(SIGNER_RETRY_CAP);
                Some(this)
            }
            Err(_) => Some(SIGNER_RETRY_CAP),
        };
        match wait {
            None => {
                tokio::select! {
                    () = app.signer.woken() => {}
                    _ = shutdown.changed() => {}
                }
            }
            Some(wait) => {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = app.signer.woken() => {}
                    _ = shutdown.changed() => {}
                }
            }
        }
    }
}
