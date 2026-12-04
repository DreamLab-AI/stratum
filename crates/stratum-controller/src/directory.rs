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
//! sends, and the newest gate wins. A request from a boot identifier never
//! seen before takes over at once: it becomes the tracked gate and is
//! answered normally, so restarting the gate causes no outage. The
//! identifier it replaced, and every earlier replaced identifier, is
//! refused for the rest of this epoch, including a long poll of its that
//! is parked at the moment of takeover: the takeover wakes it and it is
//! refused, never answered. Up to [`REPLACED_GATES_REMEMBERED`] replaced
//! identifiers are remembered, none ever forgotten; once that many have
//! been replaced in one epoch a further new identifier is refused rather
//! than taking over, so the bound fails closed (a restart of the
//! controller clears it).
//!
//! Every request's report is recorded, refused or not, in the same step
//! as the decision to admit or refuse it. A backup or archive waiting for
//! the gate to drain therefore fails as soon as any other gate reports,
//! including a takeover during the pause; a refused report is never the
//! report a later pause starts from.
//!
//! # Enforcement
//!
//! A suspension (key, generation, suspension number) is `enforcing` until
//! a gate polls, in this epoch, holding a revision at or after the one that
//! first listed it, or until [`ENFORCEMENT_FALLBACK`] has passed since the
//! later of this start and the last answer sent to any gate, with no
//! answer being built. An admitted request holds the fallback off from the
//! moment it is admitted until its answer is recorded as sent
//! ([`GateVisit::answered`]) or it ends unanswered: its answer reads the
//! members after admission and gives the gate a fresh lease, so the
//! fallback must not pass while it could still go out (review R01). The
//! answer is recorded as sent before its bytes are written; the gate's
//! lease runs from the moment it sent the poll, which is earlier still, so
//! no lease outlives the recorded time by more than 300 s. The revision
//! that first listed a suspension made in this epoch is recorded when it is
//! published; a suspension already in the store at start was listed by
//! revision 1. Resume and removal forget the record, so a later suspension
//! starts again at `enforcing`. Nothing here is stored: after a restart
//! every suspension is `enforcing` until the gate polls in the new epoch or
//! the fallback passes. Times come from the clock's monotonic reading.
//!
//! A replaced gate's lease may still be running for up to
//! [`ENFORCEMENT_FALLBACK`] after the last answer sent to it. Until that
//! much time has passed since the last answer sent to any replaced gate,
//! polls do not raise what counts as acknowledged: the floor stays at what
//! had been acknowledged when the first of those takeovers happened. The
//! acknowledgements made meanwhile are kept and count once the window has
//! passed. A suspension already acknowledged before a takeover stays
//! `enforced`: the gate that acknowledged it held its revision, and every
//! answer to the new gate is built later and so holds it too.
//!
//! The gate reports, on every request, its boot identifier, whether it is
//! drained (writes paused and no write permit held) and whether it is
//! tainted. A backup or archive waits on those reports.
//!
//! # Archive and a replaced gate's lease
//!
//! `enforced` says the tracked gate admits no new request; a replaced gate
//! whose lease may still run is not covered by the new gate's drained
//! report. An archive is therefore refused until
//! [`ENFORCEMENT_FALLBACK`] has passed since the last answer sent to any
//! replaced gate ([`Directory::archive_hold`], review R03). A restart
//! forgets which gates were replaced; the contract accepts that limit,
//! because the deployment never runs two gate processes at once (review
//! R20). Backup does not wait for a replaced gate either; the contract
//! accepts that limit too.

use std::collections::{HashMap, HashSet};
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
/// span is how long after the last answer sent to a replaced gate the
/// current gate's polls do not mark a suspension enforced.
pub const ENFORCEMENT_FALLBACK: Duration = Duration::from_secs(310);

/// How many replaced boot identifiers one epoch remembers and refuses:
/// 65 536, about 2 MiB of identifiers. None is ever forgotten within the
/// epoch. Once this many gates have been replaced, a further new boot
/// identifier is refused instead of taking over, so the bound fails closed
/// rather than letting a replaced gate back in; restarting the controller
/// starts a new epoch with an empty set.
pub const REPLACED_GATES_REMEMBERED: usize = 65_536;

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
    /// Whether the request came from the tracked gate or took over;
    /// `false` for a replaced gate's refused request.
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
    /// A gate with another boot identifier reported after the pause, or
    /// took over from the paused gate.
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
    /// Counts takeovers; a change wakes the replaced gate's parked poll.
    takeovers: watch::Sender<u64>,
    /// How many long polls are parked now, waiting for a change.
    parked: std::sync::atomic::AtomicUsize,
}

/// A long poll counted as parked while this lives.
#[derive(Debug)]
pub(crate) struct Parked<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The gate the node serves and what it has acknowledged.
#[derive(Debug)]
struct Gates {
    /// The monotonic reading at this start.
    started: Duration,
    /// When the last answer was sent, to any gate.
    last_answer: Option<Duration>,
    /// Admitted requests whose answer is neither recorded as sent nor
    /// abandoned; while any is pending the fallback does not pass.
    pending: usize,
    tracked: Option<TrackedGate>,
    /// Every boot identifier replaced in this epoch, at most
    /// [`REPLACED_GATES_REMEMBERED`].
    replaced: HashSet<String>,
    /// The latest answer sent to any gate since replaced.
    replaced_answer: Option<Duration>,
    /// The highest revision any gate has reported holding in this epoch.
    acknowledged: Option<u64>,
    /// What counted as acknowledged when the open replaced-gate window
    /// began; what counts while that window is open.
    floor: Option<u64>,
    /// The revision that first listed each suspension made in this epoch.
    listed: HashMap<DidNostr, Listing>,
}

impl Gates {
    /// Whether a replaced gate's lease may still be running at `now`.
    fn window_open(&self, now: Duration) -> bool {
        self.replaced_answer
            .is_some_and(|at| now.saturating_sub(at) < ENFORCEMENT_FALLBACK)
    }

    /// The highest revision that counts as acknowledged at `now`.
    fn effective_acknowledged(&self, now: Duration) -> Option<u64> {
        if self.window_open(now) {
            self.floor
        } else {
            self.acknowledged
        }
    }

    /// Makes `gate` the tracked gate at `now`, remembering the one it
    /// replaces.
    fn take_over(&mut self, gate: &str, now: Duration) {
        if let Some(old) = self.tracked.take() {
            if !self.window_open(now) {
                self.floor = self.acknowledged;
            }
            if let Some(at) = old.last_answer {
                self.replaced_answer = Some(self.replaced_answer.map_or(at, |seen| seen.max(at)));
            }
            self.replaced.insert(old.id);
        }
        self.tracked = Some(TrackedGate {
            id: gate.to_owned(),
            last_answer: None,
        });
    }

    fn is_tracked(&self, gate: &str) -> bool {
        self.tracked.as_ref().is_some_and(|t| t.id == gate)
    }

    /// Whether a new identifier may take over: not once
    /// [`REPLACED_GATES_REMEMBERED`] gates have been replaced this epoch.
    fn may_take_over(&self) -> bool {
        self.tracked.is_none() || self.replaced.len() < REPLACED_GATES_REMEMBERED
    }

    /// Releases one pending answer's hold on the fallback.
    fn release(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }
}

/// The tracked gate.
#[derive(Debug)]
struct TrackedGate {
    id: String,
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

/// Whether a directory request was admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    /// From the tracked gate, or a takeover.
    Accepted,
    /// From a replaced gate.
    Refused,
}

/// A request from a gate that a newer gate has replaced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a newer gate has taken over from this one")]
pub(crate) struct Replaced;

/// An admitted request from the tracked gate. While it exists and has not
/// been answered it holds the enforcement fallback off; dropping it
/// unanswered releases that hold.
#[derive(Debug)]
pub(crate) struct GateVisit<'a> {
    directory: &'a Directory,
    gate: String,
    takeovers: watch::Receiver<u64>,
    /// Whether this visit's hold on the fallback has been released.
    settled: bool,
}

impl GateVisit<'_> {
    /// Records that an answer is being sent to this gate at `now`, the last
    /// step before its bytes go out, and releases the visit's hold on the
    /// fallback in the same step.
    ///
    /// # Errors
    ///
    /// [`Replaced`] when another gate has taken over since the request was
    /// admitted; nothing is recorded then and no answer may be sent.
    pub(crate) fn answered(mut self, now: Duration) -> Result<(), Replaced> {
        let mut gates = self.directory.gates();
        self.settled = true;
        gates.release();
        let Some(tracked) = gates.tracked.as_mut().filter(|t| t.id == self.gate) else {
            return Err(Replaced);
        };
        tracked.last_answer = Some(now);
        gates.last_answer = Some(now);
        Ok(())
    }

    /// Resolves when another gate takes over after this request was
    /// admitted; a parked poll waits on it so the takeover wakes it.
    pub(crate) async fn replaced(&mut self) {
        if self.takeovers.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Drop for GateVisit<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.directory.gates().release();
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
                pending: 0,
                tracked: None,
                replaced: HashSet::new(),
                replaced_answer: None,
                acknowledged: None,
                floor: None,
                listed: HashMap::new(),
            }),
            takeovers: watch::Sender::new(0),
            parked: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Counts a long poll as parked until the returned guard is dropped.
    pub(crate) fn park(&self) -> Parked<'_> {
        self.parked
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Parked(&self.parked)
    }

    /// How many long polls are parked now.
    pub(crate) fn parked(&self) -> usize {
        self.parked.load(std::sync::atomic::Ordering::SeqCst)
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

    /// Admits or refuses one directory request at monotonic time `now`
    /// and records its report in the same step.
    ///
    /// The tracked gate is admitted. A boot identifier never seen before
    /// takes over: the tracked gate, if any, is remembered as replaced and
    /// its parked polls are woken. A replaced identifier is refused, and so
    /// is a new one once [`REPLACED_GATES_REMEMBERED`] gates have been
    /// replaced this epoch. An admitted request's `applied` (the revision
    /// it holds in this epoch, if any) is recorded as acknowledged; see the
    /// module documentation for when that counts. The admitted request
    /// holds the fallback off until it is answered or dropped.
    ///
    /// # Errors
    ///
    /// [`Replaced`] for a refused identifier; its report is still recorded,
    /// marked not accepted.
    pub(crate) fn visit(
        &self,
        report: ReportedState,
        now: Duration,
    ) -> Result<GateVisit<'_>, Replaced> {
        let mut gates = self.gates();
        let gate = report.gate.clone();
        if gates.replaced.contains(&gate) {
            self.record_report(report, Admission::Refused);
            return Err(Replaced);
        }
        if !gates.is_tracked(&gate) {
            if !gates.may_take_over() {
                tracing::error!(
                    gate = %gate,
                    remembered = REPLACED_GATES_REMEMBERED,
                    "a new gate was refused: this epoch has replaced the most gates it remembers; restart the controller"
                );
                self.record_report(report, Admission::Refused);
                return Err(Replaced);
            }
            gates.take_over(&gate, now);
            self.takeovers
                .send_modify(|count| *count = count.wrapping_add(1));
        }
        if let Some(rev) = report.applied {
            gates.acknowledged = Some(gates.acknowledged.map_or(rev, |seen| seen.max(rev)));
        }
        let takeovers = self.takeovers.subscribe();
        self.record_report(report, Admission::Accepted);
        gates.pending = gates.pending.saturating_add(1);
        Ok(GateVisit {
            directory: self,
            gate,
            takeovers,
            settled: false,
        })
    }

    /// Whether `gate` is the tracked gate now.
    fn is_current(&self, gate: &str) -> bool {
        self.gates().is_tracked(gate)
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
        let acknowledged = gates
            .effective_acknowledged(now)
            .is_some_and(|rev| rev >= listed);
        let since = gates
            .last_answer
            .map_or(gates.started, |at| at.max(gates.started));
        let fallback = gates.pending == 0 && now.saturating_sub(since) >= ENFORCEMENT_FALLBACK;
        if acknowledged || fallback {
            Enforcement::Enforced
        } else {
            Enforcement::Enforcing
        }
    }

    /// How long an archive must still wait at monotonic time `now` for any
    /// replaced gate's lease to have run out; `None` when it need not. The
    /// wait ends [`ENFORCEMENT_FALLBACK`] after the last answer sent to any
    /// gate replaced during this run. See the module documentation.
    pub(crate) fn archive_hold(&self, now: Duration) -> Option<Duration> {
        let gates = self.gates();
        let until = gates.replaced_answer?.saturating_add(ENFORCEMENT_FALLBACK);
        (now < until).then(|| until.saturating_sub(now))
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

    /// Records one gate report with the decision on its request.
    /// [`visit`](Self::visit) calls this under the gates lock, so reports
    /// are numbered in the order admission was decided.
    fn record_report(&self, report: ReportedState, admission: Admission) {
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
            accepted: admission == Admission::Accepted,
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

    /// Checks, after a drain, that `gate`, the gate that drained, is still
    /// the tracked gate and that the latest report comes from it, applies
    /// `paused_rev` or later in this epoch, and is drained and untainted
    /// (E2.23). A backup or archive calls this once it has read the data
    /// and before it publishes the result.
    pub(crate) fn still_drained(&self, gate: &str, paused_rev: u64) -> Result<(), DrainError> {
        let Some(latest) = self.last_report() else {
            return Err(DrainError::NoLongerDrained);
        };
        if latest.gate != gate || !latest.accepted || !self.is_current(gate) {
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
    /// reports (a takeover included), or the paused gate reports itself
    /// tainted, and after `timeout` otherwise. Only an accepted report from
    /// the gate that is tracked when it is examined can complete the wait,
    /// so a replaced gate's report never does.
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
                        if !report.accepted || !self.is_current(&report.gate) {
                            return Err(DrainError::GateChanged);
                        }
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
        Directory, DrainError, GateVisit, Replaced, ReportedState, SuspensionId,
        ENFORCEMENT_FALLBACK, REPLACED_GATES_REMEMBERED,
    };

    /// A drained, untainted report from `gate` having applied `applied`.
    fn report(gate: &str, applied: Option<u64>) -> ReportedState {
        ReportedState {
            gate: gate.to_owned(),
            applied,
            drained: true,
            tainted: false,
        }
    }

    /// A poll from `gate` holding `applied`, neither drained nor tainted.
    fn poll<'d>(
        directory: &'d Directory,
        gate: &str,
        applied: Option<u64>,
        now: Duration,
    ) -> Result<GateVisit<'d>, Replaced> {
        directory.visit(
            ReportedState {
                drained: false,
                ..report(gate, applied)
            },
            now,
        )
    }

    /// A poll from `gate` that is admitted and answered at `now`.
    fn answered_poll(directory: &Directory, gate: &str, applied: Option<u64>, now: Duration) {
        poll(directory, gate, applied, now)
            .expect("admitted")
            .answered(now)
            .expect("still the tracked gate");
    }

    fn directory() -> Directory {
        Directory::new(Duration::from_secs(1_000)).expect("directory")
    }

    fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn gate(byte: u8) -> String {
        format!("{byte:02x}").repeat(16)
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

    /// E3a.2: a boot identifier never seen before takes over at once,
    /// however recently the tracked gate was answered or whether it has a
    /// request in progress; every replaced identifier is refused from then
    /// on, including an answer being built for it at the takeover.
    #[test]
    fn e3a_2_a_new_gate_takes_over_at_once_and_the_replaced_one_is_refused() {
        let directory = directory();
        let (a, b, c) = (gate(0xa1), gate(0xb2), gate(0xc3));
        answered_poll(&directory, &a, None, at(1_000));
        let in_flight = poll(&directory, &a, None, at(1_001)).expect("A again");
        let b_visit = poll(&directory, &b, None, at(1_001)).expect("B takes over at once");
        assert_eq!(
            in_flight.answered(at(1_001)),
            Err(Replaced),
            "A's answer being built at the takeover is not sent"
        );
        b_visit.answered(at(1_001)).expect("B is answered");
        assert_eq!(
            poll(&directory, &a, None, at(1_002)).err(),
            Some(Replaced),
            "A is refused"
        );
        assert_eq!(
            poll(&directory, &a, None, at(100_000)).err(),
            Some(Replaced),
            "A stays refused long after its lease"
        );
        answered_poll(&directory, &b, None, at(1_003));
        answered_poll(&directory, &c, None, at(1_004));
        for (name, old) in [("A", &a), ("B", &b)] {
            assert_eq!(
                poll(&directory, old, None, at(1_005)).err(),
                Some(Replaced),
                "{name} is refused after C took over"
            );
        }
        let last = directory.last_report().expect("a report");
        assert!(
            !last.accepted && last.gate == b,
            "a refused request is recorded, not accepted: {last:?}"
        );
        assert_eq!(
            directory.last_accepted_report().map(|r| r.gate),
            Some(c),
            "a refused report is never where a pause starts from"
        );
    }

    /// E3a.2: a long poll parked when its gate is replaced is woken by the
    /// takeover, at once, and refused.
    #[tokio::test]
    async fn e3a_2_a_parked_poll_of_the_replaced_gate_is_woken_and_refused() {
        let directory = directory();
        let (a, b) = (gate(0xa1), gate(0xb2));
        let mut parked = poll(&directory, &a, None, at(1_000)).expect("A");
        let mut unchanged = directory.subscribe();
        unchanged.borrow_and_update();
        let woken = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                () = parked.replaced() => true,
                _ = unchanged.changed() => false,
            }
        });
        let takeover = async {
            tokio::task::yield_now().await;
            drop(poll(&directory, &b, None, at(1_001)).expect("B takes over"));
        };
        let (woken, ()) = tokio::join!(woken, takeover);
        assert_eq!(woken, Ok(true), "woken by the takeover, not a change");
        assert_eq!(parked.answered(at(1_001)), Err(Replaced), "and refused");
    }

    /// E3a.2: the gate restarts just before a suspension. The new gate's
    /// acknowledgement does not mark it enforced until 310 s after the old
    /// gate's last answer, then does with no further poll, well before the
    /// fallback (310 s after the new gate's own later answer).
    #[test]
    fn e3a_2_a_restart_just_before_a_suspension() {
        let directory = directory();
        let (a, b) = (gate(0xa1), gate(0xb2));
        answered_poll(&directory, &a, Some(1), at(1_000));
        answered_poll(&directory, &b, None, at(1_100));
        let first = suspension(0x11, 1);
        let rev = directory.reserve().publish_suspension(first);
        answered_poll(&directory, &b, Some(rev), at(1_101));
        for (secs, want) in [
            (1_101, Enforcement::Enforcing),
            (1_309, Enforcement::Enforcing),
            (1_310, Enforcement::Enforced),
        ] {
            assert_eq!(directory.enforcement(first, at(secs)), want, "at {secs}");
        }
        assert!(
            at(1_101) + ENFORCEMENT_FALLBACK > at(1_310),
            "the fallback alone would come later"
        );
    }

    /// E3a.2: the gate restarts just after a suspension the old gate
    /// acknowledged: it stays enforced. A suspension made after the
    /// takeover waits for the old gate's window to pass.
    #[test]
    fn e3a_2_a_restart_just_after_a_suspension() {
        let directory = directory();
        let (a, b) = (gate(0xa1), gate(0xb2));
        answered_poll(&directory, &a, None, at(1_000));
        let first = suspension(0x11, 1);
        let rev = directory.reserve().publish_suspension(first);
        answered_poll(&directory, &a, Some(rev), at(1_000));
        assert_eq!(
            directory.enforcement(first, at(1_000)),
            Enforcement::Enforced,
            "acknowledged by A"
        );
        answered_poll(&directory, &b, None, at(1_001));
        assert_eq!(
            directory.enforcement(first, at(1_001)),
            Enforcement::Enforced,
            "still enforced straight after B takes over"
        );
        let second = suspension(0x22, 1);
        let rev2 = directory.reserve().publish_suspension(second);
        answered_poll(&directory, &b, Some(rev2), at(1_002));
        assert_eq!(
            directory.enforcement(second, at(1_309)),
            Enforcement::Enforcing,
            "309 s after A's last answer"
        );
        assert_eq!(
            directory.enforcement(second, at(1_310)),
            Enforcement::Enforced,
            "310 s after A's last answer"
        );
        let third = suspension(0x33, 1);
        let rev3 = directory.reserve().publish_suspension(third);
        answered_poll(&directory, &b, Some(rev3), at(1_311));
        assert_eq!(
            directory.enforcement(third, at(1_311)),
            Enforcement::Enforced,
            "after the window, polls mark enforcement as before"
        );
    }

    /// E3a.2: with two takeovers in one window the window runs from the
    /// latest answer sent to any replaced gate, and the floor stays at
    /// what was acknowledged before the first takeover.
    #[test]
    fn e3a_2_two_takeovers_in_one_window() {
        let directory = directory();
        let (a, b, c) = (gate(0xa1), gate(0xb2), gate(0xc3));
        answered_poll(&directory, &a, Some(1), at(1_000));
        let first = suspension(0x11, 1);
        let rev = directory.reserve().publish_suspension(first);
        answered_poll(&directory, &b, None, at(1_001));
        answered_poll(&directory, &b, Some(rev), at(1_001));
        answered_poll(&directory, &c, Some(rev), at(1_002));
        assert_eq!(
            directory.enforcement(first, at(1_310)),
            Enforcement::Enforcing,
            "B, replaced and answered at 1 001, may still hold a lease"
        );
        assert_eq!(
            directory.enforcement(first, at(1_311)),
            Enforcement::Enforced,
            "310 s after B's last answer"
        );
    }

    /// E3a.2 and review R18: once the most identifiers one epoch remembers
    /// have been replaced, a further new identifier is refused rather than
    /// taking over, and every replaced one stays refused: the bound fails
    /// closed.
    #[test]
    fn e3a_2_the_replaced_set_fails_closed_at_its_bound() {
        let directory = directory();
        let id = |n: usize| format!("{n:032x}");
        for n in 0..=REPLACED_GATES_REMEMBERED {
            answered_poll(&directory, &id(n), None, at(1_000));
        }
        assert_eq!(
            directory.gates().replaced.len(),
            REPLACED_GATES_REMEMBERED,
            "every replaced identifier is remembered"
        );
        let newest = id(REPLACED_GATES_REMEMBERED);
        assert_eq!(
            poll(
                &directory,
                &id(REPLACED_GATES_REMEMBERED + 1),
                None,
                at(1_001)
            )
            .err(),
            Some(Replaced),
            "a further new identifier is refused"
        );
        assert!(directory.is_current(&newest), "the tracked gate stays");
        assert_eq!(
            poll(&directory, &id(0), None, at(1_002)).err(),
            Some(Replaced),
            "the first replaced identifier is still refused"
        );
        answered_poll(&directory, &newest, None, at(1_003));
    }

    /// Review R03: an archive waits 310 s after the last answer sent to a
    /// gate that has since been replaced, and not after a start alone.
    #[test]
    fn r03_archive_waits_out_a_replaced_gates_lease() {
        let directory = directory();
        assert_eq!(
            directory.archive_hold(at(1_000)),
            None,
            "a start alone holds no archive"
        );
        answered_poll(&directory, &gate(0xa1), Some(1), at(1_400));
        assert_eq!(
            directory.archive_hold(at(1_401)),
            None,
            "answers to the tracked gate do not hold an archive"
        );
        answered_poll(&directory, &gate_b(), Some(1), at(1_401));
        assert_eq!(
            directory.archive_hold(at(1_401)),
            Some(Duration::from_secs(309)),
            "A, replaced, was last answered at 1 400"
        );
        assert_eq!(
            directory.archive_hold(at(1_709)),
            Some(Duration::from_secs(1)),
            "1 709"
        );
        assert_eq!(directory.archive_hold(at(1_710)), None, "1 710");
    }

    /// Review R01: an answer being built holds the fallback off. The gate
    /// was last answered long ago; a poll is admitted, so its answer will
    /// carry the members read after this point and renew the lease. Until
    /// it is answered (or dropped unanswered) no suspension may count as
    /// enforced by the fallback, and once answered the 310 s run from the
    /// answer.
    #[test]
    fn r01_a_poll_being_answered_holds_off_the_fallback() {
        let directory = directory();
        let gate = gate(0xa1);
        let in_flight = poll(&directory, &gate, None, at(1_400)).expect("admitted");
        assert_eq!(
            directory.enforcement_of_new(2, at(1_400)),
            Enforcement::Enforcing,
            "an answer is being built: the fallback must wait for it"
        );
        drop(in_flight);
        assert_eq!(
            directory.enforcement_of_new(2, at(1_400)),
            Enforcement::Enforced,
            "dropped unanswered: nothing was sent, the fallback stands"
        );
        answered_poll(&directory, &gate, None, at(1_400));
        assert_eq!(
            directory.enforcement_of_new(2, at(1_709)),
            Enforcement::Enforcing,
            "309 s after the answer"
        );
        assert_eq!(
            directory.enforcement_of_new(2, at(1_710)),
            Enforcement::Enforced,
            "310 s after the answer"
        );
        let refused = poll(&directory, &gate, None, at(1_800)).expect("admitted");
        drop(poll(&directory, &gate_b(), None, at(1_800)).expect("takes over"));
        assert_eq!(
            refused.answered(at(1_800)),
            Err(Replaced),
            "replaced while being built"
        );
        assert_eq!(
            directory.gates().pending,
            0,
            "a refused answer releases its hold"
        );
    }

    fn gate_b() -> String {
        gate(0xb2)
    }

    /// Review R18: a replaced identifier is refused for the rest of the
    /// epoch, however many takeovers follow; none is forgotten and allowed
    /// back as new.
    #[test]
    fn r18_every_replaced_gate_is_refused_for_the_whole_epoch() {
        let directory = directory();
        for byte in 0..=40 {
            answered_poll(&directory, &gate(byte), None, at(1_000));
        }
        for byte in 0..40 {
            assert_eq!(
                poll(&directory, &gate(byte), None, at(1_001)).err(),
                Some(Replaced),
                "gate {byte} stays refused"
            );
        }
        assert!(directory.is_current(&gate(40)), "the newest is tracked");
    }

    /// K01 and E3a.2: a takeover during a pause fails the wait at once; a
    /// replaced gate's drained report about the pause never completes it;
    /// a takeover after the drain fails the check before publishing.
    #[tokio::test]
    async fn e3a_2_a_takeover_during_a_pause_fails_the_drain() {
        let (a, b) = (gate(0xa1), gate(0xb2));
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let wait = Duration::from_secs(5);

        // B takes over while the pause waits for A.
        let directory = directory();
        drop(poll(&directory, &a, None, at(1_000)).expect("A"));
        let before = directory.last_accepted_report();
        let paused = directory.pause();
        let waiting = directory.wait_drained(paused, before, wait, shutdown.clone());
        let takeover = async {
            tokio::task::yield_now().await;
            drop(directory.visit(report(&b, None), at(1_001)).expect("B"));
        };
        let (waited, ()) = tokio::join!(waiting, takeover);
        assert_eq!(waited, Err(DrainError::GateChanged), "takeover in a pause");

        // A, replaced before the pause, reports drained under it.
        let directory = super::tests::directory();
        drop(poll(&directory, &a, None, at(1_000)).expect("A"));
        drop(poll(&directory, &b, None, at(1_001)).expect("B"));
        let before = directory.last_accepted_report();
        let paused = directory.pause();
        let waiting = directory.wait_drained(paused, before, wait, shutdown.clone());
        let stale = async {
            tokio::task::yield_now().await;
            assert_eq!(
                directory.visit(report(&a, Some(paused)), at(1_002)).err(),
                Some(Replaced),
                "A is refused"
            );
        };
        let (waited, ()) = tokio::join!(waiting, stale);
        assert_eq!(
            waited,
            Err(DrainError::GateChanged),
            "a replaced gate's report does not drain the pause"
        );

        // A drains, then B takes over before the archive is published.
        let directory = super::tests::directory();
        drop(poll(&directory, &a, None, at(1_000)).expect("A"));
        let before = directory.last_accepted_report();
        let paused = directory.pause();
        let waiting = directory.wait_drained(paused, before, wait, shutdown.clone());
        let drains = async {
            tokio::task::yield_now().await;
            drop(
                directory
                    .visit(report(&a, Some(paused)), at(1_001))
                    .expect("A"),
            );
        };
        let (waited, ()) = tokio::join!(waiting, drains);
        assert_eq!(waited, Ok(a.clone()), "A drained");
        assert_eq!(directory.still_drained(&a, paused), Ok(()), "still drained");
        drop(
            directory
                .visit(report(&b, Some(paused)), at(1_002))
                .expect("B"),
        );
        assert_eq!(
            directory.still_drained(&a, paused),
            Err(DrainError::GateChanged),
            "B took over after the drain"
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
        let visit = poll(&directory, &gate, Some(rev - 1), at(1_001)).expect("gate");
        visit.answered(at(1_001)).expect("tracked");
        assert_eq!(
            directory.enforcement(first, at(1_002)),
            Enforcement::Enforcing,
            "older revision"
        );
        drop(poll(&directory, &gate, Some(rev), at(1_003)).expect("gate"));
        assert_eq!(
            directory.enforcement(first, at(1_003)),
            Enforcement::Enforced,
            "acknowledged"
        );

        // Resume, then a poll at the resume's revision: a later suspension
        // starts again at enforcing.
        let resumed = directory.reserve().publish_ended(first.did);
        drop(poll(&directory, &gate, Some(resumed), at(1_004)).expect("gate"));
        let second = suspension(0x11, 2);
        let rev2 = directory.reserve().publish_suspension(second);
        assert_eq!(
            directory.enforcement(second, at(1_005)),
            Enforcement::Enforcing,
            "second suspension"
        );
        drop(poll(&directory, &gate, Some(rev2), at(1_006)).expect("gate"));
        assert_eq!(
            directory.enforcement(second, at(1_006)),
            Enforcement::Enforced,
            "second acknowledged"
        );

        // The fallback: 310 s after the last answer (sent at 1 001).
        let other = Directory::new(at(1_000)).expect("directory");
        let third = suspension(0x22, 1);
        other.reserve().publish_suspension(third);
        let visit = poll(&other, &gate, None, at(1_100)).expect("gate");
        visit.answered(at(1_100)).expect("tracked");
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
        drop(poll(&polled, &"a".repeat(32), None, at(1_001)).expect("first poll, no epoch"));
        assert_eq!(
            polled.enforcement(old, at(1_001)),
            Enforcement::Enforcing,
            "a poll naming no epoch is not an acknowledgement"
        );
        drop(poll(&polled, &"a".repeat(32), Some(1), at(1_002)).expect("poll in this epoch"));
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
        // Each case on its own directory, after A has drained: a report
        // from B is a takeover.
        for (latest, want) in cases {
            let directory = super::tests::directory();
            drop(directory.visit(report(&a, Some(5)), at(1_000)));
            drop(directory.visit(latest.clone(), at(1_001)));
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
