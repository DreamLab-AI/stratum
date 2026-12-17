//! Background work of a node with pods: the provisioning reconciler (E2.6,
//! E2.7) and the free-space monitor (E2.20).
//!
//! The reconciler runs at start and whenever a redemption wakes it. For
//! every `reserved` member it takes the writer lock, reads the member again
//! and skips it unless it is still `reserved` in the same generation under
//! the same provisioning operation (a cancel, or a cancel, a new
//! invitation and a new redemption, may have held the lock meanwhile;
//! review R06), calls the pod admin route once, checks the returned pod
//! URL, and records the result: success
//! moves the member to `provisioned` (one audit record, however often the
//! call is repeated), failure records the last error. While any member is
//! left `reserved` it tries again after a delay that starts at
//! [`PROVISION_RETRY_BASE`](crate::PROVISION_RETRY_BASE) and doubles up to
//! [`PROVISION_RETRY_CAP`](crate::PROVISION_RETRY_CAP).
//!
//! Only `reserved` members are provisioned, and the store refuses to record
//! provisioning for a `suspended` or `removed` member, so neither reaches
//! the pod server from here (E3a.19). A newly provisioned pod is handed to
//! the quota measurer at once (E3a.21).
//!
//! The pod call and the store write are two steps. A crash between them
//! leaves a pod the store does not know about; the next start calls the
//! admin route again, which the pod server answers with the same URL
//! without changing anything, and records the transition then.

use std::time::Duration;

use stratum_node_core::{DidNostr, MemberState, OperationId};
use stratum_store::{MemberError, Provisioning};

use crate::directory::Space;
use crate::pod::{pod_url, PodError};
use crate::server::{App, ProvisionFault, PROVISION_RETRY_CAP};

/// One reserved member to provision, as the list read before the lock
/// showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
    did: DidNostr,
    generation: u64,
    operation_id: OperationId,
}

impl Pending {
    /// Whether a member read under the writer lock, as its state,
    /// generation and provisioning operation (`None` when gone), is still
    /// this work: `reserved`, in the same generation, under the same
    /// operation.
    fn still_matches(&self, current: Option<(MemberState, u64, &OperationId)>) -> bool {
        current.is_some_and(|(state, generation, operation)| {
            state == MemberState::Reserved
                && generation == self.generation
                && *operation == self.operation_id
        })
    }
}

/// How one pass over the reserved members ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Nothing is left reserved.
    Settled,
    /// At least one member is still reserved; try again later.
    Retry,
    /// The kill point was reached, or shutdown began: stop.
    Stop,
}

/// Runs the reconciler until shutdown.
pub(crate) async fn run(app: App) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let mut shutdown = app.shutdown.subscribe();
    let mut delay = pods.retry_base;
    loop {
        if *shutdown.borrow() {
            return;
        }
        let wait = match pass(&app).await {
            Pass::Stop => return,
            Pass::Settled => {
                delay = pods.retry_base;
                None
            }
            Pass::Retry => {
                let wait = delay;
                delay = next_delay(delay);
                Some(wait)
            }
        };
        let sleep = async {
            match wait {
                Some(wait) => tokio::time::sleep(wait).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = pods.reconcile.notified() => {}
            () = sleep => {}
            _ = shutdown.changed() => {}
        }
    }
}

/// One pass over every reserved member.
async fn pass(app: &App) -> Pass {
    let Some(pods) = app.pods.as_ref() else {
        return Pass::Stop;
    };
    let reader = app.clone();
    let listed = tokio::task::spawn_blocking(move || {
        let origin = reader.canonical_origin();
        let members = reader.core().store.members_lenient();
        (origin, members)
    })
    .await;
    // Issue #99: a member row that does not decode may be a reserved member.
    // The others are provisioned and the pass is retried, so that member is
    // picked up once the row is repaired.
    let mut settled = Pass::Settled;
    let (origin, pending) = match listed {
        Ok((origin, Ok(rows))) => (
            origin,
            {
                for err in rows.undecodable() {
                    tracing::error!(error = %err, "reconciler cannot read a member row; that member is not provisioned");
                }
                if !rows.is_complete() {
                    settled = Pass::Retry;
                }
                rows.into_members()
            }
            .into_iter()
                .filter(|m| m.state() == MemberState::Reserved)
                .map(|m| Pending {
                    did: m.did(),
                    generation: m.generation(),
                    operation_id: m.operation_id().clone(),
                })
                .collect::<Vec<_>>(),
        ),
        Ok((_, Err(err))) => {
            tracing::error!(error = %err, "reconciler could not read members");
            return Pass::Retry;
        }
        Err(_) => return Pass::Retry,
    };
    if pending.is_empty() {
        return settled;
    }
    let Some(origin) = origin else {
        tracing::warn!(
            "members are reserved but node.canonical_origin is not set; not provisioning"
        );
        return Pass::Retry;
    };
    let mut outcome = settled;
    for member in pending {
        if *app.shutdown.borrow() {
            return Pass::Stop;
        }
        let _writer = pods.writer.lock().await;
        // The list was read before the lock: a cancel (or a repair, or a
        // cancel and a new redemption) that held the lock meanwhile may
        // have moved the member on.
        match still_reserved(app, &member).await {
            Some(true) => {}
            Some(false) => continue,
            None => {
                outcome = Pass::Retry;
                continue;
            }
        }
        match provision_one(app, &origin, member).await {
            Pass::Settled => {}
            Pass::Retry => outcome = Pass::Retry,
            Pass::Stop => return Pass::Stop,
        }
    }
    outcome
}

/// Whether `pending` is still the member's work, read under the writer
/// lock the caller holds; `None` when it could not be read, so the pass is
/// retried.
async fn still_reserved(app: &App, pending: &Pending) -> Option<bool> {
    let reader = app.clone();
    let did = pending.did;
    let state = tokio::task::spawn_blocking(move || reader.core().store.member(did)).await;
    match state {
        Ok(Ok(member)) => Some(
            pending.still_matches(
                member
                    .as_ref()
                    .map(|m| (m.state(), m.generation(), m.operation_id())),
            ),
        ),
        Ok(Err(err)) => {
            tracing::error!(error = %err, "reconciler could not re-read a member");
            None
        }
        Err(_) => None,
    }
}

/// Provisions one member under the writer lock the caller holds.
async fn provision_one(app: &App, origin: &str, member: Pending) -> Pass {
    let Some(pods) = app.pods.as_ref() else {
        return Pass::Stop;
    };
    let worker = app.clone();
    let expected = pod_url(origin, &member.did);
    let did = member.did;
    let call = tokio::task::spawn_blocking(move || {
        worker
            .pods
            .as_ref()
            .map_or(Err(PodError::Unreachable), |pods| {
                pods.client.provision(&did, &expected)
            })
    })
    .await
    .unwrap_or(Err(PodError::Unreachable));
    if call.is_ok() && pods.fault == Some(ProvisionFault::AfterPodCall) {
        tracing::warn!("reconciler stopped at the injected kill point");
        return Pass::Stop;
    }
    let recorder = app.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let now = recorder.clock.now();
        let mut core = recorder.core();
        match call {
            Ok(()) => {
                let res = core
                    .store
                    .mark_provisioned(member.did, &member.operation_id, now)
                    .map(Some);
                if matches!(res, Ok(Some(Provisioning::Provisioned(_)))) {
                    recorder.directory_changed();
                }
                res
            }
            Err(err) => {
                tracing::warn!(member = %member.did, error = %err, "provisioning failed");
                core.store
                    .record_provision_failure(member.did, &err.to_string())
                    .map(|()| None)
            }
        }
    })
    .await;
    match outcome {
        Ok(Ok(Some(Provisioning::Provisioned(member)))) => {
            pods.measurer.request(member.did());
            Pass::Settled
        }
        // A recorded failure, or the blocking task was lost: try again later.
        Ok(Ok(None)) | Err(_) => Pass::Retry,
        // Already provisioned, or cancelled while the call was in flight:
        // nothing more to do.
        Ok(
            Ok(Some(_)) | Err(MemberError::InvalidTransition { .. } | MemberError::UnknownMember),
        ) => Pass::Settled,
        Ok(Err(err)) => {
            tracing::error!(error = %err, "provisioning result could not be recorded");
            Pass::Retry
        }
    }
}

/// Reads the pod volume's free space every interval and publishes
/// `low_space` in the directory when it is below
/// `limits.min_pod_free_bytes` (zero turns the check off). A failed reading
/// leaves the flag as it was.
pub(crate) async fn monitor_free_space(app: App) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let mut shutdown = app.shutdown.subscribe();
    loop {
        let reader = app.clone();
        let reading = tokio::task::spawn_blocking(move || low_space(&reader)).await;
        if let Ok(Some(space)) = reading {
            pods.directory.set_space(space);
        }
        tokio::select! {
            () = tokio::time::sleep(interval(pods.free_space_interval)) => {}
            _ = shutdown.changed() => {}
        }
        if *shutdown.borrow() {
            return;
        }
    }
}

/// Whether the pod volume is below the minimum now; `None` when it cannot
/// be read.
pub(crate) fn low_space(app: &App) -> Option<Space> {
    let pods = app.pods.as_ref()?;
    let minimum = app.core().runtime.running.config().min_pod_free_bytes();
    match pods.free_space.free_bytes(&pods.pod_data_dir) {
        Ok(free) if minimum > 0 && free < minimum => Some(Space::Low),
        Ok(_) => Some(Space::Enough),
        Err(err) => {
            tracing::warn!(error = %err, "pod volume free space could not be read");
            None
        }
    }
}

fn interval(configured: Duration) -> Duration {
    configured.max(Duration::from_millis(10))
}

/// The retry delay after `delay`: doubled, capped at
/// [`PROVISION_RETRY_CAP`].
fn next_delay(delay: Duration) -> Duration {
    delay.saturating_mul(2).min(PROVISION_RETRY_CAP)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use stratum_node_core::{MemberState, NostrSecretKey, OperationId};

    use super::{next_delay, Pending};
    use crate::server::{PROVISION_RETRY_BASE, PROVISION_RETRY_CAP};

    /// Review R06: queued work provisions only the member it was read for:
    /// still `reserved`, same generation, same provisioning operation. A
    /// cancel, new invitation and new redemption while the pass was queued
    /// leaves the key `reserved` in the next generation under another
    /// operation; the old work is skipped.
    #[test]
    fn r06_queued_work_is_checked_against_generation_and_operation() {
        let operation: OperationId = "provision-one".parse().expect("operation");
        let other: OperationId = "provision-two".parse().expect("operation");
        let pending = Pending {
            did: NostrSecretKey::from_hex(&"33".repeat(32))
                .expect("fixed key")
                .public(),
            generation: 1,
            operation_id: operation.clone(),
        };
        assert!(
            pending.still_matches(Some((MemberState::Reserved, 1, &operation))),
            "unchanged"
        );
        for (current, why) in [
            (
                Some((MemberState::Reserved, 2, &other)),
                "re-admitted in generation 2",
            ),
            (
                Some((MemberState::Reserved, 2, &operation)),
                "another generation",
            ),
            (
                Some((MemberState::Reserved, 1, &other)),
                "another operation",
            ),
            (Some((MemberState::Cancelled, 1, &operation)), "cancelled"),
            (None, "gone"),
        ] {
            assert!(!pending.still_matches(current), "skipped: {why}");
        }
    }

    /// E2.6: the backoff doubles from one second and never exceeds 60 s.
    #[test]
    fn backoff_doubles_and_is_capped_at_sixty_seconds() {
        let mut delay = PROVISION_RETRY_BASE;
        let mut seen = vec![delay];
        for _ in 0..10 {
            delay = next_delay(delay);
            seen.push(delay);
        }
        let secs: Vec<u64> = seen.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60, 60, 60], "sequence");
        assert_eq!(PROVISION_RETRY_CAP, Duration::from_secs(60), "cap");
    }
}
