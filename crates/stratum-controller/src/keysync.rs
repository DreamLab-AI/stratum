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

use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::AppKey;

use crate::server::{App, Core};
use crate::signer_client::{key_unsettled, ReconcileSummary, SignerBridge, SignerBridgeError};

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

/// What [`sync_owner_released`] does with a key pending destruction.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PendingKeys<'a> {
    /// Leave it to the key sync worker, which takes the writer lock: the
    /// caller does not hold it.
    Defer,
    /// Destroy it now. Keys are created and destroyed only under the
    /// writer lock (contract, Restore), so the caller shows the guard it
    /// holds.
    Destroy {
        /// The writer lock, held by the caller for the whole call.
        _writer: &'a tokio::sync::MutexGuard<'a, ()>,
        /// The member operation that led to the destruction, named in
        /// each destruction's record (review S22).
        operation_id: Option<&'a str>,
        /// The time each destruction is recorded at.
        now: UnixTime,
    },
}

/// Settles the keys `owner` holds in `generation` with the signer after a
/// suspension, a resumption, a removal, a consent or an installation's
/// resumption, **without holding `Core`, the directory lock or the
/// owner's lock across a signer call**. The caller has committed and
/// published its change and released them. A removal holds the writer
/// lock, and passes it in `pending`, since it destroys keys.
///
/// Each signer call can take the signer timeout (10 s), and there is one
/// per key; held under `Core` they stalled `/readyz` and every other
/// member's request. Here `Core` is taken only to read the keys and, after
/// each answer, to record it.
///
/// The contract's guarantees do not depend on the order:
///
/// - the directory lists an application key only when the store holds the
///   signer's confirmation that it is enabled at the key's revision, and a
///   resumption, a consent and an installation's resumption each raise
///   that revision when they enable the key, so the revision the caller
///   published does not list the key; the revision announced here, once
///   the confirmation is recorded, is the first that does;
/// - a suspension's `keys` part is `disabled` only when the store holds
///   the signer's confirmation at the key's revision, so `enforced` waits
///   for it whoever records it;
/// - a key is recorded destroyed only after the signer has answered the
///   destroy, and only with the writer lock held.
///
/// A key that changed in the store while the signer was asked (suspended
/// again, withdrawn, removed) is not recorded from this answer: its
/// confirmation would be for a state the store no longer wants. A key
/// pending destruction is left alone under [`PendingKeys::Defer`]. In both
/// cases, and when the signer does not confirm, the key sync worker is
/// woken and settles what is left. A key another reconcile settled while
/// the signer was asked keeps that confirmation.
pub(crate) fn sync_owner_released(
    app: &App,
    owner: DidNostr,
    generation: u64,
    pending: PendingKeys<'_>,
) {
    let keys: Vec<AppKey> = match app.core().store.app_keys() {
        Ok(keys) => keys
            .into_iter()
            .filter(|k| k.owner() == owner && k.generation() == generation && !k.is_destroyed())
            .collect(),
        Err(err) => {
            tracing::warn!(member = %owner, error = %err, "the member's keys could not be read; the key sync worker retries");
            app.signer.request_sync();
            return;
        }
    };
    let mut unsettled = false;
    for key in keys {
        // No lock but the caller's writer lock, if any, is held across
        // either signer call.
        let settled = if key.is_destroy_pending() {
            match pending {
                PendingKeys::Defer => Ok(false),
                PendingKeys::Destroy {
                    operation_id, now, ..
                } => app
                    .signer
                    .destroy_key(&key)
                    .map(|answer| record_destroyed(app, &key, answer.as_ref(), operation_id, now)),
            }
        } else {
            app.signer
                .settle_key(&key)
                .map(|confirmation| record_settled(app, &key, &confirmation))
        };
        match settled {
            Ok(true) => {}
            Ok(false) => unsettled = true,
            Err(err) => {
                tracing::warn!(member = %owner, error = %err, "the signer did not confirm a key change; the key sync worker retries");
                unsettled = true;
                break;
            }
        }
    }
    if unsettled {
        app.signer.request_sync();
    }
}

/// Records the signer's `confirmation` of `key`, as it was read before the
/// signer was asked, taking `Core` for the record alone. Returns whether
/// the key is settled; `false` leaves it to the key sync worker.
fn record_settled(app: &App, key: &AppKey, confirmation: &stratum_store::KeyConfirmation) -> bool {
    let mut core = app.core();
    let Some(now) = core.store.app_key(key.pk()).ok().flatten() else {
        return false;
    };
    let unchanged = now.key_rev() == key.key_rev()
        && now.is_enabled() == key.is_enabled()
        && now.reasons() == key.reasons()
        && !now.is_destroy_pending()
        && !now.is_destroyed();
    if !unchanged {
        return false;
    }
    if !key_unsettled(&now) {
        // Settled meanwhile by the key sync worker or a readiness
        // reconcile, which run beside this now that `Core` is not held.
        // Their confirmation stands: this answer may be at a later
        // revision (the signer was already there), and the directory lists
        // a key only at the store's own revision.
        return true;
    }
    let before = core.store.directory_app_keys();
    if let Err(err) = core
        .store
        .record_app_key_confirmation(key.pk(), confirmation)
    {
        tracing::warn!(member = %key.owner(), error = %err, "a key confirmation could not be recorded; the key sync worker retries");
        return false;
    }
    let listing_changed = match (before, core.store.directory_app_keys()) {
        (Ok(before), Ok(after)) => before != after,
        _ => true,
    };
    if listing_changed {
        // Published while `Core` is held (lock order: `Core`, then the
        // directory), so no reader sees the confirmed key under the
        // earlier revision.
        app.directory_changed();
    }
    true
}

/// Records `key` destroyed after the signer answered its destroy
/// (`answer` is `None` when the signer had already destroyed it), taking
/// `Core` for the record alone. The caller holds the writer lock, so no
/// reconcile and no restore has touched the key since it was read; the
/// key is read again all the same and recorded only if it still waits for
/// destruction. Returns whether the key is settled.
fn record_destroyed(
    app: &App,
    key: &AppKey,
    answer: Option<&stratum_store::KeyConfirmation>,
    operation_id: Option<&str>,
    now: UnixTime,
) -> bool {
    let mut core = app.core();
    match core.store.app_key(key.pk()) {
        Ok(Some(current)) if current.is_destroyed() => return true,
        Ok(Some(current)) if current.is_destroy_pending() => {}
        _ => return false,
    }
    let recorded = answer
        .map_or(Ok(()), |confirmation| {
            core.store
                .record_app_key_confirmation(key.pk(), confirmation)
                .map(|_| ())
        })
        .and_then(|()| {
            core.store
                .mark_app_key_destroyed(
                    stratum_store::Actor::System,
                    key.pk(),
                    key.generation(),
                    operation_id,
                    now,
                )
                .map(|_| ())
        });
    match recorded {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(member = %key.owner(), error = %err, "a key's destruction could not be recorded; the key sync worker retries");
            false
        }
    }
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
