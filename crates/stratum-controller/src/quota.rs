//! The per-tenant quota measurer (E3a.21, E3a.22).
//!
//! One task measures one pod at a time. Each walk runs on a blocking worker
//! holding no store or directory lock, so a suspension made during a long
//! walk is not held up. A round measures every member whose pod the gate
//! serves (`provisioned`, `active`, `suspended`); the next round starts
//! [`MEASURE_INTERVAL`] after the previous one ended. A pod is also
//! measured as soon as it is provisioned or repaired, through
//! [`Measurer::request`]. At most [`REQUESTED_PER_TURN`] requested pods
//! are measured between two pods of a round, and between rounds requests
//! are served only until the next round is due, so a stream of requests
//! cannot keep the other pods from being measured (review R27). A walk
//! that takes longer than
//! [`SLOW_MEASUREMENT`] is logged as a warning; a walk under way when
//! shutdown begins stops and records nothing.
//!
//! `pod_bytes` is [`crate::poddata::measure`]: the lengths of the regular
//! files in the pod data, links not followed, a hard-linked file counted
//! once. Each measurement carries the generation read before the walk; the
//! store ignores one for another generation, or older than the one it
//! holds. A walk that fails changes nothing. The store audits a change of
//! `over_quota`, and the controller publishes a directory revision for it
//! in the same step. After a start the stored flag stands until the first
//! walk of that pod.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use stratum_node_core::DidNostr;
use stratum_store::{Measurement, QuotaState, QuotaUpdate};
use tokio::sync::Notify;

use crate::server::App;

/// How long after a measuring round ends the next one starts: 60 seconds.
pub const MEASURE_INTERVAL: Duration = Duration::from_secs(60);

/// A walk longer than this, 90 seconds, is logged as a warning.
pub const SLOW_MEASUREMENT: Duration = Duration::from_secs(90);

/// The most requested pods measured in one turn: between two pods of a
/// round, or in one pass while waiting for the next round.
const REQUESTED_PER_TURN: usize = 8;

/// Pods waiting to be measured outside a round.
#[derive(Debug, Default)]
pub(crate) struct Measurer {
    queue: Mutex<VecDeque<DidNostr>>,
    wake: Notify,
}

impl Measurer {
    /// Asks for `did`'s pod to be measured as soon as the measurer is free.
    pub(crate) fn request(&self, did: DidNostr) {
        {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if !queue.contains(&did) {
                queue.push_back(did);
            }
        }
        self.wake.notify_one();
    }

    /// Takes at most `limit` requested pods, oldest first.
    fn take_up_to(&self, limit: usize) -> Vec<DidNostr> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let count = limit.min(queue.len());
        queue.drain(..count).collect()
    }

    /// Whether any request is waiting.
    fn has_pending(&self) -> bool {
        !self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

/// Measures until shutdown.
pub(crate) async fn run(app: App) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let mut shutdown = app.shutdown.subscribe();
    loop {
        if *shutdown.borrow() {
            return;
        }
        for did in listed_members(&app).await {
            if *shutdown.borrow() {
                return;
            }
            measure_one(&app, did).await;
            for did in pods.measurer.take_up_to(REQUESTED_PER_TURN) {
                if *shutdown.borrow() {
                    return;
                }
                measure_one(&app, did).await;
            }
        }
        let next_round = tokio::time::Instant::now() + pods.measure_interval;
        loop {
            for did in pods.measurer.take_up_to(REQUESTED_PER_TURN) {
                if *shutdown.borrow() {
                    return;
                }
                measure_one(&app, did).await;
            }
            if tokio::time::Instant::now() >= next_round {
                break;
            }
            if pods.measurer.has_pending() {
                continue;
            }
            tokio::select! {
                () = tokio::time::sleep_until(next_round) => break,
                () = pods.measurer.wake.notified() => {}
                _ = shutdown.changed() => return,
            }
        }
    }
}

/// Every member whose pod the gate serves.
async fn listed_members(app: &App) -> Vec<DidNostr> {
    let reader = app.clone();
    match tokio::task::spawn_blocking(move || reader.core().store.members_lenient()).await {
        Ok(Ok(rows)) => {
            // Issue #99: the others are still measured.
            for err in rows.undecodable() {
                tracing::error!(error = %err, "measurer cannot read a member row; that member is not measured");
            }
            rows.into_members()
                .into_iter()
                .filter(|m| m.state().is_listed())
                .map(|m| m.did())
                .collect()
        }
        Ok(Err(err)) => {
            tracing::error!(error = %err, "measurer could not read members");
            Vec::new()
        }
        Err(_) => Vec::new(),
    }
}

/// Measures one pod and records the result.
async fn measure_one(app: &App, did: DidNostr) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let reader = app.clone();
    let generation =
        match tokio::task::spawn_blocking(move || reader.core().store.member(did)).await {
            Ok(Ok(Some(member))) if member.state().is_listed() => member.generation(),
            Ok(Err(err)) => {
                tracing::error!(member = %did, error = %err, "measurer could not read a member");
                return;
            }
            Ok(Ok(_)) | Err(_) => return,
        };
    let root = pods.pod_data_dir.clone();
    let shutdown = app.shutdown.subscribe();
    let started = Instant::now();
    let walked = tokio::task::spawn_blocking(move || {
        crate::poddata::measure(&root, &did, &|| *shutdown.borrow())
    })
    .await;
    let elapsed = started.elapsed();
    if elapsed > SLOW_MEASUREMENT {
        tracing::warn!(member = %did, seconds = elapsed.as_secs(), "measuring a pod took longer than 90 s");
    }
    let bytes = match walked {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => {
            tracing::warn!(member = %did, error = %err, "measuring a pod failed; nothing recorded");
            return;
        }
        Err(_) => return,
    };
    let worker = app.clone();
    let outcome =
        tokio::task::spawn_blocking(move || record(&worker, did, generation, bytes, elapsed)).await;
    if let Err(err) = outcome {
        tracing::error!(member = %did, error = %err, "measurement could not be recorded");
    }
}

/// Stores one completed measurement; a change of `over_quota` publishes a
/// directory revision under the same directory lock as the commit.
fn record(app: &App, did: DidNostr, generation: u64, bytes: u64, elapsed: Duration) {
    let Some(pods) = app.pods.as_ref() else {
        return;
    };
    let now = app.clock.now();
    let mut core = app.core();
    let quota = if core.runtime.running.config().is_over_quota(bytes) {
        QuotaState::Over
    } else {
        QuotaState::Within
    };
    let measurement = Measurement::new(generation, bytes, now, elapsed);
    let reservation = pods.directory.reserve();
    match core.store.record_measurement(did, &measurement, quota) {
        Ok(QuotaUpdate::Changed(member)) => {
            let rev = reservation.publish();
            tracing::info!(member = %did, over_quota = member.over_quota(), pod_bytes = bytes, rev, "quota flag changed");
        }
        Ok(_) => {}
        Err(err) => {
            tracing::error!(member = %did, error = %err, "measurement could not be recorded");
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::NostrSecretKey;

    use super::{Measurer, REQUESTED_PER_TURN};

    /// Review R27: requests are taken a bounded batch at a time, oldest
    /// first, a repeated request once; the rest wait for the next turn.
    #[test]
    fn r27_requests_are_taken_a_bounded_batch_at_a_time() {
        let measurer = Measurer::default();
        let dids: Vec<_> = (1..=20_u8)
            .map(|byte| {
                NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
                    .expect("fixed key")
                    .public()
            })
            .collect();
        for did in &dids {
            measurer.request(*did);
            measurer.request(*did);
        }
        let first = measurer.take_up_to(REQUESTED_PER_TURN);
        assert_eq!(first, dids[..REQUESTED_PER_TURN], "oldest first, bounded");
        assert!(measurer.has_pending(), "the rest wait");
        let second = measurer.take_up_to(REQUESTED_PER_TURN);
        assert_eq!(
            second,
            dids[REQUESTED_PER_TURN..2 * REQUESTED_PER_TURN],
            "next batch"
        );
        let third = measurer.take_up_to(REQUESTED_PER_TURN);
        assert_eq!(third, dids[2 * REQUESTED_PER_TURN..], "the remainder");
        assert!(!measurer.has_pending(), "empty");
    }
}
