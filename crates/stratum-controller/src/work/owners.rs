//! The per-owner lifecycle lock ("What stopped means", rule 1) and the
//! per-owner record of creates whose outcome is unknown (rule 3).
//!
//! Owned by wave 0; engineers D, E and F use it and do not edit it.
//!
//! [`OwnerLocks`] maps each owner's `did:nostr` to one async mutex holding
//! that owner's [`OwnerWork`]. The launch path holds it from the lease
//! check before a create until the runner answers; the enforcement worker
//! holds it while it stops and lists; the tenant routes hold it for their
//! commit and effects (plan §3.6). See the lock order at the top of
//! [`crate::work`].
//!
//! Entries are never removed: the map holds at most one entry per owner
//! the node has ever run work for, and an entry's [`OwnerWork`] must
//! outlive every guard (an unknown create stays recorded until rule 3
//! clears it).

#![allow(
    dead_code,
    reason = "wave-1 engineers D, E and F take these locks; remove once they do (Step 3b-2 wave 1)"
)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use stratum_node_core::DidNostr;
use stratum_work_wire::lease::{LeaseId, MonoNanos, NOT_AFTER_MARGIN};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// One owner's lock, held. Dereferences to that owner's [`OwnerWork`].
///
/// It is `Send + 'static`, so it may be held across an `.await` and moved
/// into `spawn_blocking`; it is released on drop.
pub(crate) type OwnerGuard = OwnedMutexGuard<OwnerWork>;

/// The per-owner async locks (lock order position 1).
#[derive(Debug)]
pub(crate) struct OwnerLocks {
    /// The process start on the monotonic clock: every create a previous
    /// controller process sent is unknown until a list that began at least
    /// [`NOT_AFTER_MARGIN`] after it (rule 3).
    started: MonoNanos,
    map: Mutex<HashMap<DidNostr, Arc<AsyncMutex<OwnerWork>>>>,
}

impl OwnerLocks {
    /// An empty map for a process that started at `started`
    /// ([`MonoNanos::now`] at server start).
    pub(crate) fn new(started: MonoNanos) -> Self {
        Self {
            started,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// When this controller process started, on the monotonic clock.
    pub(crate) fn started(&self) -> MonoNanos {
        self.started
    }

    /// The owner's mutex, created on first use. The map's own guard is
    /// held only for this lookup, never across a wait.
    fn entry(&self, owner: DidNostr) -> Arc<AsyncMutex<OwnerWork>> {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(owner).or_default())
    }

    /// Takes `owner`'s lock, waiting while another task holds it. For async
    /// code.
    pub(crate) async fn lock(&self, owner: DidNostr) -> OwnerGuard {
        self.entry(owner).lock_owned().await
    }

    /// Takes `owner`'s lock from a blocking thread (a handler inside
    /// `api::blocking`, or `spawn_blocking`).
    ///
    /// # Panics
    ///
    /// When called from an async task (tokio forbids blocking there).
    pub(crate) fn blocking_lock(&self, owner: DidNostr) -> OwnerGuard {
        self.entry(owner).blocking_lock_owned()
    }

    /// Takes `owner`'s lock if no one holds it.
    pub(crate) fn try_lock(&self, owner: DidNostr) -> Option<OwnerGuard> {
        self.entry(owner).try_lock_owned().ok()
    }
}

/// A create sent to the runner whose outcome the controller does not know:
/// the call timed out, disconnected, or was interrupted (rule 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnknownCreate {
    /// The create's lease.
    pub(crate) lease: LeaseId,
    /// The `not_after` the create carried; the runner begins no create past
    /// it.
    pub(crate) not_after: MonoNanos,
}

/// What one owner's lock protects: the facts both the launch path and the
/// enforcement worker read for rule 3. Held in memory only; a restart
/// starts empty and [`OwnerLocks::started`] covers the previous process.
#[derive(Debug, Default)]
pub(crate) struct OwnerWork {
    unknown_creates: Vec<UnknownCreate>,
    last_create_finished: Option<MonoNanos>,
}

impl OwnerWork {
    /// Records a create whose outcome is unknown. Call it under the lock,
    /// before releasing it, whenever a create call fails without an answer
    /// ([`RunnerError::is_unreachable`](crate::runner_client::RunnerError::is_unreachable)).
    pub(crate) fn record_unknown_create(&mut self, lease: LeaseId, not_after: MonoNanos) {
        if let Some(known) = self.unknown_creates.iter_mut().find(|c| c.lease == lease) {
            known.not_after = known.not_after.max(not_after);
        } else {
            self.unknown_creates
                .push(UnknownCreate { lease, not_after });
        }
    }

    /// Records that a create call finished with an answer at `at`.
    pub(crate) fn create_finished(&mut self, at: MonoNanos) {
        self.last_create_finished = Some(self.last_create_finished.map_or(at, |t| t.max(at)));
    }

    /// When the last create call for this owner finished with an answer.
    pub(crate) fn last_create_finished(&self) -> Option<MonoNanos> {
        self.last_create_finished
    }

    /// Forgets the unknown create of `lease` because its outcome is now
    /// known: a list showed its container, or a stop and a list ordered
    /// after it completed. Returns whether it was recorded.
    pub(crate) fn resolve_create(&mut self, lease: &LeaseId) -> bool {
        let before = self.unknown_creates.len();
        self.unknown_creates.retain(|c| &c.lease != lease);
        self.unknown_creates.len() != before
    }

    /// The creates of unknown outcome still recorded.
    pub(crate) fn unknown_creates(&self) -> &[UnknownCreate] {
        &self.unknown_creates
    }

    /// Whether an empty list for this owner that **began** at `list_began`
    /// proves the owner's work stopped (rule 3): the list began at least
    /// [`NOT_AFTER_MARGIN`] after this process started (covering every
    /// create a previous process sent), and after the `not_after` of every
    /// unknown create still recorded.
    ///
    /// A list that is not empty proves nothing either way; the caller stops
    /// what it shows and lists again.
    pub(crate) fn empty_list_proves_stopped(
        &self,
        list_began: MonoNanos,
        process_started: MonoNanos,
    ) -> bool {
        process_started
            .saturating_add(NOT_AFTER_MARGIN)
            .has_passed(list_began)
            && self
                .unknown_creates
                .iter()
                .all(|c| c.not_after.has_passed(list_began))
    }

    /// After an empty list that began at `list_began`: forgets every
    /// unknown create whose `not_after` had passed when the list began
    /// (the runner can no longer begin it, and the list shows it did not
    /// land). Returns how many were forgotten.
    pub(crate) fn settle_after_empty_list(&mut self, list_began: MonoNanos) -> usize {
        let before = self.unknown_creates.len();
        self.unknown_creates
            .retain(|c| !c.not_after.has_passed(list_began));
        before - self.unknown_creates.len()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use stratum_node_core::{DidNostr, NostrSecretKey};
    use stratum_work_wire::lease::{LeaseId, MonoNanos};

    use super::{OwnerLocks, OwnerWork};

    const SEC: u64 = 1_000_000_000;

    fn owner(byte: u8) -> DidNostr {
        NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("fixed test key")
            .public()
    }

    fn lease(byte: u8) -> LeaseId {
        LeaseId::from_bytes([byte; 16])
    }

    #[tokio::test]
    async fn two_owners_are_held_at_once_and_one_owner_excludes_a_second_holder() {
        let locks = OwnerLocks::new(MonoNanos::new(0));
        let a = locks.lock(owner(1)).await;
        let b = tokio::time::timeout(Duration::from_secs(1), locks.lock(owner(2)))
            .await
            .expect("another owner's lock is independent");
        assert!(
            locks.try_lock(owner(1)).is_none(),
            "the same owner's lock is not taken twice"
        );
        let waiting = tokio::time::timeout(Duration::from_millis(50), locks.lock(owner(1))).await;
        assert!(waiting.is_err(), "a second taker waits while it is held");
        drop(a);
        let again = tokio::time::timeout(Duration::from_secs(1), locks.lock(owner(1)))
            .await
            .expect("taken once released");
        drop((again, b));
    }

    #[tokio::test]
    async fn owner_work_survives_between_guards() {
        let locks = OwnerLocks::new(MonoNanos::new(0));
        {
            let mut work = locks.lock(owner(3)).await;
            work.record_unknown_create(lease(9), MonoNanos::new(40 * SEC));
        }
        let work = locks.lock(owner(3)).await;
        assert_eq!(work.unknown_creates().len(), 1, "kept after release");
        drop(work);
        let other = locks.lock(owner(4)).await;
        assert!(other.unknown_creates().is_empty(), "per owner");
    }

    #[test]
    fn blocking_lock_works_from_a_blocking_thread() {
        let locks = std::sync::Arc::new(OwnerLocks::new(MonoNanos::new(0)));
        let held = locks.blocking_lock(owner(5));
        let other = std::sync::Arc::clone(&locks);
        let probe = std::thread::spawn(move || other.try_lock(owner(5)).is_none());
        assert!(probe.join().expect("probe"), "held across threads");
        drop(held);
        assert!(locks.try_lock(owner(5)).is_some(), "released on drop");
    }

    #[test]
    fn e3b_23_an_empty_list_proves_stopped_only_30_s_after_start_and_after_every_unknown_not_after()
    {
        let started = MonoNanos::new(100 * SEC);
        let mut work = OwnerWork::default();
        assert!(
            !work.empty_list_proves_stopped(MonoNanos::new(129 * SEC), started),
            "a list begun 29 s after start proves nothing: the previous process's creates are unknown"
        );
        assert!(
            work.empty_list_proves_stopped(MonoNanos::new(131 * SEC), started),
            "31 s after start, an empty list proves stopped"
        );
        work.record_unknown_create(lease(1), MonoNanos::new(200 * SEC));
        assert!(
            !work.empty_list_proves_stopped(MonoNanos::new(150 * SEC), started),
            "an unknown create whose not_after has not passed keeps the scope stopping"
        );
        assert_eq!(work.settle_after_empty_list(MonoNanos::new(150 * SEC)), 0);
        assert!(work.empty_list_proves_stopped(MonoNanos::new(201 * SEC), started));
        assert_eq!(work.settle_after_empty_list(MonoNanos::new(201 * SEC)), 1);
        assert!(work.unknown_creates().is_empty(), "settled");
    }

    #[test]
    fn e3b_23_a_resolved_create_no_longer_holds_the_scope() {
        let started = MonoNanos::new(0);
        let mut work = OwnerWork::default();
        work.record_unknown_create(lease(1), MonoNanos::new(500 * SEC));
        work.record_unknown_create(lease(1), MonoNanos::new(400 * SEC));
        assert_eq!(work.unknown_creates().len(), 1, "one record per lease");
        assert_eq!(
            work.unknown_creates()[0].not_after,
            MonoNanos::new(500 * SEC),
            "the later not_after is kept"
        );
        assert!(!work.empty_list_proves_stopped(MonoNanos::new(60 * SEC), started));
        assert!(work.resolve_create(&lease(1)), "was recorded");
        assert!(!work.resolve_create(&lease(1)), "only once");
        assert!(work.empty_list_proves_stopped(MonoNanos::new(60 * SEC), started));
        work.create_finished(MonoNanos::new(70 * SEC));
        work.create_finished(MonoNanos::new(65 * SEC));
        assert_eq!(work.last_create_finished(), Some(MonoNanos::new(70 * SEC)));
    }
}
