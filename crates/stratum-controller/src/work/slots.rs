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
//! # The reconcile
//!
//! [`reconcile`] runs after every full pass of the container reconcile
//! that reached the runner. It records the reading, then does the slot
//! work on a blocking thread of its own, so the container reconcile, the
//! exit poll and lease expiry never wait on a runner `reserve` (up to
//! 90 s). One slot pass runs at a time. Per store row it applies the
//! matrix in [`plan`]; then it reserves a slot for every owner whose
//! active installation asks for a workspace and who holds none.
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
    codes, is_slot_name, Info, ReserveRequest, RunnerClient, SlotInfo, SlotMarker, SlotProblem,
    RESERVE_TIMEOUT,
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

/// A blocking client for a reserve, and for the `info` read after it: its
/// timeout is [`RESERVE_TIMEOUT`], above the runner's own bound on a
/// check container.
pub(crate) fn reserve_client(runner: &RunnerHandle) -> RunnerClient {
    RunnerClient::new(runner.socket()).with_timeout(RESERVE_TIMEOUT)
}

/// Reads the runner's `info` and records its slots. `None`, and the last
/// reading kept, when the runner does not answer or answers for another
/// node. Call it from a blocking thread, never while holding `Core`.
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
    /// with the slot. A later call, or the reconcile, finishes it.
    Pending,
    /// The owner holds no usable slot in this generation: none was
    /// reserved, every candidate failed its check, or the owner's slot
    /// waits for a wipe or is quarantined.
    NoSlot,
}

/// Finishes `owner`'s reservation in `generation`: asks the runner to
/// reserve the slot (the emptiness and filesystem checks, then the
/// marker) and records it `assigned`. A slot the runner refuses for what
/// it holds or is (`workspace_mismatch`, `slot_too_small`) is quarantined
/// with its owner cleared and the next free candidate is reserved and
/// tried.
///
/// The caller holds the owner's lock and the slot lock, and not `Core`;
/// it is on a blocking thread. The runner call is bounded by `client`'s
/// timeout.
pub(crate) fn finish_reservation(
    app: &App,
    client: &RunnerClient,
    owner: DidNostr,
    generation: u64,
) -> Finished {
    let min = app.workspace_bytes_per_tenant();
    for _ in 0..MAX_RESERVE_TRIES {
        let row = match app.core().store.workspace_slot_of(owner, generation) {
            Ok(Some(row)) => row,
            Ok(None) => return Finished::NoSlot,
            Err(err) => {
                tracing::warn!(error = %err, "an owner's slot could not be read");
                return Finished::Pending;
            }
        };
        match row.state() {
            SlotState::Assigned => return Finished::Assigned(row),
            SlotState::Reserved => {}
            _ => return Finished::NoSlot,
        }
        let request = ReserveRequest {
            owner,
            generation,
            min_usable_bytes: min,
        };
        let refused = match client.reserve(row.slot(), &request) {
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
                refresh(app, client);
                return match assigned {
                    Ok(row) => {
                        tracing::info!(slot = row.slot(), owner = %owner, generation, "workspace slot assigned");
                        app.work().wake(&WakeCause::Jobs);
                        Finished::Assigned(row)
                    }
                    Err(err) => {
                        tracing::warn!(slot = row.slot(), error = %err, "a reserved slot could not be recorded assigned");
                        Finished::Pending
                    }
                };
            }
            Err(err) => err,
        };
        let info = refresh(app, client);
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
                return Finished::Pending;
            }
        };
        app.slot_state.reserve_decided(row.slot());
        let marker = info
            .as_ref()
            .and_then(|info| info.slots.iter().find(|s| s.slot == row.slot()))
            .and_then(|s| s.marker)
            .map(identity);
        let now = app.clock.now();
        let candidates = app.slots().candidates(min);
        let names: Vec<&str> = candidates.iter().map(String::as_str).collect();
        let mut core = app.core();
        if let Err(err) = quarantine(
            &mut core.store,
            &row,
            Quarantine { cause, marker },
            OwnerRecord::Clear,
            Actor::System,
            now,
        ) {
            tracing::warn!(slot = row.slot(), error = %err, "a refused slot could not be quarantined");
            return Finished::Pending;
        }
        tracing::warn!(slot = row.slot(), cause = %cause, "a reserved slot failed its check and is quarantined");
        match core.store.reserve_slot(owner, generation, &names, now) {
            Ok(Some(_)) => {}
            Ok(None) => return Finished::NoSlot,
            Err(err) => {
                tracing::debug!(error = %err, "no other slot was reserved");
                return Finished::NoSlot;
            }
        }
    }
    Finished::Pending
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
pub(crate) fn plan(
    state: SlotState,
    holder: Option<(DidNostr, u64)>,
    seen: Option<&SlotInfo>,
) -> Act {
    let clear = |cause: QuarantineCause, seen: &SlotInfo| Act::Quarantine {
        cause,
        marker: seen.marker.map(identity),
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
    let client = reserve_client(runner);
    let info = info.clone();
    let app = app.clone();
    *running = Some(tokio::task::spawn_blocking(move || {
        pass(&app, &client, &info);
    }));
}

/// Waits for the slot pass that is running, if one is. The reconcile
/// worker calls it before it returns at shutdown, so no slot pass writes
/// to the store after the server's background tasks are reported
/// stopped. A pass looks at the shutdown flag between rows, so this
/// waits for at most the runner call in flight.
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
fn pass(app: &App, client: &RunnerClient, info: &Info) {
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
    for row in &rows {
        if *app.shutdown.borrow() {
            return;
        }
        let seen = info.slots.iter().find(|s| s.slot == row.slot());
        let holder = row.owner().zip(row.generation());
        if app.is_wiping(row.slot()) || plan(row.state(), holder, seen) == Act::Keep {
            continue;
        }
        act_on_row(app, client, row);
    }
    reserve_on_demand(app, client);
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
/// read again.
fn act_on_row(app: &App, client: &RunnerClient, first: &WorkspaceSlot) {
    let owner = first.owner();
    let _owner = owner.map(|owner| app.owners().blocking_lock(owner));
    let _slot = app.slot_lock().blocking_lock();
    if app.is_wiping(first.slot()) {
        return;
    }
    let Some(info) = refresh(app, client) else {
        return;
    };
    let row = match app.core().store.workspace_slot(first.slot()) {
        Ok(Some(row)) if row.owner() == owner => row,
        _ => return,
    };
    let holder = row.owner().zip(row.generation());
    let seen = info.slots.iter().find(|s| s.slot == row.slot());
    match plan(row.state(), holder, seen) {
        Act::Keep => {}
        Act::Finish => {
            if let Some((owner, generation)) = holder {
                let _ = finish_reservation(app, client, owner, generation);
            }
        }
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
        }
    }
}

/// Reserves and finishes a slot for every owner and generation with an
/// `active` installation that asks for a workspace and no slot row. The
/// store checks the membership.
fn reserve_on_demand(app: &App, client: &RunnerClient) {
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
        if *app.shutdown.borrow() {
            return;
        }
        let _owner = app.owners().blocking_lock(owner);
        let _slot = app.slot_lock().blocking_lock();
        let candidates = app.slots().candidates(app.workspace_bytes_per_tenant());
        if candidates.is_empty() {
            continue;
        }
        let names: Vec<&str> = candidates.iter().map(String::as_str).collect();
        let now = app.clock.now();
        let reserved = app
            .core()
            .store
            .reserve_slot(owner, generation, &names, now);
        match reserved {
            Ok(Some(row)) => {
                tracing::info!(slot = row.slot(), owner = %owner, generation, "workspace slot reserved for an installation without one");
                let _ = finish_reservation(app, client, owner, generation);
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

    use super::{cause_of_field, plan, Act, Evidence, SlotShared, SlotView};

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
                cleared(cause, seen.marker),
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
                cleared(QuarantineCause::MarkerMissing, None),
                "no marker: the data is gone, whatever the filesystem shows"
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
                cleared(cause, seen.marker),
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
