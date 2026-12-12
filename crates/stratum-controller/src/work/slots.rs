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
//! **No lock is held across a reserve** either. The runner's `reserve`
//! runs a check container and can take up to [`RESERVE_TIMEOUT`]; the
//! owner's lock and the slot lock are held only around the store steps on
//! each side of it and the `info` read that follows it (the runner
//! client's default timeout, 10 s). While the call is out the slot is in
//! the set of slots being reserved: the reconcile skips it and a second
//! [`finish_reservation`] for it answers [`Finished::Pending`]. This is
//! sound because nothing else can move a `reserved` row meanwhile (purge
//! is offline, a wipe needs `wipe_pending` or `quarantined`, a launch
//! touches only `assigned` rows, and a member's release, which can move a
//! `reserved` row to `wipe_pending`, and a wipe are refused 409 while the
//! slot is in the set of slots being reserved), the runner refuses a second reserve of
//! a slot it is busy with, and the row is read again under the locks
//! before the answer is applied. The wait for the answer ends when
//! shutdown begins: the call is left to finish on its own thread, nothing
//! more is recorded, and a marker written meanwhile is what the next
//! start's reconcile finishes (`reserved` with its own marker).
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
//! # The reconcile
//!
//! [`reconcile`] runs after every full pass of the container reconcile
//! that reached the runner. It records the reading, then does the slot
//! work on a blocking thread of its own, so the container reconcile, the
//! exit poll and lease expiry never wait on a runner `reserve` (up to
//! 90 s). One slot pass runs at a time. Per store row it applies the
//! matrix in [`plan`], every quarantine and assignment first and the
//! unfinished reservations after them; then it reserves a slot for every
//! owner whose active installation asks for a workspace and who holds
//! none. It looks at the shutdown flag before every step.
//!
//! # Whom a quarantine names
//!
//! A quarantine that clears the row's owner records, in its reason, the
//! owner and generation the runner's marker names. When the runner shows
//! no marker it can read and the slot was its owner's (every case but a
//! reserve the runner refused), the reason records the pair the row held
//! instead ([`named_in_quarantine`]): otherwise the store would keep no
//! trace of whose data the slot holds, a purge would move nothing, and
//! the key could be admitted again while its old slot is quarantined.
//!
//! No slot is reserved for an owner while a quarantine's reason, a kept
//! owner or a marker the runner shows names that owner's exact generation
//! ([`named_elsewhere`]): the owner stays without a slot until the
//! administrator reinstates or wipes the one that names it. A replacement
//! would make the reinstatement impossible for good.
//!
//! The reading a pass starts with is old by the time it acts: a consent
//! may have reserved and assigned a slot since. So before anything is
//! changed the pass takes the row's owner lock and the slot lock, reads
//! the row again and asks the runner again. Every marker this controller
//! has written was written under the slot lock, so that second reading
//! agrees with the row.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use stratum_node_core::{DidNostr, ErrorCode};
use stratum_store::{
    Actor, InstallationState, MarkerIdentity, OwnerRecord, Quarantine, QuarantineCause,
    QuarantineSlot, SlotError, SlotSeen, SlotState, Store, WorkspaceMode, WorkspaceSlot,
};
use stratum_work_wire::runner::{
    codes, is_slot_name, ClientError, Info, ReserveRequest, Reserved, RunnerClient, SlotInfo,
    SlotMarker, SlotProblem, RESERVE_TIMEOUT,
};
use stratum_work_wire::BootId;

use super::wake::WakeCause;
use crate::runner_client::RunnerHandle;
use crate::server::App;

/// From this many reservations of one slot in a row that came to nothing
/// (the runner unreachable, busy, or its check container leaving no
/// report: 502 `daemon_error`), each further one is logged as an error:
/// the slot stays `reserved` and its owner's jobs wait, and nothing else
/// shows the administrator why.
const UNFINISHED_IS_AN_ERROR: u32 = 3;

/// Most slots one call of [`finish_reservation`] tries: each failed check
/// quarantines a slot, so this only bounds a runner that refuses every
/// slot it is asked about.
const MAX_RESERVE_TRIES: usize = 16;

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

/// The slot state `App` holds for this start: the view, the slot lock, the
/// set of slots being wiped and the slot pass that is running, if one is.
/// `App::slots`, `App::slot_lock` and `App::wiping` read its parts.
#[derive(Debug, Default)]
pub(crate) struct SlotShared {
    view: SlotView,
    lock: tokio::sync::Mutex<()>,
    wiping: Mutex<HashSet<String>>,
    /// The slots whose runner `reserve` is in flight in this process.
    reserving: Mutex<HashSet<String>>,
    pass: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Reservations in a row, per slot, that the runner neither finished
    /// nor refused for what the slot holds.
    unfinished: Mutex<HashMap<String, u32>>,
}

impl SlotShared {
    /// Counts one more reservation of `slot` that came to nothing, and
    /// returns how many there have been in a row.
    fn reserve_unfinished(&self, slot: &str) -> u32 {
        let mut counts = self
            .unfinished
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = counts.entry(slot.to_owned()).or_default();
        *count = count.saturating_add(1);
        *count
    }

    /// Forgets `slot`'s count: its reservation was finished, or the slot
    /// was quarantined.
    fn reserve_decided(&self, slot: &str) {
        self.unfinished
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(slot);
    }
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

    /// Whether `slot`'s wipe is running in this process.
    pub(crate) fn is_wiping(&self, slot: &str) -> bool {
        self.wiping()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(slot)
    }

    /// Whether a runner `reserve` of `slot` is in flight in this process.
    pub(crate) fn is_reserving(&self, slot: &str) -> bool {
        self.slot_state
            .reserving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(slot)
    }

    /// Whether shutdown has begun.
    fn stopping(&self) -> bool {
        *self.shutdown.borrow()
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

// ---------------------------------------------------------------- helpers

/// The runner's `workspace_mismatch` refusal code.
pub(crate) fn mismatch_code() -> &'static str {
    ErrorCode::WORKSPACE_MISMATCH.as_str()
}

/// A marker's owner and generation as the store records them.
pub(crate) fn identity(marker: SlotMarker) -> MarkerIdentity {
    MarkerIdentity {
        owner: marker.owner,
        generation: marker.generation,
    }
}

/// A blocking client for a reserve only: its timeout is
/// [`RESERVE_TIMEOUT`], above the runner's own bound on a check
/// container. Every `info` read uses the runner handle's own client, whose
/// timeout is the wire crate's default (10 s).
fn reserve_client(runner: &RunnerHandle) -> RunnerClient {
    RunnerClient::new(runner.socket()).with_timeout(RESERVE_TIMEOUT)
}

/// The owner and generation a quarantine that clears its row records in
/// its reason: what the runner's marker names, or, when the runner shows
/// none it can read, the pair the row held (`held`), so the slot still
/// names whose data it may hold. Pass `None` for `held` when the slot
/// never became its owner's (a reserve the runner refused).
pub(crate) fn named_in_quarantine(
    seen: Option<SlotMarker>,
    held: Option<(DidNostr, u64)>,
) -> Option<MarkerIdentity> {
    seen.map(identity)
        .or_else(|| held.map(|(owner, generation)| MarkerIdentity { owner, generation }))
}

/// Whether something other than the pair's own `reserved` or `assigned`
/// row names exactly `(owner, generation)`: a quarantined slot, by the
/// owner it kept or in its reason, or a marker the runner last showed on
/// another slot. While it does, no slot is reserved for the pair. A store
/// that cannot be read counts as naming it.
pub(crate) fn named_elsewhere(
    store: &Store,
    view: &SlotView,
    owner: DidNostr,
    generation: u64,
) -> bool {
    let pair = MarkerIdentity { owner, generation };
    let Ok(rows) = store.workspace_slots() else {
        return true;
    };
    let own = rows.iter().find(|row| {
        row.owner() == Some(owner)
            && row.generation() == Some(generation)
            && matches!(row.state(), SlotState::Reserved | SlotState::Assigned)
    });
    let quarantined = rows.iter().any(|row| {
        row.state() == SlotState::Quarantined
            && (row.owner().zip(row.generation()) == Some((owner, generation))
                || row.quarantine().and_then(|quarantine| quarantine.marker) == Some(pair))
    });
    let marked = view.snapshot().is_some_and(|snapshot| {
        snapshot.slots.iter().any(|seen| {
            seen.marker.map(identity) == Some(pair) && own.is_none_or(|row| row.slot() != seen.slot)
        })
    });
    quarantined || marked
}

/// Reads the runner's `info` and records its slots. `None`, and the last
/// reading kept, when the runner does not answer or answers for another
/// node. Call it from a blocking thread, never while holding `Core`, and
/// with the runner handle's own client ([`RunnerHandle::blocking`], 10 s)
/// whenever the owner's lock or the slot lock is held.
pub(crate) fn refresh(app: &App, client: &RunnerClient) -> Option<Info> {
    match client.info() {
        Ok(info) if info.node == app.node_did => {
            app.slots().update(&info);
            Some(info)
        }
        Ok(_) => None,
        Err(err) => {
            tracing::debug!(error = %err, "the runner's slots could not be read again");
            None
        }
    }
}

/// The quarantine cause a slot problem stands for. The store has no cause
/// for a changed filesystem identity, which is recorded as a changed size
/// (both say "not the filesystem the marker recorded"), nor for a slot the
/// runner cannot read, which is recorded as missing.
pub(crate) fn cause_of_problem(problem: SlotProblem) -> QuarantineCause {
    match problem {
        SlotProblem::NotMounted => QuarantineCause::NotMounted,
        SlotProblem::NotExt4 => QuarantineCause::NotExt4,
        SlotProblem::WrongOwner => QuarantineCause::WrongOwner,
        SlotProblem::SizeChanged | SlotProblem::FilesystemChanged => QuarantineCause::SizeChanged,
        SlotProblem::MarkerUnreadable => QuarantineCause::MarkerUnreadable,
        SlotProblem::MarkerOtherNode => QuarantineCause::MarkerOtherNode,
        _ => QuarantineCause::SlotMissing,
    }
}

/// The quarantine cause the `field` of a `workspace_mismatch` refusal
/// names: `not_empty`, `daemon_view_differs`, a slot problem, or (for
/// `marker` and anything unknown) a marker mismatch.
pub(crate) fn cause_of_field(field: Option<&str>) -> QuarantineCause {
    match field {
        Some("not_empty") => QuarantineCause::NotEmpty,
        Some("daemon_view_differs") => QuarantineCause::DaemonViewDiffers,
        Some(name) => {
            SlotProblem::from_name(name).map_or(QuarantineCause::MarkerMismatch, cause_of_problem)
        }
        None => QuarantineCause::MarkerMismatch,
    }
}

/// Quarantines `row` as the caller read it (the store refuses if its
/// state or owner changed since).
///
/// # Errors
///
/// [`SlotError`] when the guard fails or the store does.
pub(crate) fn quarantine(
    store: &mut Store,
    row: &WorkspaceSlot,
    quarantine: Quarantine,
    owner_record: OwnerRecord,
    actor: Actor,
    now: stratum_node_core::UnixTime,
) -> Result<WorkspaceSlot, SlotError> {
    store.quarantine_slot(
        &QuarantineSlot {
            slot: row.slot(),
            from: row.state(),
            owner: row.owner().zip(row.generation()),
            quarantine,
            owner_record,
        },
        actor,
        now,
    )
}

// ------------------------------------------------- finishing a reservation

/// What finishing an owner's reservation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Finished {
    /// The owner's slot is `assigned`.
    Assigned(WorkspaceSlot),
    /// The slot is still `reserved`: the runner did not answer, or is busy
    /// with the slot. A later call, or the reconcile, finishes it. The
    /// reason is `Some` when the runner said why it cannot, and the cause is
    /// the operator's (a per-slot host directory is missing): trying again
    /// will not help.
    Pending(Option<MissingSlotDir>),
    /// The owner holds no usable slot in this generation: none was
    /// reserved, every candidate failed its check, or the owner's slot
    /// waits for a wipe or is quarantined.
    NoSlot,
}

/// A per-slot host directory the runner found missing, which only the
/// operator can make (`stratum-host.sh add-slots`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MissingSlotDir {
    /// The credential directory (`workspace_auth_root`).
    Credential,
    /// The cache directory (`workspace_cache_root`).
    Cache,
    /// The member skill directory (`workspace_member_skills_root`).
    Skill,
}

impl MissingSlotDir {
    /// The directory a runner refusal's `field` names, if it names one.
    pub(crate) fn from_field(field: Option<&str>) -> Option<Self> {
        match field? {
            "workspace_auth_root" => Some(Self::Credential),
            "workspace_cache_root" => Some(Self::Cache),
            "workspace_member_skills_root" => Some(Self::Skill),
            _ => None,
        }
    }

    /// The directory a runner's refusal of a reserve says is missing, if it
    /// is that refusal: the operator's to fix, and the member is told so (the
    /// setting's kind, never a path); the reservation itself stays `reserved`.
    pub(crate) fn from_refusal(err: &ClientError) -> Option<Self> {
        (err.code() == Some(codes::MOUNT_SOURCE_MISSING))
            .then(|| Self::from_field(err.field()))
            .flatten()
    }

    /// What a member is told: no host path, the kind of directory, and who
    /// can fix it.
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::Credential => {
                "the node has not prepared this slot's credential directory; ask the operator"
            }
            Self::Cache => {
                "the node has not prepared this slot's cache directory; ask the operator"
            }
            Self::Skill => {
                "the node has not prepared this slot's skill directory; ask the operator"
            }
        }
    }
}

/// A slot's place among the slots whose reserve is in flight; it leaves
/// the set when dropped, however the reserve ends.
struct Reserving {
    app: App,
    slot: String,
}

impl Reserving {
    /// Claims `slot`'s reserve, or `None` when one is already in flight.
    fn claim(app: &App, slot: &str) -> Option<Self> {
        app.slot_state
            .reserving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(slot.to_owned())
            .then(|| Self {
                app: app.clone(),
                slot: slot.to_owned(),
            })
    }
}

impl Drop for Reserving {
    fn drop(&mut self) {
        self.app
            .slot_state
            .reserving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.slot);
    }
}

/// Sends one `reserve` and waits for its answer or for shutdown,
/// whichever comes first. `None` when shutdown began: the call is left to
/// finish on its own thread and its answer is dropped.
///
/// The caller holds no lock and is on a blocking thread of the runtime.
/// The call runs on a thread of its own, not a runtime thread, so a
/// runtime that is shutting down does not wait for it.
fn reserve_or_stop(
    app: &App,
    runner: &RunnerHandle,
    slot: &str,
    request: ReserveRequest,
) -> Option<Result<Reserved, ClientError>> {
    let (answered, answer) = tokio::sync::oneshot::channel();
    let client = reserve_client(runner);
    let name = slot.to_owned();
    let spawned = std::thread::Builder::new()
        .name("stratum-slot-reserve".to_owned())
        .spawn(move || {
            // The receiver is gone when shutdown ended the wait.
            let _ = answered.send(client.reserve(&name, &request));
        });
    if let Err(err) = spawned {
        return Some(Err(ClientError::Io(err)));
    }
    let mut shutdown = app.shutdown.subscribe();
    tokio::runtime::Handle::current().block_on(async {
        tokio::select! {
            answer = answer => Some(answer.unwrap_or(Err(ClientError::Protocol))),
            _ = shutdown.wait_for(|stopping| *stopping) => None,
        }
    })
}

/// The answer for a row that is already `assigned`: the slot, when the
/// runner's last reading shows it sound under this owner's marker;
/// otherwise [`Finished::Pending`], which a consent answers as it does an
/// unreachable runner. Before the runner has been read since this start
/// nothing shows that a restored store's row still matches the slot, and
/// a reading that shows another marker, a wipe begun or a problem is
/// about to quarantine it.
fn shown_assigned(app: &App, row: WorkspaceSlot, owner: DidNostr, generation: u64) -> Finished {
    let own = MarkerIdentity { owner, generation };
    let sound = app.slots().snapshot().is_some_and(|snapshot| {
        snapshot.slots.iter().any(|seen| {
            seen.slot == row.slot()
                && !seen.wiping
                && seen.problem.is_none()
                && seen.marker.map(identity) == Some(own)
        })
    });
    if sound {
        Finished::Assigned(row)
    } else {
        Finished::Pending(None)
    }
}

/// Finishes `owner`'s reservation in `generation`: asks the runner to
/// reserve the slot (the emptiness and filesystem checks, then the
/// marker) and records it `assigned`. A slot the runner refuses for what
/// it holds or is (`workspace_mismatch`, `slot_too_small`) is quarantined
/// with its owner cleared and the next free candidate is reserved and
/// tried, unless something else names the pair ([`named_elsewhere`]).
///
/// The caller holds **neither** the owner's lock nor the slot lock, and
/// not `Core`; it is on a blocking thread. Both locks are taken here for
/// the store steps and the `info` read (10 s) and released for the
/// runner's `reserve` (module documentation). Returns
/// [`Finished::Pending`] at once when shutdown has begun, and as soon as
/// it begins while a reserve is out.
pub(crate) fn finish_reservation(
    app: &App,
    runner: &RunnerHandle,
    owner: DidNostr,
    generation: u64,
) -> Finished {
    let min = app.workspace_bytes_per_tenant();
    for _ in 0..MAX_RESERVE_TRIES {
        if app.stopping() {
            return Finished::Pending(None);
        }
        // Step 1, under the locks: the row, and the claim on its reserve.
        let (row, reserving) = {
            let _owner = app.owners().blocking_lock(owner);
            let _slot = app.slot_lock().blocking_lock();
            let row = match app.core().store.workspace_slot_of(owner, generation) {
                Ok(Some(row)) => row,
                Ok(None) => return Finished::NoSlot,
                Err(err) => {
                    tracing::warn!(error = %err, "an owner's slot could not be read");
                    return Finished::Pending(None);
                }
            };
            match row.state() {
                SlotState::Assigned => return shown_assigned(app, row, owner, generation),
                SlotState::Reserved => {}
                _ => return Finished::NoSlot,
            }
            let Some(reserving) = Reserving::claim(app, row.slot()) else {
                return Finished::Pending(None);
            };
            (row, reserving)
        };
        // Step 2, no lock held: the runner's reserve, or shutdown.
        let request = ReserveRequest {
            owner,
            generation,
            min_usable_bytes: min,
        };
        let Some(answer) = reserve_or_stop(app, runner, row.slot(), request) else {
            return Finished::Pending(None);
        };
        // Step 3, under the locks again, the row read again.
        let _owner = app.owners().blocking_lock(owner);
        let _slot = app.slot_lock().blocking_lock();
        let _reserving = reserving;
        match apply_reserve_answer(app, runner, &row, min, answer) {
            Applied::Finished(finished) => return finished,
            Applied::TryNext => {}
        }
    }
    Finished::Pending(None)
}

/// What applying one reserve answer came to.
enum Applied {
    /// The reservation is settled for now: this is the answer.
    Finished(Finished),
    /// The slot was quarantined and another was reserved for the owner:
    /// finish that one.
    TryNext,
}

/// Step 3 of [`finish_reservation`]: applies the runner's `answer` to the
/// reserve of `row` (a `reserved` row, as read before the call). The
/// caller holds the owner's lock and the slot lock and still holds the
/// slot's place among the slots being reserved.
///
/// The row is read again first: if it is no longer what it was, nothing
/// is recorded. Then the runner's `info` (10 s): an accepted reserve is
/// recorded `assigned`; a slot refused for what it holds or is, is
/// quarantined with its owner cleared and, unless something else names
/// the owner ([`named_elsewhere`]), the next free candidate is reserved;
/// any other failure leaves the row `reserved` and is counted.
fn apply_reserve_answer(
    app: &App,
    runner: &RunnerHandle,
    row: &WorkspaceSlot,
    min: u64,
    answer: Result<Reserved, ClientError>,
) -> Applied {
    let pending = Applied::Finished(Finished::Pending(None));
    let Some((owner, generation)) = row.owner().zip(row.generation()) else {
        return pending;
    };
    match app.core().store.workspace_slot(row.slot()) {
        Ok(Some(now)) if now == *row => {}
        Ok(_) => {
            tracing::warn!(
                slot = row.slot(),
                "a slot changed while the runner reserved it; nothing is recorded"
            );
            return pending;
        }
        Err(err) => {
            tracing::warn!(slot = row.slot(), error = %err, "a reserved slot could not be read again");
            return pending;
        }
    }
    let info = refresh(app, runner.blocking());
    let refused = match answer {
        Ok(reserved) => {
            app.slot_state.reserve_decided(row.slot());
            let now = app.clock.now();
            let assigned = app.core().store.assign_slot(
                row.slot(),
                owner,
                generation,
                reserved.total_bytes,
                reserved.usable_bytes,
                now,
            );
            return match assigned {
                Ok(row) => {
                    tracing::info!(slot = row.slot(), owner = %owner, generation, "workspace slot assigned");
                    app.work().wake(&WakeCause::Jobs);
                    Applied::Finished(Finished::Assigned(row))
                }
                Err(err) => {
                    tracing::warn!(slot = row.slot(), error = %err, "a reserved slot could not be recorded assigned");
                    pending
                }
            };
        }
        Err(err) => err,
    };
    let cause = match refused.code() {
        Some(code) if code == mismatch_code() => cause_of_field(refused.field()),
        Some(codes::SLOT_TOO_SMALL) => QuarantineCause::SizeChanged,
        _ => {
            let failures = app.slot_state.reserve_unfinished(row.slot());
            if failures >= UNFINISHED_IS_AN_ERROR {
                tracing::error!(
                    slot = row.slot(),
                    owner = %owner,
                    generation,
                    failures,
                    error = %refused,
                    "a reservation keeps failing; the slot stays reserved and its owner's jobs wait"
                );
            } else {
                tracing::warn!(slot = row.slot(), failures, error = %refused, "a reservation is not finished yet");
            }
            return Applied::Finished(Finished::Pending(MissingSlotDir::from_refusal(&refused)));
        }
    };
    app.slot_state.reserve_decided(row.slot());
    // The runner refused to make the slot this owner's, so the reason
    // names only what its marker shows, never the pair reserved.
    let marker = named_in_quarantine(
        info.as_ref()
            .and_then(|info| info.slots.iter().find(|s| s.slot == row.slot()))
            .and_then(|s| s.marker),
        None,
    );
    let now = app.clock.now();
    let candidates = app.slots().candidates(min);
    let names: Vec<&str> = candidates.iter().map(String::as_str).collect();
    let mut core = app.core();
    if let Err(err) = quarantine(
        &mut core.store,
        row,
        Quarantine { cause, marker },
        OwnerRecord::Clear,
        Actor::System,
        now,
    ) {
        tracing::warn!(slot = row.slot(), error = %err, "a refused slot could not be quarantined");
        return pending;
    }
    tracing::warn!(slot = row.slot(), cause = %cause, "a reserved slot failed its check and is quarantined");
    if named_elsewhere(&core.store, app.slots(), owner, generation) {
        tracing::warn!(owner = %owner, generation, "another slot names this owner; no other slot is reserved until it is reinstated or wiped");
        return Applied::Finished(Finished::NoSlot);
    }
    match core.store.reserve_slot(owner, generation, &names, now) {
        Ok(Some(_)) => Applied::TryNext,
        Ok(None) => Applied::Finished(Finished::NoSlot),
        Err(err) => {
            tracing::debug!(error = %err, "no other slot was reserved");
            Applied::Finished(Finished::NoSlot)
        }
    }
}

// -------------------------------------------------------------- the matrix

/// What the reconcile does with one store row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    /// Nothing.
    Keep,
    /// Finish the reservation at the runner ([`finish_reservation`]).
    Finish,
    /// Record the reserved slot `assigned` with the marker's sizes: the
    /// marker was written and the store was not (a crash in between).
    Assign {
        /// The filesystem's size, as the runner reports it.
        total_bytes: u64,
        /// The usable size the marker records.
        usable_bytes: u64,
    },
    /// Quarantine the slot.
    Quarantine {
        /// Why.
        cause: QuarantineCause,
        /// The owner and generation the runner's marker names, if any.
        marker: Option<MarkerIdentity>,
        /// Whether the row keeps its owner.
        owner_record: OwnerRecord,
    },
}

/// The matrix of plan §3.6.2: what to do with a row in `state` held by
/// `holder`, given what the runner reports for its slot (`None` when the
/// runner does not list the slot).
///
/// A slot that reports a wipe begun, a marker it cannot read, another
/// node's marker, or a marker naming another owner or generation holds
/// "another marker"; the cause names the marker problem when there is
/// one. `wipe_pending` and `quarantined` rows are never touched here: a
/// wipe refuses a wrong marker itself.
///
/// A quarantine that clears the owner names the marker's owner and
/// generation, or, when the runner shows none it can read, the pair the
/// row held ([`named_in_quarantine`]).
pub(crate) fn plan(
    state: SlotState,
    holder: Option<(DidNostr, u64)>,
    seen: Option<&SlotInfo>,
) -> Act {
    let clear = |cause: QuarantineCause, seen: &SlotInfo| Act::Quarantine {
        cause,
        marker: named_in_quarantine(seen.marker, holder),
        owner_record: OwnerRecord::Clear,
    };
    let other_marker = |seen: &SlotInfo| match seen.problem {
        Some(problem @ (SlotProblem::MarkerUnreadable | SlotProblem::MarkerOtherNode)) => {
            Some(cause_of_problem(problem))
        }
        _ if seen.wiping => Some(QuarantineCause::MarkerMismatch),
        _ => match (seen.marker, holder) {
            (Some(marker), Some((owner, generation)))
                if marker.owner == owner && marker.generation == generation =>
            {
                None
            }
            (Some(_), _) => Some(QuarantineCause::MarkerMismatch),
            (None, _) => None,
        },
    };
    match (state, seen) {
        (SlotState::Free, Some(seen)) => match other_marker(seen) {
            Some(_) => clear(QuarantineCause::MarkerOnFreeSlot, seen),
            None => Act::Keep,
        },
        (SlotState::Reserved, Some(seen)) => match (other_marker(seen), seen.marker) {
            (Some(cause), _) => clear(cause, seen),
            (None, Some(_)) => seen
                .usable_bytes
                .map_or(Act::Keep, |usable_bytes| Act::Assign {
                    total_bytes: seen.total_bytes,
                    usable_bytes,
                }),
            (None, None) if seen.problem.is_none() => Act::Finish,
            (None, None) => Act::Keep,
        },
        (SlotState::Assigned, None) => Act::Quarantine {
            cause: QuarantineCause::SlotMissing,
            marker: None,
            owner_record: OwnerRecord::Keep,
        },
        (SlotState::Assigned, Some(seen)) => match (other_marker(seen), seen.marker) {
            (Some(cause), _) => clear(cause, seen),
            (None, None) => clear(QuarantineCause::MarkerMissing, seen),
            (None, Some(marker)) => seen.problem.map_or(Act::Keep, |problem| Act::Quarantine {
                cause: cause_of_problem(problem),
                marker: Some(identity(marker)),
                owner_record: OwnerRecord::Keep,
            }),
        },
        _ => Act::Keep,
    }
}

// ----------------------------------------------------------- the reconcile

/// The slot reconcile, called on every full pass of the container
/// reconcile once the runner has answered for this node (the first pass
/// after a start is one), with the `info` that check read.
///
/// Records the reading in [`App::slots`] at once, then runs the slot pass
/// on a blocking thread and returns without waiting for it. A call made
/// while a pass is running, or once shutdown has begun, records the
/// reading and does nothing more. [`settle`] waits for the pass.
pub(crate) fn reconcile(app: &App, runner: &RunnerHandle, info: &Info) {
    app.slots().update(info);
    if *app.shutdown.borrow() {
        return;
    }
    let mut running = app
        .slot_state
        .pass
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if running.as_ref().is_some_and(|pass| !pass.is_finished()) {
        return;
    }
    let runner = runner.clone();
    let info = info.clone();
    let app = app.clone();
    *running = Some(tokio::task::spawn_blocking(move || {
        pass(&app, &runner, &info);
    }));
}

/// Waits for the slot pass that is running, if one is. The reconcile
/// worker calls it before it returns at shutdown, so no slot pass writes
/// to the store after the server's background tasks are reported
/// stopped. A pass looks at the shutdown flag before every step and
/// stops waiting for a reserve the moment shutdown begins, so this waits
/// for at most one `info` read (10 s) and one store step.
pub(crate) async fn settle(app: &App) {
    let running = app
        .slot_state
        .pass
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(pass) = running {
        if pass.await.is_err() {
            tracing::error!("the slot pass did not complete");
        }
    }
}

/// One slot pass, on a blocking thread, holding no lock on entry.
///
/// Rows the first reading wants quarantined or assigned are acted on
/// before any reservation is finished, so a slot whose marker names an
/// owner is quarantined, and seen by [`named_elsewhere`], before that
/// owner could be reserved another.
fn pass(app: &App, runner: &RunnerHandle, info: &Info) {
    let rows = {
        let _slot = app.slot_lock().blocking_lock();
        let now = app.clock.now();
        let mut core = app.core();
        record_unseen(&mut core.store, info, now);
        match core.store.workspace_slots() {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(error = %err, "the slot reconcile could not read the slots");
                return;
            }
        }
    };
    let planned = |row: &WorkspaceSlot| {
        let seen = info.slots.iter().find(|s| s.slot == row.slot());
        plan(row.state(), row.owner().zip(row.generation()), seen)
    };
    for finishing in [false, true] {
        for row in &rows {
            if app.stopping() {
                return;
            }
            let act = planned(row);
            if act == Act::Keep || (act == Act::Finish) != finishing {
                continue;
            }
            act_on_row(app, runner, row);
        }
    }
    if app.stopping() {
        return;
    }
    reserve_on_demand(app, runner);
}

/// Records every slot the runner lists and the store has never seen:
/// `free`, or `quarantined` when it carries any marker.
fn record_unseen(store: &mut Store, info: &Info, now: stratum_node_core::UnixTime) {
    let known: HashSet<String> = match store.workspace_slots() {
        Ok(rows) => rows.iter().map(|row| row.slot().to_owned()).collect(),
        Err(err) => {
            tracing::warn!(error = %err, "the slot reconcile could not read the slots");
            return;
        }
    };
    for seen in &info.slots {
        if known.contains(&seen.slot) {
            continue;
        }
        if !is_slot_name(&seen.slot) {
            tracing::warn!("the runner lists a slot whose name is not a slot name; it is ignored");
            continue;
        }
        let any_marker = seen.marker.is_some()
            || seen.wiping
            || matches!(
                seen.problem,
                Some(SlotProblem::MarkerUnreadable | SlotProblem::MarkerOtherNode)
            );
        let recorded = store.record_slot_seen(
            &SlotSeen {
                slot: &seen.slot,
                marker: seen.marker.map(identity),
                any_marker,
                total_bytes: seen.total_bytes,
                usable_bytes: seen.usable_bytes,
            },
            now,
        );
        match recorded {
            Ok(Some(row)) => {
                tracing::info!(slot = row.slot(), state = %row.state(), "workspace slot recorded");
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(slot = %seen.slot, error = %err, "a slot could not be recorded");
            }
        }
    }
}

/// Acts on one row the pass's first reading wants changed: under the
/// row's owner lock and the slot lock, with the row and the runner both
/// read again (the runner with its 10 s client). A reservation to finish
/// is finished after both locks are released ([`finish_reservation`]
/// takes them itself, and not across the reserve).
fn act_on_row(app: &App, runner: &RunnerHandle, first: &WorkspaceSlot) {
    let owner = first.owner();
    let finish = {
        let _owner = owner.map(|owner| app.owners().blocking_lock(owner));
        let _slot = app.slot_lock().blocking_lock();
        if app.is_wiping(first.slot()) || app.is_reserving(first.slot()) || app.stopping() {
            return;
        }
        let Some(info) = refresh(app, runner.blocking()) else {
            return;
        };
        let row = match app.core().store.workspace_slot(first.slot()) {
            Ok(Some(row)) if row.owner() == owner => row,
            _ => return,
        };
        let holder = row.owner().zip(row.generation());
        let seen = info.slots.iter().find(|s| s.slot == row.slot());
        match plan(row.state(), holder, seen) {
            Act::Keep => None,
            Act::Finish => holder,
            Act::Assign {
                total_bytes,
                usable_bytes,
            } => {
                let Some((owner, generation)) = holder else {
                    return;
                };
                let now = app.clock.now();
                let assigned = app.core().store.assign_slot(
                    row.slot(),
                    owner,
                    generation,
                    total_bytes,
                    usable_bytes,
                    now,
                );
                match assigned {
                    Ok(_) => {
                        tracing::info!(slot = row.slot(), owner = %owner, generation, "a reservation the runner had finished is recorded assigned");
                        app.work().wake(&WakeCause::Jobs);
                    }
                    Err(err) => {
                        tracing::warn!(slot = row.slot(), error = %err, "a marked slot could not be recorded assigned");
                    }
                }
                None
            }
            Act::Quarantine {
                cause,
                marker,
                owner_record,
            } => {
                let now = app.clock.now();
                let done = quarantine(
                    &mut app.core().store,
                    &row,
                    Quarantine { cause, marker },
                    owner_record,
                    Actor::System,
                    now,
                );
                match done {
                    Ok(_) => {
                        tracing::warn!(slot = row.slot(), cause = %cause, "workspace slot quarantined");
                    }
                    Err(err) => {
                        tracing::warn!(slot = row.slot(), error = %err, "a slot could not be quarantined");
                    }
                }
                None
            }
        }
    };
    if let Some((owner, generation)) = finish {
        let _ = finish_reservation(app, runner, owner, generation);
    }
}

/// Reserves and finishes a slot for every owner and generation with an
/// `active` installation that asks for a workspace and no slot row,
/// unless a quarantined slot or a marker the runner shows names that
/// owner and generation ([`named_elsewhere`]). The store checks the
/// membership.
fn reserve_on_demand(app: &App, runner: &RunnerHandle) {
    if app
        .slots()
        .candidates(app.workspace_bytes_per_tenant())
        .is_empty()
    {
        return;
    }
    let wanting: Vec<(DidNostr, u64)> = {
        let core = app.core();
        let installations = match core.store.installations() {
            Ok(installations) => installations,
            Err(err) => {
                tracing::warn!(error = %err, "the slot reconcile could not read the installations");
                return;
            }
        };
        let mut pairs: Vec<(DidNostr, u64)> = installations
            .iter()
            .filter(|i| {
                i.state() == InstallationState::Active && i.workspace_mode() != WorkspaceMode::None
            })
            .map(|i| (i.owner(), i.generation()))
            .collect();
        pairs.sort_by_key(|(owner, generation)| (*owner.as_bytes(), *generation));
        pairs.dedup();
        pairs.retain(|(owner, generation)| {
            matches!(core.store.workspace_slot_of(*owner, *generation), Ok(None))
        });
        pairs
    };
    for (owner, generation) in wanting {
        if app.stopping() {
            return;
        }
        let reserved = {
            let _owner = app.owners().blocking_lock(owner);
            let _slot = app.slot_lock().blocking_lock();
            let candidates = app.slots().candidates(app.workspace_bytes_per_tenant());
            if candidates.is_empty() {
                continue;
            }
            let names: Vec<&str> = candidates.iter().map(String::as_str).collect();
            let now = app.clock.now();
            let mut core = app.core();
            if named_elsewhere(&core.store, app.slots(), owner, generation) {
                tracing::debug!(owner = %owner, generation, "a slot names this owner; none is reserved on demand");
                continue;
            }
            core.store.reserve_slot(owner, generation, &names, now)
        };
        match reserved {
            Ok(Some(row)) => {
                tracing::info!(slot = row.slot(), owner = %owner, generation, "workspace slot reserved for an installation without one");
                let _ = finish_reservation(app, runner, owner, generation);
            }
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(owner = %owner, error = %err, "no slot was reserved on demand");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::DidNostr;
    use stratum_work_wire::runner::{DaemonInfo, Info, SlotInfo, SlotMarker, SlotProblem};
    use stratum_work_wire::BootId;

    use stratum_store::{MarkerIdentity, OwnerRecord, QuarantineCause, SlotState};

    use super::{
        cause_of_field, named_elsewhere, named_in_quarantine, plan, Act, Evidence, SlotShared,
        SlotView,
    };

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

    fn marker(k: u8, generation: u64) -> SlotMarker {
        SlotMarker {
            owner: key(k),
            generation,
        }
    }

    fn with(marker: Option<SlotMarker>, problem: Option<SlotProblem>) -> SlotInfo {
        let mut seen = slot("slot0", Some(GIB));
        seen.marker = marker;
        seen.problem = problem;
        seen
    }

    /// `seen`, reporting a wipe begun.
    fn wiping(mut seen: SlotInfo) -> SlotInfo {
        seen.wiping = true;
        seen
    }

    fn cleared(cause: QuarantineCause, named: Option<SlotMarker>) -> Act {
        Act::Quarantine {
            cause,
            marker: named.map(|m| MarkerIdentity {
                owner: m.owner,
                generation: m.generation,
            }),
            owner_record: OwnerRecord::Clear,
        }
    }

    fn kept(cause: QuarantineCause, named: Option<SlotMarker>) -> Act {
        Act::Quarantine {
            cause,
            marker: named.map(|m| MarkerIdentity {
                owner: m.owner,
                generation: m.generation,
            }),
            owner_record: OwnerRecord::Keep,
        }
    }

    /// Every "other marker" a slot can show to a row held by key 2 in
    /// generation 3, with the cause a reserved or assigned row records.
    fn other_markers() -> Vec<(SlotInfo, QuarantineCause)> {
        vec![
            (
                with(Some(marker(3, 3)), None),
                QuarantineCause::MarkerMismatch,
            ),
            (
                with(Some(marker(2, 4)), None),
                QuarantineCause::MarkerMismatch,
            ),
            (
                wiping(with(Some(marker(2, 3)), None)),
                QuarantineCause::MarkerMismatch,
            ),
            (wiping(with(None, None)), QuarantineCause::MarkerMismatch),
            (
                with(None, Some(SlotProblem::MarkerUnreadable)),
                QuarantineCause::MarkerUnreadable,
            ),
            (
                with(None, Some(SlotProblem::MarkerOtherNode)),
                QuarantineCause::MarkerOtherNode,
            ),
        ]
    }

    #[test]
    fn e3b_28_a_free_row_is_quarantined_only_for_a_marker_and_keeps_every_other_reading() {
        assert_eq!(plan(SlotState::Free, None, None), Act::Keep, "not reported");
        for seen in [
            with(None, None),
            with(None, Some(SlotProblem::NotMounted)),
            with(None, Some(SlotProblem::NotExt4)),
            with(None, Some(SlotProblem::Unreadable)),
        ] {
            assert_eq!(
                plan(SlotState::Free, None, Some(&seen)),
                Act::Keep,
                "a free slot without a marker is never quarantined: {seen:?}"
            );
        }
        let named = with(Some(marker(2, 3)), None);
        assert_eq!(
            plan(SlotState::Free, None, Some(&named)),
            cleared(QuarantineCause::MarkerOnFreeSlot, named.marker),
            "restore case 1: the store says free, the marker names an owner"
        );
        for (seen, _) in other_markers() {
            assert_eq!(
                plan(SlotState::Free, None, Some(&seen)),
                cleared(QuarantineCause::MarkerOnFreeSlot, seen.marker),
                "{seen:?}"
            );
        }
    }

    #[test]
    fn e3b_28_a_reserved_row_is_finished_assigned_kept_or_quarantined_by_what_the_runner_shows() {
        let holder = Some((key(2), 3));
        assert_eq!(
            plan(SlotState::Reserved, holder, None),
            Act::Keep,
            "not reported: retried later"
        );
        assert_eq!(
            plan(SlotState::Reserved, holder, Some(&with(None, None))),
            Act::Finish,
            "no marker and no problem: the reservation is finished at the runner"
        );
        assert_eq!(
            plan(
                SlotState::Reserved,
                holder,
                Some(&with(None, Some(SlotProblem::NotMounted)))
            ),
            Act::Keep,
            "no marker and a problem: retried later"
        );
        let own = with(Some(marker(2, 3)), None);
        assert_eq!(
            plan(SlotState::Reserved, holder, Some(&own)),
            Act::Assign {
                total_bytes: own.total_bytes,
                usable_bytes: GIB
            },
            "the marker was written and the store was not: assigned with the marker's sizes"
        );
        for (seen, cause) in other_markers() {
            assert_eq!(
                plan(SlotState::Reserved, holder, Some(&seen)),
                cleared(cause, seen.marker.or(Some(marker(2, 3)))),
                "{seen:?}"
            );
        }
    }

    #[test]
    fn e3b_28_an_assigned_row_keeps_its_owner_only_when_its_own_marker_is_there() {
        let holder = Some((key(2), 3));
        assert_eq!(
            plan(SlotState::Assigned, holder, None),
            kept(QuarantineCause::SlotMissing, None),
            "not reported: quarantined, owner kept"
        );
        for problem in [None, Some(SlotProblem::NotMounted)] {
            assert_eq!(
                plan(SlotState::Assigned, holder, Some(&with(None, problem))),
                cleared(QuarantineCause::MarkerMissing, Some(marker(2, 3))),
                "no marker: the data is gone, whatever the filesystem shows; \
                 the reason still names whose slot it was"
            );
        }
        let own = Some(marker(2, 3));
        assert_eq!(
            plan(SlotState::Assigned, holder, Some(&with(own, None))),
            Act::Keep,
            "its own marker and no problem"
        );
        for (problem, cause) in [
            (SlotProblem::NotMounted, QuarantineCause::NotMounted),
            (SlotProblem::NotExt4, QuarantineCause::NotExt4),
            (SlotProblem::WrongOwner, QuarantineCause::WrongOwner),
            (SlotProblem::SizeChanged, QuarantineCause::SizeChanged),
            (SlotProblem::FilesystemChanged, QuarantineCause::SizeChanged),
            (SlotProblem::Unreadable, QuarantineCause::SlotMissing),
        ] {
            assert_eq!(
                plan(SlotState::Assigned, holder, Some(&with(own, Some(problem)))),
                kept(cause, own),
                "its own marker and {problem}: the owner is kept"
            );
        }
        for (seen, cause) in other_markers() {
            assert_eq!(
                plan(SlotState::Assigned, holder, Some(&seen)),
                cleared(cause, seen.marker.or(Some(marker(2, 3)))),
                "restore case 2 and its kin: {seen:?}"
            );
        }
    }

    #[test]
    fn e3b_28_rows_that_wait_for_a_wipe_or_are_quarantined_are_never_touched() {
        let mut readings: Vec<Option<SlotInfo>> = vec![
            None,
            Some(with(None, None)),
            Some(with(None, Some(SlotProblem::NotMounted))),
            Some(with(Some(marker(2, 3)), None)),
        ];
        readings.extend(other_markers().into_iter().map(|(seen, _)| Some(seen)));
        for state in [SlotState::WipePending, SlotState::Quarantined] {
            for holder in [None, Some((key(2), 3))] {
                for seen in &readings {
                    assert_eq!(
                        plan(state, holder, seen.as_ref()),
                        Act::Keep,
                        "{state} {seen:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn e3b_28_a_refusals_field_names_the_quarantine_cause() {
        for (field, cause) in [
            (Some("marker"), QuarantineCause::MarkerMismatch),
            (Some("not_empty"), QuarantineCause::NotEmpty),
            (
                Some("daemon_view_differs"),
                QuarantineCause::DaemonViewDiffers,
            ),
            (Some("not_mounted"), QuarantineCause::NotMounted),
            (Some("not_ext4"), QuarantineCause::NotExt4),
            (Some("wrong_owner"), QuarantineCause::WrongOwner),
            (Some("size_changed"), QuarantineCause::SizeChanged),
            (Some("filesystem_changed"), QuarantineCause::SizeChanged),
            (Some("marker_unreadable"), QuarantineCause::MarkerUnreadable),
            (Some("marker_other_node"), QuarantineCause::MarkerOtherNode),
            (Some("something_new"), QuarantineCause::MarkerMismatch),
            (None, QuarantineCause::MarkerMismatch),
        ] {
            assert_eq!(cause_of_field(field), cause, "{field:?}");
        }
    }

    /// Review finding F3: a quarantine that clears its row names whom the
    /// runner's marker names; when the runner shows no marker it can read
    /// (unreadable, another node's, gone, or a wipe begun with none), it
    /// names the owner and generation the row held, so purge's blind spot
    /// and the re-admission check still see the key. A free row held
    /// nobody and names nobody.
    #[test]
    fn e3b_29_f3_a_cleared_quarantine_names_the_former_holder_when_no_marker_can_be_read() {
        let holder = (key(2), 3);
        let held = Some(MarkerIdentity {
            owner: key(2),
            generation: 3,
        });
        for state in [SlotState::Reserved, SlotState::Assigned] {
            for seen in [
                with(None, Some(SlotProblem::MarkerUnreadable)),
                with(None, Some(SlotProblem::MarkerOtherNode)),
                wiping(with(None, None)),
            ] {
                let Act::Quarantine {
                    marker,
                    owner_record,
                    ..
                } = plan(state, Some(holder), Some(&seen))
                else {
                    panic!("{state} with {seen:?} is quarantined");
                };
                assert_eq!(owner_record, OwnerRecord::Clear, "{state} {seen:?}");
                assert_eq!(marker, held, "{state} {seen:?}: the former holder");
            }
        }
        // A marker the runner can read names its own owner, not the row's.
        let other = with(Some(marker(3, 9)), None);
        assert_eq!(
            plan(SlotState::Assigned, Some(holder), Some(&other)),
            cleared(QuarantineCause::MarkerMismatch, other.marker),
            "a readable marker is what the reason names"
        );
        assert_eq!(
            plan(
                SlotState::Free,
                None,
                Some(&with(None, Some(SlotProblem::MarkerUnreadable)))
            ),
            cleared(QuarantineCause::MarkerOnFreeSlot, None),
            "a free row held nobody"
        );
        assert_eq!(
            named_in_quarantine(None, None),
            None,
            "a refused reserve names nobody: the slot never became the owner's"
        );
        assert_eq!(
            named_in_quarantine(Some(marker(3, 9)), Some(holder)),
            Some(MarkerIdentity {
                owner: key(3),
                generation: 9
            }),
            "the marker comes first"
        );
    }

    /// Review finding F2: a pair is named elsewhere, and so is reserved
    /// no slot, while a quarantined slot's reason names exactly that owner
    /// and generation or the runner's last reading shows its marker on a
    /// slot that is not its own row. Another generation of the same owner,
    /// another owner, a free slot and an unread runner name nobody.
    #[test]
    fn e3b_28_f2_a_pair_is_named_elsewhere_by_a_quarantine_reason_or_a_marker_the_runner_shows() {
        use stratum_store::{SlotSeen, Store};

        let dir = tempfile::tempdir().expect("temporary directory");
        let mut store = Store::open(dir.path().join("stratum.db")).expect("open a store");
        let at = stratum_node_core::UnixTime::from_secs(1_764_720_000);
        let seen = |slot: &'static str, named: Option<(u8, u64)>| SlotSeen {
            slot,
            marker: named.map(|(k, generation)| MarkerIdentity {
                owner: key(k),
                generation,
            }),
            any_marker: named.is_some(),
            total_bytes: GIB + GIB / 10,
            usable_bytes: Some(GIB),
        };
        // slot0 is free; slot1 was first seen carrying key 2's marker of
        // generation 3, so it is quarantined naming that pair.
        store
            .record_slot_seen(&seen("slot0", None), at)
            .expect("slot0");
        store
            .record_slot_seen(&seen("slot1", Some((2, 3))), at)
            .expect("slot1");

        let unread = SlotView::default();
        assert!(
            named_elsewhere(&store, &unread, key(2), 3),
            "the quarantine's reason names the pair, whatever the runner shows"
        );
        for (owner, generation, why) in [
            (key(2), 4, "another generation of the same owner"),
            (key(3), 3, "another owner"),
        ] {
            assert!(
                !named_elsewhere(&store, &unread, owner, generation),
                "{why} is not named"
            );
        }

        // The runner shows key 3's marker of generation 1 on slot0, which
        // the store holds as free: restore case 1 before it is quarantined.
        let view = SlotView::default();
        let mut marked = slot("slot0", Some(GIB));
        marked.marker = Some(marker(3, 1));
        view.update(&info(1, vec![marked, slot("slot1", Some(GIB))]));
        assert!(
            named_elsewhere(&store, &view, key(3), 1),
            "a marker on a slot that is not the pair's own row names it"
        );
        assert!(
            !named_elsewhere(&store, &view, key(3), 2),
            "the marker names one generation only"
        );
        assert!(
            !named_elsewhere(&store, &view, key(1), 1),
            "nobody else is named"
        );
    }

    #[test]
    fn e3b_28_reservations_that_come_to_nothing_are_counted_per_slot_until_one_is_decided() {
        let shared = SlotShared::default();
        assert_eq!(shared.reserve_unfinished("slot0"), 1);
        assert_eq!(shared.reserve_unfinished("slot0"), 2);
        assert_eq!(shared.reserve_unfinished("slot1"), 1, "per slot");
        assert_eq!(
            shared.reserve_unfinished("slot0"),
            super::UNFINISHED_IS_AN_ERROR,
            "the third in a row is where the error log starts"
        );
        shared.reserve_decided("slot0");
        assert_eq!(shared.reserve_unfinished("slot0"), 1, "in a row only");
        assert_eq!(shared.reserve_unfinished("slot1"), 2, "others keep theirs");
    }
}
