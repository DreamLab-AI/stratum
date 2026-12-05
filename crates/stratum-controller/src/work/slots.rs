//! Workspace slots in the controller (Step 3b-3): what the runner last
//! reported about each slot, the slot lock, and the slot reconcile.
//!
//! # Lock order
//!
//! The slot lock ([`App::slot_lock`]) sits between the writer lock and
//! `Core`: **owner lock, writer lock, slot lock, `Core`, directory
//! reservation**, never reversed. One lock covers every slot, because slot
//! operations are rare. A path that needs an owner's lock and the slot
//! lock takes the owner's first; the reconcile, which finds the owner only
//! after reading a row, releases the slot lock, takes the owner lock,
//! retakes the slot lock and reads the row again.
//!
//! **No lock is held across a wipe**, which can take 30 minutes: the slot
//! is put in [`App::wiping`] instead, and every other slot path skips or
//! refuses a slot in that set.
//!
//! # The view
//!
//! [`SlotView`] is the controller's last `GET /v1/info` reading of the
//! runner's slots, kept in memory and `None` until the first read since
//! this process started. It is the source of the marker evidence an
//! invitation and a redemption need ([`SlotView::evidence_for`]) and of
//! the slots a consent may reserve ([`SlotView::candidates`]). It is
//! updated by every `info()` the controller makes and after every reserve
//! and wipe answer.
//!
//! Wave 0 of Step 3b-3 lands the view, the lock and the signatures here;
//! the reconcile's matrix (plan §3.6.2) is wave 1's.

#![expect(
    dead_code,
    reason = "Step 3b-3 wave 0 lands the slot state and signatures; wave 1's controller work calls them"
)]

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use stratum_node_core::DidNostr;
use stratum_work_wire::runner::{Info, SlotInfo};
use stratum_work_wire::BootId;

use crate::runner_client::RunnerHandle;
use crate::server::App;

/// The runner's slots as last read, with the runner boot that reported
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotSnapshot {
    /// The runner's boot identifier in that answer.
    pub(crate) boot: BootId,
    /// The slots, as the runner listed them.
    pub(crate) slots: Vec<SlotInfo>,
}

/// Whether a slot's marker names a key, as far as the controller knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Evidence {
    /// The runner has been read since start and no marker names the key.
    Absent,
    /// A marker names the key (in any generation, wipe begun or not).
    Present,
    /// The runner has not been read since this process started.
    Unknown,
}

/// The controller's last reading of the runner's slots; `None` inside
/// until the first read since start.
#[derive(Debug, Default)]
pub(crate) struct SlotView {
    inner: Mutex<Option<SlotSnapshot>>,
}

impl SlotView {
    /// Replaces the reading with `info`'s slots.
    pub(crate) fn update(&self, info: &Info) {
        let snapshot = SlotSnapshot {
            boot: info.boot,
            slots: info.slots.clone(),
        };
        *self.inner.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }

    /// Returns the last reading, or `None` when the runner has not been
    /// read since start.
    pub(crate) fn snapshot(&self) -> Option<SlotSnapshot> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Returns `true` once the runner has been read since start. A caller
    /// that must tell "no candidate" from "not read yet" asks this before
    /// [`candidates`](Self::candidates).
    pub(crate) fn is_known(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Whether a marker names `key`: any slot whose marker's owner is the
    /// key, whatever the generation, including a marker that records a
    /// wipe begun.
    pub(crate) fn evidence_for(&self, key: DidNostr) -> Evidence {
        match &*self.inner.lock().unwrap_or_else(PoisonError::into_inner) {
            None => Evidence::Unknown,
            Some(snapshot) => {
                let named = snapshot
                    .slots
                    .iter()
                    .any(|slot| slot.marker.is_some_and(|marker| marker.owner == key));
                if named {
                    Evidence::Present
                } else {
                    Evidence::Absent
                }
            }
        }
    }

    /// The slots a reservation may take: no marker, no wipe begun, no
    /// problem, and a usable size at or above `min_usable`; sorted by
    /// name. Empty when the runner has not been read since start.
    pub(crate) fn candidates(&self, min_usable: u64) -> Vec<String> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut names: Vec<String> = guard
            .iter()
            .flat_map(|snapshot| snapshot.slots.iter())
            .filter(|slot| {
                slot.marker.is_none()
                    && !slot.wiping
                    && slot.problem.is_none()
                    && slot.usable_bytes.is_some_and(|usable| usable >= min_usable)
            })
            .map(|slot| slot.slot.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

/// The slot state `App` holds for this start: the view, the slot lock and
/// the set of slots being wiped. `App::slots`, `App::slot_lock` and
/// `App::wiping` read its parts.
#[derive(Debug, Default)]
pub(crate) struct SlotShared {
    view: SlotView,
    lock: tokio::sync::Mutex<()>,
    wiping: Mutex<HashSet<String>>,
}

impl App {
    /// The runner's slots as last read.
    pub(crate) fn slots(&self) -> &SlotView {
        &self.slot_state.view
    }

    /// The slot lock: after the owner lock and the writer lock, before
    /// `Core`. Never held across a wipe.
    pub(crate) fn slot_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.slot_state.lock
    }

    /// The slots whose wipe is running in this process. A wipe adds its
    /// slot under the slot lock and removes it through a drop guard; the
    /// reconcile skips a slot in the set and a second wipe of it is
    /// refused.
    pub(crate) fn wiping(&self) -> &Mutex<HashSet<String>> {
        &self.slot_state.wiping
    }

    /// The running configuration's `limits.workspace_bytes_per_tenant`
    /// (live): the least usable size of a slot that may be reserved.
    /// Takes `Core` briefly: never call it while holding the guard.
    pub(crate) fn workspace_bytes_per_tenant(&self) -> u64 {
        self.core()
            .runtime
            .running
            .config()
            .workspace_bytes_per_tenant()
    }
}

/// The slot reconcile, called on every full pass of the container
/// reconcile once the runner has answered for this node, and once at
/// start, with the `info` that check read.
///
/// Wave 1 builds the matrix of plan §3.6.2 (record slots the store has
/// never seen, finish reservations, quarantine on disagreement, reserve on
/// demand). Until it lands this records the runner's reading in
/// [`App::slots`] and changes nothing in the store or on the runner.
#[expect(
    clippy::unused_async,
    reason = "the signature is final: wave 1's reconcile awaits the runner and the locks"
)]
pub(crate) async fn reconcile(app: &App, runner: &RunnerHandle, info: &Info) {
    let _ = runner;
    app.slots().update(info);
}

#[cfg(test)]
mod tests {
    use stratum_node_core::DidNostr;
    use stratum_work_wire::runner::{DaemonInfo, Info, SlotInfo, SlotMarker, SlotProblem};
    use stratum_work_wire::BootId;

    use super::{Evidence, SlotView};

    const GIB: u64 = 1 << 30;

    fn key(k: u8) -> DidNostr {
        let hex = match k {
            1 => "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
            2 => "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
            _ => "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
        };
        DidNostr::from_hex(hex).expect("a valid key")
    }

    fn slot(name: &str, usable: Option<u64>) -> SlotInfo {
        SlotInfo {
            slot: name.to_owned(),
            total_bytes: GIB + GIB / 10,
            usable_bytes: usable,
            marker: None,
            wiping: false,
            problem: None,
        }
    }

    fn info(boot: u8, slots: Vec<SlotInfo>) -> Info {
        Info {
            boot: BootId::from_bytes([boot; 16]),
            node: key(1),
            daemon: DaemonInfo {
                version: "test".to_owned(),
                cgroup_version: 2,
                cgroup_driver: "systemd".to_owned(),
                live_restore: false,
                security_options: Vec::new(),
            },
            images: Vec::new(),
            slots,
        }
    }

    #[test]
    fn e3b_29_evidence_is_unknown_until_the_runner_has_been_read() {
        let view = SlotView::default();
        assert!(!view.is_known(), "no read yet");
        assert_eq!(view.snapshot(), None, "no snapshot");
        assert_eq!(view.evidence_for(key(2)), Evidence::Unknown, "unknown");
        assert!(view.candidates(0).is_empty(), "no candidates before a read");

        view.update(&info(1, Vec::new()));
        assert!(view.is_known(), "read");
        assert_eq!(
            view.evidence_for(key(2)),
            Evidence::Absent,
            "a runner without slots names nobody"
        );
        assert!(view.candidates(0).is_empty(), "and offers nothing");
    }

    #[test]
    fn e3b_29_evidence_is_present_for_a_marker_in_any_generation_or_with_a_wipe_begun() {
        let view = SlotView::default();
        let mut marked = slot("slot0", Some(GIB));
        marked.marker = Some(SlotMarker {
            owner: key(2),
            generation: 7,
        });
        let mut wiping = slot("slot1", Some(GIB));
        wiping.marker = Some(SlotMarker {
            owner: key(3),
            generation: 1,
        });
        wiping.wiping = true;
        view.update(&info(1, vec![marked, wiping, slot("slot2", Some(GIB))]));
        assert_eq!(view.evidence_for(key(2)), Evidence::Present, "a marker");
        assert_eq!(
            view.evidence_for(key(3)),
            Evidence::Present,
            "a marker whose wipe has begun"
        );
        assert_eq!(view.evidence_for(key(1)), Evidence::Absent, "nobody else");

        // The next reading replaces the last: the wipe finished.
        view.update(&info(
            2,
            vec![slot("slot0", Some(GIB)), slot("slot1", Some(GIB))],
        ));
        assert_eq!(
            view.evidence_for(key(3)),
            Evidence::Absent,
            "after the wipe"
        );
        let snapshot = view.snapshot().expect("a snapshot");
        assert_eq!(snapshot.boot, BootId::from_bytes([2; 16]), "the new boot");
        assert_eq!(snapshot.slots.len(), 2, "the new slots");
    }

    #[test]
    fn e3b_28_candidates_are_unmarked_healthy_slots_of_at_least_the_minimum_by_name() {
        let view = SlotView::default();
        let mut marked = slot("slot1", Some(GIB));
        marked.marker = Some(SlotMarker {
            owner: key(2),
            generation: 1,
        });
        let mut wiping = slot("slot3", Some(GIB));
        wiping.wiping = true;
        let mut unmounted = slot("slot4", Some(GIB));
        unmounted.problem = Some(SlotProblem::NotMounted);
        view.update(&info(
            1,
            vec![
                slot("slot9", Some(GIB)),
                marked,
                slot("slot2", Some(GIB - 1)),
                wiping,
                unmounted,
                slot("slot5", None),
                slot("slot0", Some(GIB + 1)),
                slot("slot10", Some(GIB)),
            ],
        ));
        assert_eq!(
            view.candidates(GIB),
            ["slot0", "slot10", "slot9"],
            "only unmarked, healthy slots at or above the minimum, sorted by name"
        );
        assert_eq!(
            view.candidates(GIB - 1),
            ["slot0", "slot10", "slot2", "slot9"],
            "a lower minimum admits the smaller slot"
        );
        assert!(
            view.candidates(GIB + 2).is_empty(),
            "a minimum above every slot"
        );
    }
}
