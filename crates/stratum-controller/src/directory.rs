//! The member directory the gate long-polls on `gate.sock` (E2.14), the
//! write pause a backup or archive installs (E2.22, E2.23, E3a.16), the
//! low-space flag (E2.20), the one gate the node serves and the
//! enforcement of each suspension (E3a.2).
//!
//! Each controller start draws a random 16-byte epoch. The revision starts
//! at 1 and is held in memory only; it counts every change the gate must
//! see: a member entering or leaving a listed state (`provisioned`,
//! `active`, `suspended`), a change of a member's `over_quota`, a pause or
//! resume, a low-space change and any applied configuration (the limits
//! may have changed). A revision is never visible before the change it
//! announces has been committed: a membership change takes a
//! [`Reservation`] (the directory lock) before its store transaction, reads
//! the revision it will publish inside the transaction, and publishes it
//! after the commit while still holding the lock, so no other change can
//! publish that number or a later one first. An answer reads the revision
//! before it reads the members, so a gate that holds revision `r` holds at
//! least the membership committed before `r` was announced.
//!
//! # One gate
//!
//! The node serves exactly one gate, tracked by the boot identifier it
//! sends. A request from another boot identifier is refused while the
//! tracked gate is live: it has a request in progress, or was sent an
//! answer less than [`ENFORCEMENT_FALLBACK`] ago (its lease may still be
//! running). A refused request is still recorded as a report, so a backup
//! or archive waiting for the tracked gate to drain fails as soon as
//! another gate appears; it never becomes the tracked gate or the report a
//! later pause starts from.
//!
//! # Enforcement
//!
//! A suspension (key, generation, suspension number) is `enforcing` until
//! the tracked gate polls, in this epoch, holding a revision at or after the
//! one that first listed it, or until [`ENFORCEMENT_FALLBACK`] has passed
//! since the later of this start and the last answer sent. The revision
//! that first listed a suspension made in this epoch is recorded when it is
//! published; a suspension already in the store at start was listed by
//! revision 1. Resume and removal forget the record, so a later suspension
//! starts again at `enforcing`. Nothing here is stored: after a restart
//! every suspension is `enforcing` until the gate polls in the new epoch or
//! the fallback passes. Times come from the clock's monotonic reading.
//!
//! The gate reports, on every request, its boot identifier, whether it is
//! drained (writes paused and no write permit held) and whether it is
//! tainted. A backup or archive waits on those reports.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, Enforcement};
use tokio::sync::watch;

/// Seconds every directory answer renews the gate's lease for.
pub const DIRECTORY_LEASE_SECS: u64 = 300;

/// Longest long poll a gate may ask for, in seconds.
pub const MAX_DIRECTORY_WAIT_SECS: u64 = 30;

/// How long a backup waits for the paused gate to report itself drained.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(90);

/// How long after the later of the controller's start and the last
/// directory answer sent every suspension counts as enforced: 310 seconds.
///
/// The gate's lease runs [`DIRECTORY_LEASE_SECS`] (300 s) from the moment
/// it sent the poll an answer replies to, so no lease outlives the
/// answer's sending by more than 300 s; 10 s more allow for the two clocks
/// running at different rates. A gate that never received the suspension
/// then holds an expired lease and refuses every pod request. The same
/// span decides how long the tracked gate stays live after its last answer.
pub const ENFORCEMENT_FALLBACK: Duration = Duration::from_secs(310);

/// Whether the pod volume has enough free space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Space {
    /// At or above `limits.min_pod_free_bytes`, or the check is off.
    Enough,
    /// Below `limits.min_pod_free_bytes`.
    Low,
}

/// What one directory request reports, before it is numbered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReportedState {
    /// The gate's boot identifier.
    pub(crate) gate: String,
    /// The revision applied in this epoch, if the gate named this epoch.
    pub(crate) applied: Option<u64>,
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
    /// Whether this request came from the tracked gate (or became it);
    /// `false` for a second gate's refused request.
    pub(crate) accepted: bool,
}

/// What the gate said on one directory request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GateReport {
    /// Increases with every report received, so a waiter can tell new
    /// reports from old.
    pub(crate) seq: u64,
    /// The gate's boot identifier.
    pub(crate) gate: String,
    /// The revision the gate has applied in this controller's epoch;
    /// `None` when it named another epoch or none.
    pub(crate) applied: Option<u64>,
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
    /// Whether the request was accepted; see [`ReportedState::accepted`].
    pub(crate) accepted: bool,
}

/// The parts of the directory that change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectoryState {
    pub(crate) rev: u64,
    pub(crate) paused: bool,
    pub(crate) low_space: bool,
}

impl DirectoryState {
    /// The `pod_writes` value: a pause wins over low space.
    pub(crate) fn pod_writes(self) -> &'static str {
        if self.paused {
            "paused"
        } else if self.low_space {
            "low_space"
        } else {
            "open"
        }
    }
}

/// Why a backup's wait for the gate failed (E2.23).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum DrainError {
    /// No report of a drained, untainted gate arrived in time.
    #[error("the gate did not report itself drained in time")]
    NotDrained,
    /// A gate with another boot identifier answered after the pause.
    #[error("the gate's boot identifier changed during the pause")]
    GateChanged,
    /// The paused gate reported itself tainted.
    #[error("the gate reported itself tainted")]
    Tainted,
    /// The gate that drained reported itself no longer drained.
    #[error("the gate stopped reporting itself drained")]
    NoLongerDrained,
    /// The server is shutting down.
    #[error("the server is shutting down")]
    ShuttingDown,
}

/// The directory's in-memory state, shared by the gate handler, the
/// backup, the reconciler and the free-space monitor.
#[derive(Debug)]
pub(crate) struct Directory {
    epoch: String,
    state: Mutex<DirectoryState>,
    changes: watch::Sender<DirectoryState>,
    reports: watch::Sender<Option<GateReport>>,
    report_seq: Mutex<u64>,
    /// The last accepted report: where a pause's wait starts from.
    last_accepted: Mutex<Option<GateReport>>,
    gates: Mutex<Gates>,
}

/// The gate the node serves and what it has acknowledged.
#[derive(Debug)]
struct Gates {
    /// The monotonic reading at this start.
    started: Duration,
    /// When the last answer was sent, to any gate.
    last_answer: Option<Duration>,
    tracked: Option<TrackedGate>,
    /// The highest revision the tracked gate has reported holding in this
    /// epoch.
    acknowledged: Option<u64>,
    /// The revision that first listed each suspension made in this epoch.
    listed: HashMap<DidNostr, Listing>,
}

/// The tracked gate.
#[derive(Debug)]
struct TrackedGate {
    id: String,
    /// Requests from it in progress.
    in_progress: u32,
    /// When it was last sent an answer.
    last_answer: Option<Duration>,
}

/// Which suspension a listing belongs to and the revision that first
/// listed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Listing {
    generation: u64,
    suspension: u64,
    rev: u64,
}

/// A suspension, named as E3a.2 names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SuspensionId {
    pub(crate) did: DidNostr,
    pub(crate) generation: u64,
    pub(crate) suspension: u64,
}

/// A request from a second gate while the tracked one is live.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("another gate is connected to this node")]
pub(crate) struct SecondGate;

/// A request from the tracked gate, counted as in progress until dropped.
#[derive(Debug)]
pub(crate) struct GateVisit<'a> {
    directory: &'a Directory,
    gate: String,
}

impl GateVisit<'_> {
    /// Records that an answer is being sent to this gate now.
    pub(crate) fn answered(&self, now: Duration) {
        let mut gates = self.directory.gates();
        gates.last_answer = Some(now);
        if let Some(tracked) = gates.tracked.as_mut().filter(|t| t.id == self.gate) {
            tracked.last_answer = Some(now);
        }
    }
}

impl Drop for GateVisit<'_> {
    fn drop(&mut self) {
        let mut gates = self.directory.gates();
        if let Some(tracked) = gates.tracked.as_mut().filter(|t| t.id == self.gate) {
            tracked.in_progress = tracked.in_progress.saturating_sub(1);
        }
    }
}

/// The directory lock, held from before a membership change's store
/// transaction until the revision announcing it is published.
#[derive(Debug)]
pub(crate) struct Reservation<'a> {
    directory: &'a Directory,
    state: MutexGuard<'a, DirectoryState>,
}

impl Reservation<'_> {
    /// The revision [`publish`](Self::publish) will announce.
    pub(crate) fn next_rev(&self) -> u64 {
        self.state.rev.saturating_add(1)
    }

    /// Announces the committed change; returns its revision.
    pub(crate) fn publish(mut self) -> u64 {
        self.state.rev = self.state.rev.saturating_add(1);
        self.directory.changes.send_replace(*self.state);
        self.state.rev
    }

    /// Announces a committed suspension and records that this revision is
    /// the one that first lists it.
    pub(crate) fn publish_suspension(mut self, id: SuspensionId) -> u64 {
        let rev = self.state.rev.saturating_add(1);
        self.directory.gates().listed.insert(
            id.did,
            Listing {
                generation: id.generation,
                suspension: id.suspension,
                rev,
            },
        );
        self.state.rev = rev;
        self.directory.changes.send_replace(*self.state);
        rev
    }

    /// Announces a committed change that ended `did`'s suspension (resume
    /// or removal) and forgets its enforcement record.
    pub(crate) fn publish_ended(self, did: DidNostr) -> u64 {
        self.directory.gates().listed.remove(&did);
        self.publish()
    }
}

impl Directory {
    /// A directory with a fresh random epoch at revision 1, started at the
    /// monotonic reading `now`.
    pub(crate) fn new(now: Duration) -> std::io::Result<Self> {
        let epoch = crate::fsutil::random_hex(16)?;
        let initial = DirectoryState {
            rev: 1,
            paused: false,
            low_space: false,
        };
        Ok(Self {
            epoch,
            state: Mutex::new(initial),
            changes: watch::Sender::new(initial),
            reports: watch::Sender::new(None),
            report_seq: Mutex::new(0),
            last_accepted: Mutex::new(None),
            gates: Mutex::new(Gates {
                started: now,
                last_answer: None,
                tracked: None,
                acknowledged: None,
                listed: HashMap::new(),
            }),
        })
    }

    fn gates(&self) -> MutexGuard<'_, Gates> {
        self.gates.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the directory lock for a membership change; see
    /// [`Reservation`]. Callers hold the core lock already: the order is
    /// always core, then directory.
    pub(crate) fn reserve(&self) -> Reservation<'_> {
        Reservation {
            directory: self,
            state: self.state.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }

    /// Admits a request from boot identifier `gate` at monotonic time
    /// `now`, or refuses it as a second gate. An admitted request is in
    /// progress until the returned visit is dropped; `applied` (the
    /// revision it holds in this epoch, if any) counts as acknowledged.
    pub(crate) fn visit(
        &self,
        gate: &str,
        applied: Option<u64>,
        now: Duration,
    ) -> Result<GateVisit<'_>, SecondGate> {
        let mut gates = self.gates();
        let live = gates.tracked.as_ref().is_some_and(|tracked| {
            tracked.id != gate
                && (tracked.in_progress > 0
                    || tracked
                        .last_answer
                        .is_some_and(|at| now.saturating_sub(at) < ENFORCEMENT_FALLBACK))
        });
        if live {
            return Err(SecondGate);
        }
        match gates.tracked.as_mut() {
            Some(tracked) if tracked.id == gate => tracked.in_progress += 1,
            _ => {
                gates.tracked = Some(TrackedGate {
                    id: gate.to_owned(),
                    in_progress: 1,
                    last_answer: None,
                });
            }
        }
        if let Some(rev) = applied {
            gates.acknowledged = Some(gates.acknowledged.map_or(rev, |seen| seen.max(rev)));
        }
        Ok(GateVisit {
            directory: self,
            gate: gate.to_owned(),
        })
    }

    /// The enforcement of suspension `id` at monotonic time `now`, for the
    /// member's current suspension. See the module documentation.
    pub(crate) fn enforcement(&self, id: SuspensionId, now: Duration) -> Enforcement {
        let gates = self.gates();
        let listed = gates
            .listed
            .get(&id.did)
            .filter(|l| l.generation == id.generation && l.suspension == id.suspension)
            .map_or(1, |l| l.rev);
        Self::decide(&gates, listed, now)
    }

    /// The enforcement of a suspension that `next_rev` is about to list,
    /// at monotonic time `now`: what a fresh `suspend` answers.
    pub(crate) fn enforcement_of_new(&self, next_rev: u64, now: Duration) -> Enforcement {
        Self::decide(&self.gates(), next_rev, now)
    }

    fn decide(gates: &Gates, listed: u64, now: Duration) -> Enforcement {
        let acknowledged = gates.acknowledged.is_some_and(|rev| rev >= listed);
        let since = gates
            .last_answer
            .map_or(gates.started, |at| at.max(gates.started));
        if acknowledged || now.saturating_sub(since) >= ENFORCEMENT_FALLBACK {
            Enforcement::Enforced
        } else {
            Enforcement::Enforcing
        }
    }

    /// This start's epoch, 32 lowercase hex characters.
    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The current state.
    pub(crate) fn state(&self) -> DirectoryState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut DirectoryState) -> bool) -> DirectoryState {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if change(&mut state) {
            state.rev = state.rev.saturating_add(1);
            self.changes.send_replace(*state);
        }
        *state
    }

    /// Announces a committed change the gate must see, for a change that
    /// cannot race a membership change's revision (provisioning,
    /// activation, configuration).
    pub(crate) fn bump(&self) -> u64 {
        self.update(|_| true).rev
    }

    /// Pauses pod writes; returns the revision that carries the pause.
    pub(crate) fn pause(&self) -> u64 {
        self.update(|state| !std::mem::replace(&mut state.paused, true))
            .rev
    }

    /// Resumes pod writes; returns the revision that carries the change.
    pub(crate) fn resume(&self) -> u64 {
        self.update(|state| std::mem::replace(&mut state.paused, false))
            .rev
    }

    /// Records whether the pod volume is low on space.
    pub(crate) fn set_space(&self, space: Space) {
        let low = space == Space::Low;
        self.update(|state| std::mem::replace(&mut state.low_space, low) != low);
    }

    /// A receiver that sees every state change.
    pub(crate) fn subscribe(&self) -> watch::Receiver<DirectoryState> {
        self.changes.subscribe()
    }

    /// Wakes every long poll and drain wait without changing anything, for
    /// shutdown.
    pub(crate) fn wake_all(&self) {
        self.changes.send_modify(|_| {});
        self.reports.send_modify(|_| {});
    }

    /// Records one gate report.
    pub(crate) fn record_report(&self, report: ReportedState) {
        let seq = {
            let mut seq = self
                .report_seq
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *seq = seq.saturating_add(1);
            *seq
        };
        let report = GateReport {
            seq,
            gate: report.gate,
            applied: report.applied,
            drained: report.drained,
            tainted: report.tainted,
            accepted: report.accepted,
        };
        if report.accepted {
            *self
                .last_accepted
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(report.clone());
        }
        self.reports.send_replace(Some(report));
    }

    /// The last report received, accepted or not, if any.
    pub(crate) fn last_report(&self) -> Option<GateReport> {
        self.reports.borrow().clone()
    }

    /// The last report from the tracked gate, if any: where a pause's wait
    /// for the drain starts from.
    pub(crate) fn last_accepted_report(&self) -> Option<GateReport> {
        self.last_accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Checks, after a drain, that the latest report still comes from
    /// `gate`, the gate that drained, applies `paused_rev` or later in this
    /// epoch, and is drained and untainted (E2.23). A backup calls this
    /// once its archive is built and before it publishes it.
    pub(crate) fn still_drained(&self, gate: &str, paused_rev: u64) -> Result<(), DrainError> {
        let Some(latest) = self.last_report() else {
            return Err(DrainError::NoLongerDrained);
        };
        if latest.gate != gate {
            return Err(DrainError::GateChanged);
        }
        if latest.tainted {
            return Err(DrainError::Tainted);
        }
        if !latest.drained || latest.applied.is_none_or(|rev| rev < paused_rev) {
            return Err(DrainError::NoLongerDrained);
        }
        Ok(())
    }

    /// Waits until the paused gate reports itself drained and untainted.
    ///
    /// `paused_rev` is the revision that carries the pause and `before` the
    /// last report received before it. The paused gate is the gate that
    /// reported last before the pause, or, if none had, the first gate to
    /// report having applied `paused_rev`. Only reports that apply
    /// `paused_rev` or later in this epoch count as being about the pause.
    /// The wait fails as soon as a gate with another boot identifier
    /// reports, or the paused gate reports itself tainted, and after
    /// `timeout` otherwise.
    pub(crate) async fn wait_drained(
        &self,
        paused_rev: u64,
        before: Option<GateReport>,
        timeout: Duration,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<String, DrainError> {
        let mut paused_gate = before.as_ref().map(|report| report.gate.clone());
        let start_seq = before.as_ref().map_or(0, |report| report.seq);
        let mut reports = self.reports.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut seen = start_seq;
        loop {
            if *shutdown.borrow() {
                return Err(DrainError::ShuttingDown);
            }
            let latest = reports.borrow_and_update().clone();
            if let Some(report) = latest.filter(|report| report.seq > seen) {
                seen = report.seq;
                match &paused_gate {
                    Some(gate) if *gate != report.gate => return Err(DrainError::GateChanged),
                    Some(_) => {}
                    None => {
                        if report.accepted && report.applied.is_some_and(|rev| rev >= paused_rev) {
                            paused_gate = Some(report.gate.clone());
                        }
                    }
                }
                let about_pause = report.applied.is_some_and(|rev| rev >= paused_rev);
                if paused_gate.as_deref() == Some(report.gate.as_str()) && about_pause {
                    if report.tainted {
                        return Err(DrainError::Tainted);
                    }
                    if report.drained {
                        return Ok(report.gate);
                    }
                }
            }
            tokio::select! {
                changed = reports.changed() => {
                    if changed.is_err() {
                        return Err(DrainError::ShuttingDown);
                    }
                }
                () = tokio::time::sleep_until(deadline) => return Err(DrainError::NotDrained),
                _ = shutdown.changed() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use stratum_node_core::Enforcement;

    use super::{
        Directory, DrainError, ReportedState, SecondGate, SuspensionId, ENFORCEMENT_FALLBACK,
    };

    /// A drained, untainted report from `gate` having applied `applied`.
    fn report(gate: &str, applied: Option<u64>) -> ReportedState {
        ReportedState {
            gate: gate.to_owned(),
            applied,
            drained: true,
            tainted: false,
            accepted: true,
        }
    }

    fn directory() -> Directory {
        Directory::new(Duration::from_secs(1_000)).expect("directory")
    }

    fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn suspension(byte: u8, suspension: u64) -> SuspensionId {
        let key = stratum_node_core::NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("fixed test key");
        SuspensionId {
            did: key.public(),
            generation: 1,
            suspension,
        }
    }

    /// E3a.2: a second boot identifier is refused while the tracked gate
    /// has a request in progress or was answered less than 310 s ago, and
    /// accepted after that.
    #[test]
    fn e3a_2_a_second_gate_is_refused_while_the_first_is_live() {
        let directory = directory();
        let (a, b) = ("a".repeat(32), "b".repeat(32));
        let visit = directory.visit(&a, None, at(1_000)).expect("first gate");
        assert_eq!(
            directory.visit(&b, None, at(1_000)).err(),
            Some(SecondGate),
            "A in progress"
        );
        visit.answered(at(1_001));
        drop(visit);
        assert_eq!(
            directory.visit(&b, None, at(1_310)).err(),
            Some(SecondGate),
            "A answered 309 s ago"
        );
        drop(directory.visit(&a, None, at(1_310)).expect("A itself"));
        let b_visit = directory
            .visit(&b, None, at(1_001 + 310))
            .expect("A's lease is over");
        assert_eq!(
            directory.visit(&a, None, at(1_311)).err(),
            Some(SecondGate),
            "B is tracked now"
        );
        drop(b_visit);
        drop(
            directory
                .visit(&a, None, at(1_311))
                .expect("B was never answered, so holds no lease"),
        );
    }

    /// E3a.2: enforcement follows the listing revision, ends with the
    /// suspension, and falls back 310 s after the later of start and the
    /// last answer.
    #[test]
    fn e3a_2_enforcement_follows_acknowledgement_or_the_fallback() {
        let directory = directory();
        let gate = "a".repeat(32);
        let first = suspension(0x11, 1);
        let rev = {
            let reservation = directory.reserve();
            let next = reservation.next_rev();
            assert_eq!(
                directory.enforcement_of_new(next, at(1_000)),
                Enforcement::Enforcing,
                "new"
            );
            let published = reservation.publish_suspension(first);
            assert_eq!(published, next, "published what was reserved");
            published
        };
        let visit = directory
            .visit(&gate, Some(rev - 1), at(1_001))
            .expect("gate");
        visit.answered(at(1_001));
        drop(visit);
        assert_eq!(
            directory.enforcement(first, at(1_002)),
            Enforcement::Enforcing,
            "older revision"
        );
        drop(directory.visit(&gate, Some(rev), at(1_003)).expect("gate"));
        assert_eq!(
            directory.enforcement(first, at(1_003)),
            Enforcement::Enforced,
            "acknowledged"
        );

        // Resume, then a poll at the resume's revision: a later suspension
        // starts again at enforcing.
        let resumed = directory.reserve().publish_ended(first.did);
        drop(
            directory
                .visit(&gate, Some(resumed), at(1_004))
                .expect("gate"),
        );
        let second = suspension(0x11, 2);
        let rev2 = directory.reserve().publish_suspension(second);
        assert_eq!(
            directory.enforcement(second, at(1_005)),
            Enforcement::Enforcing,
            "second suspension"
        );
        drop(directory.visit(&gate, Some(rev2), at(1_006)).expect("gate"));
        assert_eq!(
            directory.enforcement(second, at(1_006)),
            Enforcement::Enforced,
            "second acknowledged"
        );

        // The fallback: 310 s after the last answer (sent at 1 001).
        let other = Directory::new(at(1_000)).expect("directory");
        let third = suspension(0x22, 1);
        other.reserve().publish_suspension(third);
        let visit = other.visit(&gate, None, at(1_100)).expect("gate");
        visit.answered(at(1_100));
        drop(visit);
        let edge = at(1_100) + ENFORCEMENT_FALLBACK;
        assert_eq!(
            other.enforcement(
                third,
                edge.checked_sub(Duration::from_secs(1))
                    .expect("after the start")
            ),
            Enforcement::Enforcing,
            "309 s"
        );
        assert_eq!(
            other.enforcement(third, edge),
            Enforcement::Enforced,
            "310 s"
        );
    }

    /// E3a.2: a suspension in the store at start was listed by revision 1;
    /// it is enforcing until the gate polls in this epoch or 310 s after
    /// the start.
    #[test]
    fn e3a_2_after_a_restart_enforcement_waits_for_a_poll_in_the_new_epoch() {
        let directory = directory();
        let old = suspension(0x33, 4);
        assert_eq!(
            directory.enforcement(old, at(1_000)),
            Enforcement::Enforcing,
            "at start"
        );
        assert_eq!(
            directory.enforcement(old, at(1_309)),
            Enforcement::Enforcing,
            "309 s"
        );
        assert_eq!(
            directory.enforcement(old, at(1_310)),
            Enforcement::Enforced,
            "310 s after start"
        );
        let polled = Directory::new(at(1_000)).expect("directory");
        drop(
            polled
                .visit(&"a".repeat(32), None, at(1_001))
                .expect("first poll, no epoch"),
        );
        assert_eq!(
            polled.enforcement(old, at(1_001)),
            Enforcement::Enforcing,
            "a poll naming no epoch is not an acknowledgement"
        );
        drop(
            polled
                .visit(&"a".repeat(32), Some(1), at(1_002))
                .expect("poll in this epoch"),
        );
        assert_eq!(
            polled.enforcement(old, at(1_002)),
            Enforcement::Enforced,
            "polled in the new epoch"
        );
    }

    /// K01: after the drain, the latest report must still come from the
    /// gate that drained, about the pause or later, drained and untainted.
    #[test]
    fn still_drained_checks_the_latest_report() {
        let directory = directory();
        let (a, b) = ("a".repeat(32), "b".repeat(32));
        assert_eq!(
            directory.still_drained(&a, 5),
            Err(DrainError::NoLongerDrained),
            "no report at all"
        );
        let cases = [
            (report(&a, Some(5)), Ok(())),
            (report(&a, Some(6)), Ok(())),
            (
                ReportedState {
                    drained: false,
                    tainted: true,
                    ..report(&b, None)
                },
                Err(DrainError::GateChanged),
            ),
            (report(&b, Some(5)), Err(DrainError::GateChanged)),
            (
                ReportedState {
                    tainted: true,
                    ..report(&a, Some(5))
                },
                Err(DrainError::Tainted),
            ),
            (
                ReportedState {
                    drained: false,
                    ..report(&a, Some(5))
                },
                Err(DrainError::NoLongerDrained),
            ),
            (report(&a, None), Err(DrainError::NoLongerDrained)),
            (report(&a, Some(4)), Err(DrainError::NoLongerDrained)),
        ];
        for (latest, want) in cases {
            directory.record_report(latest.clone());
            assert_eq!(directory.still_drained(&a, 5), want, "{latest:?}");
        }
    }

    #[test]
    fn revision_counts_changes_and_pause_wins_over_low_space() {
        let directory = directory();
        assert_eq!(directory.epoch().len(), 32, "16 bytes of hex");
        assert_eq!(directory.state().rev, 1, "starts at 1");
        assert_eq!(directory.state().pod_writes(), "open", "open");
        directory.set_space(super::Space::Low);
        assert_eq!(directory.state().rev, 2, "low space is a change");
        directory.set_space(super::Space::Low);
        assert_eq!(directory.state().rev, 2, "setting the same value is not");
        assert_eq!(directory.state().pod_writes(), "low_space", "low space");
        assert_eq!(directory.pause(), 3, "pause is a change");
        assert_eq!(directory.state().pod_writes(), "paused", "pause wins");
        assert_eq!(directory.bump(), 4, "membership change");
        let other = super::tests::directory();
        assert_ne!(other.epoch(), directory.epoch(), "fresh epoch per start");
    }
}
