//! The launch of one claimed lease: proxy holds → runner create under the
//! owner lock → limits verified → re-check → window opened → re-check →
//! `started`.
//!
//! The scheduler claims the lease (lease row and secret hash committed,
//! [`ProxyView::publish_listing`](crate::proxyview::ProxyView::publish_listing)
//! announced) and spawns [`run`] with the secret, which exists only in this
//! task and, moved, in the create request. Then:
//!
//! 1. **Wait until the proxy holds the lease**, without any lock. Give up if
//!    the lease stops being current or its deadline passes (the reconcile
//!    expires it).
//! 2. **Take the owner lock** and re-check `Store::lease_launchable` (lease
//!    `claimed`, job `running`, installation `active` in its generation,
//!    owner `active`, key enabled, application not disabled). A stale lease
//!    sends nothing: rule 1 of "What stopped means".
//! 3. **Create** with `not_after` = `CLOCK_MONOTONIC` now + 30 s. An
//!    unknown outcome (unreachable, 5xx, interrupted) is recorded in
//!    [`OwnerWork`](super::owners::OwnerWork) before the lock is released,
//!    and the launch gives up: the secret is gone with the request, and the
//!    reconcile judges the lease as a lost claim once the runner's list can
//!    show what happened.
//!    - 409 `create_expired`: the runner never began it; the lease expires
//!      without counting.
//!    - 409 `workspace_mismatch`: the runner will not mount the slot (its
//!      marker or filesystem disagrees). The lease expires
//!      `workspace_refused`: the attempt is not counted and the job fails
//!      `workspace_unavailable`. The slot is quarantined under the slot
//!      lock when the runner, read again, shows it; when that read fails
//!      or does not list the slot, the row is left `assigned` for the
//!      slot reconcile, which decides from a reading of its own. The
//!      runner refuses every mount of the slot meanwhile.
//!    - 409 `conflict`: the runner is reserving the slot and began
//!      nothing; the lease expires without counting, the job is tried
//!      again, and the slot is left as it is.
//!    - another 4xx (`image_absent`, `image_has_volumes`,
//!      `container_identity_conflict`, `bad_request`): no container of this
//!      lease runs and another attempt with the same inputs cannot succeed;
//!      the lease expires **counting** the attempt, so the job fails after
//!      three.
//!    - `limits_verified: false`: the runner has already killed it; the
//!      attempt fails, counted, with outcome `limits_not_applied`
//!      (`ExpiryCause::LimitsNotApplied`).
//! 4. **Re-check** under the lock; stale → wake the workers (the
//!    enforcement worker stops the container) and stop.
//! 5. **Open the signing window** with `until` = the lease deadline (claim
//!    time + timeout). A signer that does not answer is retried every 2 s,
//!    re-taking the lock and re-checking each time, until the deadline.
//! 6. **Re-check** again; stale → close the window, wake, stop.
//! 7. **Record `started`** (`Store::start_lease` re-checks lease and job in
//!    its own transaction; a stale completion does nothing) and announce it
//!    to the proxy view. The owner lock is released last.
//!
//! With the start gate (issue 129) a held container (`held: true`) is
//! released only after step 6, and `started` is recorded **before** the
//! release, so a controller that dies after the release has a started lease
//! and its window is reopened, not a claimed lease that the reconcile would
//! expire under a running payload. A release is sent once under the lock;
//! one whose outcome is unknown leaves the lease started with its window
//! open and nothing stopped, and the reconcile sends it again while the
//! runner lists the container as held (the runner answers a repeat without
//! writing again). Only a definite refusal ends the lease without a result,
//! closes the window and stops the container, which has run nothing; the
//! lease is ended first, so a stop that fails is retried by the reconcile
//! and the container is never released afterwards. A container
//! that was released and has already exited (`released: true`) is recorded
//! as started, not as a limits failure.

use std::fmt;
use std::time::Duration;

use stratum_node_core::{
    DidNostr, ErrorCode, ImageId, InstallationId, JobLimits, PodPath, UnixTime,
};
use stratum_store::{Actor, ExpiryCause, OwnerRecord, Quarantine, QuarantineCause, SlotState};
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret, MonoNanos};
use stratum_work_wire::runner::{
    codes, ContainerEntry, ContainerState, CreateRequest, Info, JobEnv, RunLimits, SlotInfo,
    SlotProblem, WorkspaceMount,
};

use super::owners::OwnerGuard;
use super::runner::{expire, expire_with_exit_code, outcome_unknown, state, with_store};
use super::slots;
use super::wake::WakeCause;
use crate::runner_client::{RunnerError, RunnerHandle};
use crate::server::App;

/// How often a launch looks again while it waits for the proxy, and
/// between signer attempts.
const RETRY: Duration = Duration::from_secs(2);

/// One claimed lease to launch. Its `Debug` never shows the secret.
pub(crate) struct Launch {
    /// The lease.
    pub(crate) lease: LeaseId,
    /// The lease secret: only here and, moved, in the create request.
    pub(crate) secret: LeaseSecret,
    /// The installation's owner.
    pub(crate) owner: DidNostr,
    /// The installation's generation.
    pub(crate) generation: u64,
    /// The installation.
    pub(crate) installation: InstallationId,
    /// The application key.
    pub(crate) app_pk: DidNostr,
    /// The application's image.
    pub(crate) image: ImageId,
    /// The effective limits.
    pub(crate) limits: JobLimits,
    /// The job's period.
    pub(crate) period: u64,
    /// The period's bounds, for a scheduled installation.
    pub(crate) bounds: Option<(UnixTime, UnixTime)>,
    /// The owner's assigned slot and the installation's mode, when the
    /// installation has a workspace.
    pub(crate) workspace: Option<WorkspaceMount>,
    /// The lease deadline: claim time + timeout.
    pub(crate) deadline: UnixTime,
    /// Whether the job has approved egress (Step 4f, slice 3): the launch
    /// then waits for the egress service to hold the lease, and the create
    /// asks the runner for the egress mount.
    pub(crate) egress: bool,
}

impl fmt::Debug for Launch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Launch")
            .field("lease", &self.lease)
            .field("installation", &self.installation)
            .field("period", &self.period)
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

/// How a launch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    /// `started` was recorded.
    Started,
    /// The lease stopped being launchable; nothing more was sent.
    Stale,
    /// The deadline passed, or the server is shutting down.
    GaveUp,
    /// The create's outcome is unknown; the reconcile judges the claim.
    Unknown,
    /// The runner refused or failed the attempt; the lease expired, or, for
    /// a held container whose release was refused, was left to end without
    /// a result.
    Refused,
}

/// Runs the launch of `launch` to its end. The lease is marked launching
/// by the scheduler before its claim; this clears the mark.
pub(crate) async fn run(app: App, launch: Launch) -> Ended {
    let lease = launch.lease;
    let ended = match app.runner().cloned() {
        Some(runner) => steps(&app, &runner, launch).await,
        None => Ended::GaveUp,
    };
    state(&app).end_launch(&lease);
    tracing::debug!(lease = %lease, ended = ?ended, "launch ended");
    ended
}

async fn steps(app: &App, runner: &RunnerHandle, launch: Launch) -> Ended {
    let lease = launch.lease;
    if !wait_held(app, &launch).await {
        return Ended::GaveUp;
    }
    if launch.egress {
        // The runner makes the lease's directory of the egress bridge, so
        // that the service, which cannot, has somewhere to bind its socket;
        // then the launch waits for the service to say it did.
        if let Err(err) = runner.prepare_egress(lease).await {
            tracing::warn!(lease = %lease, error = %err, "the runner could not prepare the lease's egress directory; the lease will expire");
            return Ended::GaveUp;
        }
        if !wait_egress_held(app, &launch).await {
            return Ended::GaveUp;
        }
    }
    let mut guard = app.owners().lock(launch.owner).await;
    if !launchable(app, lease).await {
        return Ended::Stale;
    }
    let deadline = launch.deadline;
    let app_pk = launch.app_pk;
    let owner = launch.owner;
    let generation = launch.generation;
    let slot = launch.workspace.as_ref().map(|mount| mount.slot.clone());
    let limit = not_after();
    let request = create_request(launch, limit);
    let attempt = Attempt {
        lease,
        owner,
        generation,
        slot,
        limit,
    };
    let created = match runner.create(request).await {
        Ok(created) => created,
        Err(err) => return create_failed(app, runner, &mut guard, attempt, &err).await,
    };
    if !created.limits_verified {
        tracing::warn!(lease = %lease, "limits not applied: the attempt fails");
        expire(app, lease, owner, ExpiryCause::LimitsNotApplied).await;
        return Ended::Refused;
    }
    if created.released && created.state != stratum_work_wire::runner::ContainerState::Running {
        return released_exit(guard, app, lease, created.name).await;
    }
    if created.state != stratum_work_wire::runner::ContainerState::Running {
        // A job that finishes within milliseconds is already exited here:
        // its attempt counts, and its exit code is kept with it.
        let exit_code = exited_code(runner, owner, lease).await;
        tracing::warn!(
            lease = %lease,
            state = ?created.state,
            ?exit_code,
            "container is no longer running after limit verification; counting attempt without opening window"
        );
        expire_with_exit_code(
            app,
            lease,
            owner,
            ExpiryCause::ClaimLost {
                container_started: true,
            },
            exit_code,
        )
        .await;
        app.work().wake(&WakeCause::Lease { lease, owner });
        return Ended::Refused;
    }
    if !launchable(app, lease).await {
        app.work().wake(&WakeCause::Lease { lease, owner });
        return Ended::Stale;
    }
    let Some(guard_after) = open_window(app, guard, owner, app_pk, lease, deadline).await else {
        app.work().wake(&WakeCause::Lease { lease, owner });
        return Ended::GaveUp;
    };
    guard = guard_after;
    if !launchable(app, lease).await {
        let _ = super::runner::close_window(app, app_pk, lease).await;
        app.work().wake(&WakeCause::Lease { lease, owner });
        return Ended::Stale;
    }
    if created.held {
        return held_start(app, runner, guard, (owner, app_pk), lease, created.name).await;
    }
    plain_start(app, guard, (owner, app_pk), lease, created.name).await
}

/// The end of a launch whose container the gate had released and whose
/// payload has already ended: the attempt ran. It is recorded as started
/// and the exit poll and the result path decide; no limits failure and no
/// lost claim is counted.
async fn released_exit(guard: OwnerGuard, app: &App, lease: LeaseId, name: String) -> Ended {
    let started = record_started(app, lease, name).await;
    drop(guard);
    match started {
        Some(true) => Ended::Started,
        Some(false) => Ended::Stale,
        None => Ended::GaveUp,
    }
}

/// The end of a launch whose container is running and was not held: record
/// `started` and announce it to the proxy view.
async fn plain_start(
    app: &App,
    guard: OwnerGuard,
    (owner, app_pk): (DidNostr, DidNostr),
    lease: LeaseId,
    name: String,
) -> Ended {
    let started = record_started(app, lease, name).await;
    drop(guard);
    match started {
        Some(true) => {
            app.proxy_view().nudge();
            Ended::Started
        }
        Some(false) => {
            let _ = super::runner::close_window(app, app_pk, lease).await;
            app.work().wake(&WakeCause::Lease { lease, owner });
            Ended::Stale
        }
        None => Ended::GaveUp,
    }
}

/// Records `started` for `lease`: `Some(true)` when the store did,
/// `Some(false)` when the lease was stale (it did nothing) and `None` when
/// the store could not be reached.
async fn record_started(app: &App, lease: LeaseId, name: String) -> Option<bool> {
    let lease_hex = lease.to_hex();
    match with_store(app, move |store, now| {
        store.start_lease(&lease_hex, &name, now)
    })
    .await
    {
        Some(Ok(_)) => Some(true),
        Some(Err(err)) => {
            tracing::info!(lease = %lease, error = %err, "a stale start did nothing");
            Some(false)
        }
        None => None,
    }
}

/// What became of a release.
enum Release {
    /// The runner answered: the payload runs.
    Done,
    /// The runner refused it, so nothing ran.
    Refused(RunnerError),
    /// No answer, or a 5xx: the payload may have run.
    Unknown,
}

/// Sends the release once, under the owner's lock. An unknown outcome is
/// not resent here: that would hold the lock for a client timeout per send
/// while the runner is unhealthy. The reconcile sends it again for a
/// started lease whose container the runner lists as held, which is safe
/// because the runner answers a container already released without writing.
async fn release_held(runner: &RunnerHandle, lease: LeaseId) -> Release {
    match runner.release(lease).await {
        Ok(_) => Release::Done,
        Err(err) if !outcome_unknown(&err) => Release::Refused(err),
        Err(err) => {
            tracing::warn!(lease = %lease, error = %err, "the outcome of releasing the held container is unknown; the reconcile sends it again");
            Release::Unknown
        }
    }
}

/// The end of a launch whose container is held (issue 129): record
/// `started`, then release.
async fn held_start(
    app: &App,
    runner: &RunnerHandle,
    guard: OwnerGuard,
    (owner, app_pk): (DidNostr, DidNostr),
    lease: LeaseId,
    name: String,
) -> Ended {
    let recorded = record_started(app, lease, name).await;
    if recorded != Some(true) {
        // Nothing ran: the container is held. Stop it and close the window.
        let _ = super::runner::close_window(app, app_pk, lease).await;
        if let Err(err) = runner.stop(lease).await {
            tracing::warn!(lease = %lease, error = %err, "stopping the held container failed");
        }
        drop(guard);
        app.work().wake(&WakeCause::Lease { lease, owner });
        return if recorded.is_none() {
            Ended::GaveUp
        } else {
            Ended::Stale
        };
    }
    match release_held(runner, lease).await {
        Release::Done => {}
        Release::Refused(err) => {
            // A definite refusal: nothing ran. End the lease first, so a
            // failed stop cannot leave a started lease whose held container
            // the reconcile would release once the refusal's cause cleared.
            // The reconcile then stops the container on later passes and
            // enforcement retries the window close.
            tracing::warn!(lease = %lease, error = %err, "the held container was not released; it is stopped");
            let _ = super::reconcile::end_started(app, lease, owner, None).await;
            let _ = super::runner::close_window(app, app_pk, lease).await;
            if let Err(err) = runner.stop(lease).await {
                tracing::warn!(lease = %lease, error = %err, "stopping the held container failed");
            }
            drop(guard);
            app.work().wake(&WakeCause::Lease { lease, owner });
            return Ended::Refused;
        }
        Release::Unknown => {
            // The payload may be running: leave it, with its window open so
            // that a result can still be signed. If it was never released
            // it stays held to the deadline and the lease ends without one.
            tracing::warn!(lease = %lease, "the release stayed unknown; the lease stays started with its window open");
        }
    }
    drop(guard);
    app.proxy_view().nudge();
    Ended::Started
}

/// The exit code the runner reads for `lease`'s container, from the
/// owner's list: `None` when the list fails, or does not show the
/// container exited with a code. Only ever recorded, never acted on, so a
/// failed read costs the code and nothing else.
async fn exited_code(runner: &RunnerHandle, owner: DidNostr, lease: LeaseId) -> Option<i64> {
    match runner.containers(Some(owner)).await {
        Ok(list) => exit_code_of(&list.containers, lease),
        Err(err) => {
            tracing::debug!(lease = %lease, error = %err, "reading an exited container's code failed");
            None
        }
    }
}

/// The exit code of `lease`'s container in `containers`, when it is shown
/// exited.
fn exit_code_of(containers: &[ContainerEntry], lease: LeaseId) -> Option<i64> {
    containers
        .iter()
        .find(|entry| entry.lease == lease && entry.state == ContainerState::Exited)
        .and_then(|entry| entry.exit_code)
}

/// What a create was sent for, kept for judging its failure.
#[derive(Debug)]
struct Attempt {
    lease: LeaseId,
    owner: DidNostr,
    generation: u64,
    /// The slot the create asked to mount, if any.
    slot: Option<String>,
    /// The create's `not_after`.
    limit: MonoNanos,
}

/// Judges a failed create (step 3 of the module documentation), under
/// the owner's lock: an unknown outcome is recorded for the reconcile; a
/// refused workspace fails the job uncounted and quarantines the slot if
/// the runner can be read again;
/// any other refusal expires the lease, counted unless the runner never
/// began the create.
async fn create_failed(
    app: &App,
    runner: &RunnerHandle,
    guard: &mut OwnerGuard,
    attempt: Attempt,
    err: &RunnerError,
) -> Ended {
    let Attempt {
        lease,
        owner,
        generation,
        slot,
        limit,
    } = attempt;
    if outcome_unknown(err) {
        guard.record_unknown_create(lease, limit);
        tracing::warn!(lease = %lease, error = %err, "a create's outcome is unknown");
        return Ended::Unknown;
    }
    if err.code() == Some(slots::mismatch_code()) {
        tracing::warn!(lease = %lease, error = %err, "the runner refused to mount the workspace slot");
        if let Some(slot) = slot {
            let refused = RefusedSlot {
                slot,
                owner,
                generation,
                field: err_field(err),
            };
            quarantine_refused(app, runner, refused).await;
        }
        expire(app, lease, owner, ExpiryCause::WorkspaceRefused).await;
        return Ended::Refused;
    }
    let counted = refusal_counts(err);
    tracing::warn!(lease = %lease, error = %err, counted, "the runner refused a create");
    expire(
        app,
        lease,
        owner,
        ExpiryCause::ClaimLost {
            container_started: counted,
        },
    )
    .await;
    Ended::Refused
}

/// The create request for `launch`, the secret moved into it.
fn create_request(launch: Launch, limit: MonoNanos) -> CreateRequest {
    CreateRequest {
        lease: launch.lease,
        owner: launch.owner,
        generation: launch.generation,
        installation: launch.installation,
        image_id: launch.image,
        limits: RunLimits::from(launch.limits),
        env: JobEnv {
            lease_secret: launch.secret,
            lease_deadline: launch.deadline,
            pod: PodPath::pod_root(&launch.owner),
            installation: launch.installation,
            period: launch.period,
            period_start: launch.bounds.map(|(start, _)| start),
            period_end: launch.bounds.map(|(_, end)| end),
        },
        workspace: launch.workspace,
        egress: launch.egress,
        not_after: limit,
    }
}

/// Whether a known refusal counts the attempt: every 4xx except
/// `create_expired` (the runner never began it), `conflict` (the runner
/// is reserving the slot the create asked for and began nothing; the job
/// is tried again and the slot is never quarantined for it) and
/// `workspace_mismatch` (the slot's fault, not the job's; handled before
/// this is asked).
fn refusal_counts(err: &RunnerError) -> bool {
    !matches!(
        err.code(),
        Some(code) if code == ErrorCode::CREATE_EXPIRED.as_str()
            || code == codes::CONFLICT
            || code == slots::mismatch_code()
    )
}

/// The `field` of the runner's refusal, if it gave one.
fn err_field(err: &RunnerError) -> Option<String> {
    match err {
        RunnerError::Client(client) => client.field().map(str::to_owned),
        _ => None,
    }
}

/// A slot whose mount the runner refused for a create.
#[derive(Debug)]
struct RefusedSlot {
    slot: String,
    owner: DidNostr,
    generation: u64,
    /// The refusal's `field`: `marker`, or a slot problem's name.
    field: Option<String>,
}

/// Whether a refused slot keeps its owner in quarantine, and why it is
/// quarantined, given what the runner shows of it now (`seen`). The owner
/// is kept only when the refusal names a filesystem problem **and** the
/// runner shows a marker naming this owner and generation with no wipe
/// begun: then the data is shown to be the owner's and only the
/// filesystem beneath it is at fault. Every other case clears the owner;
/// the reason then names whom the marker names, or, when the runner shows
/// no marker it can read, the owner and generation the slot was mounted
/// for, so the slot still names whose data it may hold.
fn refused_quarantine(refused: &RefusedSlot, seen: &SlotInfo) -> (Quarantine, OwnerRecord) {
    let own = (refused.owner, refused.generation);
    let marker = slots::named_in_quarantine(seen.marker, Some(own));
    let matches = !seen.wiping && seen.marker.is_some_and(|m| (m.owner, m.generation) == own);
    let problem = refused.field.as_deref().and_then(SlotProblem::from_name);
    match problem {
        Some(problem) if problem.is_filesystem() && matches => (
            Quarantine {
                cause: slots::cause_of_problem(problem),
                marker,
            },
            OwnerRecord::Keep,
        ),
        Some(problem) if !problem.is_filesystem() => (
            Quarantine {
                cause: slots::cause_of_problem(problem),
                marker,
            },
            OwnerRecord::Clear,
        ),
        _ => (
            Quarantine {
                cause: QuarantineCause::MarkerMismatch,
                marker,
            },
            OwnerRecord::Clear,
        ),
    }
}

/// What the runner shows of `slot` in the `info` read after a refused
/// create, or `None` when there is nothing to decide from: the runner did
/// not answer, answered for another node than `node`, or does not list
/// the slot.
fn slot_reading<'a>(
    node: DidNostr,
    read: Result<&'a Info, &RunnerError>,
    slot: &str,
) -> Option<&'a SlotInfo> {
    let info = read.ok().filter(|info| info.node == node)?;
    info.slots.iter().find(|seen| seen.slot == slot)
}

/// Quarantines the slot a create was refused for, under the slot lock
/// (the caller holds the owner's lock: owner lock, then slot lock). The
/// runner is asked again first, with no `Core` held, to decide whether
/// the owner is kept. Only the owner's own `assigned` row for that slot
/// is touched.
///
/// **Nothing is quarantined without that second reading.** A refusal
/// alone does not show whose data the slot holds, and a quarantine made
/// blind would have to clear the owner: one failed `info` call would
/// turn a late mount into a slot that can only be wiped. The row stays
/// `assigned`, the runner goes on refusing every mount of it, and the
/// next slot reconcile applies its matrix to a reading of its own (an
/// assigned slot under its own marker with a filesystem problem is
/// quarantined with its owner kept).
async fn quarantine_refused(app: &App, runner: &RunnerHandle, refused: RefusedSlot) {
    let _slot = app.slot_lock().lock().await;
    let read = runner.info().await;
    match &read {
        Ok(info) if info.node == app.node_did => app.slots().update(info),
        Ok(_) => {}
        Err(err) => {
            tracing::warn!(slot = refused.slot, error = %err, "the runner could not be read again after it refused a mount");
        }
    }
    let Some(seen) = slot_reading(app.node_did, read.as_ref(), &refused.slot) else {
        tracing::warn!(
            slot = refused.slot,
            "a slot the runner refused to mount is left assigned: the slot reconcile decides once the runner shows it"
        );
        return;
    };
    let (quarantine, owner_record) = refused_quarantine(&refused, seen);
    let cause = quarantine.cause;
    let slot = refused.slot.clone();
    let done = with_store(app, move |store, now| {
        let row = store.workspace_slot(&refused.slot).ok().flatten()?;
        let own = row.state() == SlotState::Assigned
            && row.owner() == Some(refused.owner)
            && row.generation() == Some(refused.generation);
        own.then(|| slots::quarantine(store, &row, quarantine, owner_record, Actor::System, now))
    })
    .await
    .flatten();
    match done {
        Some(Ok(_)) => {
            tracing::warn!(slot, cause = %cause, "a slot the runner refused to mount is quarantined");
        }
        Some(Err(err)) => {
            tracing::warn!(slot, error = %err, "a refused slot could not be quarantined");
        }
        None => {}
    }
}

/// Waits, holding no lock, until the proxy holds the lease. `false` when
/// the lease stopped being current, its deadline passed, or the server is
/// shutting down.
async fn wait_held(app: &App, launch: &Launch) -> bool {
    let view = app.proxy_view();
    let mut acks = view.acks();
    let mut shutdown = app.shutdown.subscribe();
    loop {
        if view.holds(&launch.lease) {
            return true;
        }
        if app.clock.now() >= launch.deadline || !current(app, launch.lease).await {
            return false;
        }
        tokio::select! {
            _ = acks.changed() => {}
            () = tokio::time::sleep(RETRY) => {}
            _ = shutdown.wait_for(|stopping| *stopping) => return false,
        }
    }
}

/// Waits, holding no lock, until the egress service holds the lease: it
/// made the lease's socket and said so in a poll no older than 10 s. `false`
/// when the lease stopped being current, its deadline passed, or the server
/// is shutting down. A job whose lease the egress service never takes is
/// never given a container: its lease expires.
async fn wait_egress_held(app: &App, launch: &Launch) -> bool {
    let tracker = app.egress();
    let mut acks = tracker.acks();
    let mut shutdown = app.shutdown.subscribe();
    loop {
        if tracker.holds(&launch.lease, app.clock.monotonic()) {
            return true;
        }
        if app.clock.now() >= launch.deadline || !current(app, launch.lease).await {
            return false;
        }
        tokio::select! {
            _ = acks.changed() => {}
            () = tokio::time::sleep(RETRY) => {}
            _ = shutdown.wait_for(|stopping| *stopping) => return false,
        }
    }
}

/// Whether `lease` is still current (`claimed` or `started`).
async fn current(app: &App, lease: LeaseId) -> bool {
    let hex = lease.to_hex();
    with_store(app, move |store, _| store.lease(&hex))
        .await
        .and_then(Result::ok)
        .flatten()
        .is_some_and(|l| l.state().is_current())
}

/// `Store::lease_launchable`, read now (under the caller's owner lock).
async fn launchable(app: &App, lease: LeaseId) -> bool {
    let hex = lease.to_hex();
    with_store(app, move |store, _| store.lease_launchable(&hex))
        .await
        .and_then(Result::ok)
        .unwrap_or(false)
}

/// Opens the window, retrying while the signer does not answer. Each retry
/// releases the owner lock while it waits, then re-takes it and re-checks
/// the lease. Returns the guard once the window is open, `None` when the
/// lease went stale, the deadline passed or the server is shutting down.
async fn open_window(
    app: &App,
    mut guard: OwnerGuard,
    owner: DidNostr,
    pk: DidNostr,
    lease: LeaseId,
    deadline: UnixTime,
) -> Option<OwnerGuard> {
    let mut shutdown = app.shutdown.subscribe();
    loop {
        let bridge = app.clone();
        let signer_lease = crate::convert::signer_lease(&lease);
        let until = deadline.as_secs();
        let opened = tokio::task::spawn_blocking(move || {
            bridge.signer.open_window(&pk, signer_lease, until)
        })
        .await;
        match opened {
            Ok(Ok(_)) => return Some(guard),
            Ok(Err(err)) => {
                tracing::warn!(lease = %lease, error = %err, "opening the signing window failed");
            }
            Err(_) => return None,
        }
        drop(guard);
        tokio::select! {
            () = tokio::time::sleep(RETRY) => {}
            _ = shutdown.wait_for(|stopping| *stopping) => return None,
        }
        if app.clock.now() >= deadline {
            return None;
        }
        guard = app.owners().lock(owner).await;
        if !launchable(app, lease).await {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{DidNostr, NostrSecretKey};
    use stratum_store::{OwnerRecord, QuarantineCause};
    use stratum_work_wire::runner::{
        ClientError, DaemonInfo, Info, SlotInfo, SlotMarker, SlotProblem,
    };
    use stratum_work_wire::BootId;

    use super::{exit_code_of, refusal_counts, refused_quarantine, slot_reading, RefusedSlot};
    use crate::runner_client::RunnerError;
    use stratum_node_core::InstallationId;
    use stratum_work_wire::lease::LeaseId;
    use stratum_work_wire::runner::{ContainerEntry, ContainerState};

    fn container(lease: u8, state: ContainerState, exit_code: Option<i64>) -> ContainerEntry {
        ContainerEntry {
            lease: LeaseId::from_bytes([lease; 16]),
            owner: owner(0x22),
            generation: 1,
            installation: InstallationId::from_bytes([2; 16]),
            state,
            started_at: Some(stratum_node_core::UnixTime::from_secs(5)),
            exit_code,
            slot: None,
            held: false,
        }
    }

    #[test]
    fn e3b_19_a_container_exited_before_started_gives_its_code_to_the_expiry() {
        let lease = LeaseId::from_bytes([1; 16]);
        let listed = [
            container(9, ContainerState::Exited, Some(3)),
            container(1, ContainerState::Exited, Some(0)),
        ];
        assert_eq!(exit_code_of(&listed, lease), Some(0), "its own code");
        let running = [container(1, ContainerState::Running, None)];
        assert_eq!(exit_code_of(&running, lease), None, "not exited");
        let other = [container(9, ContainerState::Exited, Some(3))];
        assert_eq!(exit_code_of(&other, lease), None, "not listed");
    }

    fn owner(byte: u8) -> DidNostr {
        NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
            .expect("fixed test key")
            .public()
    }

    fn refused(field: Option<&str>) -> RefusedSlot {
        RefusedSlot {
            slot: "slot0".to_owned(),
            owner: owner(2),
            generation: 3,
            field: field.map(str::to_owned),
        }
    }

    fn seen(marker: Option<(u8, u64)>, problem: Option<SlotProblem>) -> SlotInfo {
        SlotInfo {
            slot: "slot0".to_owned(),
            total_bytes: 1 << 30,
            usable_bytes: Some(1 << 29),
            marker: marker.map(|(k, generation)| SlotMarker {
                owner: owner(k),
                generation,
            }),
            wiping: false,
            problem,
        }
    }

    /// `seen`, reporting a wipe begun.
    fn wiping(mut seen: SlotInfo) -> SlotInfo {
        seen.wiping = true;
        seen
    }

    fn info(node: DidNostr, slots: Vec<SlotInfo>) -> Info {
        Info {
            boot: BootId::from_bytes([1; 16]),
            node,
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
    fn e3b_28_a_refused_slot_keeps_its_owner_only_for_a_filesystem_fault_under_its_own_marker() {
        let own = seen(Some((2, 3)), Some(SlotProblem::NotMounted));
        let (quarantine, record) = refused_quarantine(&refused(Some("not_mounted")), &own);
        assert_eq!(
            (quarantine.cause, record),
            (QuarantineCause::NotMounted, OwnerRecord::Keep),
            "the marker names the owner and the filesystem is at fault"
        );
        assert_eq!(
            quarantine.marker.map(|m| (m.owner, m.generation)),
            Some((owner(2), 3)),
            "the marker is kept in the reason"
        );

        // (field, reading, cause, whom the reason names)
        for (field, reading, cause, named) in [
            // Another owner's marker, another generation: the reason
            // names whom the marker names.
            (
                Some("not_mounted"),
                seen(Some((4, 3)), None),
                QuarantineCause::MarkerMismatch,
                (owner(4), 3),
            ),
            (
                Some("size_changed"),
                seen(Some((2, 4)), None),
                QuarantineCause::MarkerMismatch,
                (owner(2), 4),
            ),
            // No marker the runner can read (review finding F3): the
            // reason names the owner the slot was mounted for.
            (
                Some("not_ext4"),
                seen(None, None),
                QuarantineCause::MarkerMismatch,
                (owner(2), 3),
            ),
            (
                Some("marker_unreadable"),
                seen(None, Some(SlotProblem::MarkerUnreadable)),
                QuarantineCause::MarkerUnreadable,
                (owner(2), 3),
            ),
            (
                Some("marker_other_node"),
                seen(None, None),
                QuarantineCause::MarkerOtherNode,
                (owner(2), 3),
            ),
            // A wipe begun under the owner's own marker.
            (
                Some("wrong_owner"),
                wiping(seen(Some((2, 3)), None)),
                QuarantineCause::MarkerMismatch,
                (owner(2), 3),
            ),
            // The refusal is about the marker itself.
            (
                Some("marker"),
                seen(Some((2, 3)), None),
                QuarantineCause::MarkerMismatch,
                (owner(2), 3),
            ),
            (
                None,
                seen(Some((2, 3)), None),
                QuarantineCause::MarkerMismatch,
                (owner(2), 3),
            ),
        ] {
            let (quarantine, record) = refused_quarantine(&refused(field), &reading);
            assert_eq!(
                (quarantine.cause, record),
                (cause, OwnerRecord::Clear),
                "{field:?} with {reading:?}: the owner is cleared"
            );
            assert_eq!(
                quarantine.marker.map(|m| (m.owner, m.generation)),
                Some(named),
                "{field:?} with {reading:?}: whom the reason names"
            );
        }
    }

    /// Review finding F1: a create refused `not_mounted` followed by a
    /// failed re-read of the runner gives no reading to quarantine from,
    /// so nothing is quarantined: the owner and the marker's identity are
    /// never cleared on a refusal alone. The same holds when the runner
    /// answers for another node or no longer lists the slot.
    #[test]
    fn e3b_28_f1_a_failed_reread_after_a_refused_create_gives_nothing_to_quarantine_from() {
        let slot = seen(Some((2, 3)), Some(SlotProblem::NotMounted));
        let listed = info(owner(1), vec![slot.clone()]);
        assert_eq!(
            slot_reading(owner(1), Ok(&listed), "slot0"),
            Some(&slot),
            "a reading of the slot is what a quarantine is decided from"
        );
        let down = RunnerError::Client(ClientError::Io(std::io::Error::other("timed out")));
        assert_eq!(
            slot_reading(owner(1), Err(&down), "slot0"),
            None,
            "the runner timed out"
        );
        assert_eq!(
            slot_reading(owner(1), Err(&RunnerError::Interrupted), "slot0"),
            None,
            "the call was interrupted"
        );
        assert_eq!(
            slot_reading(owner(9), Ok(&listed), "slot0"),
            None,
            "the runner answers for another node"
        );
        assert_eq!(
            slot_reading(owner(1), Ok(&info(owner(1), Vec::new())), "slot0"),
            None,
            "the runner no longer lists the slot"
        );
    }

    #[test]
    fn e3b_28_a_refused_workspace_never_counts_the_attempt() {
        let refusal = |code: &str| {
            RunnerError::Client(ClientError::Refused {
                status: 409,
                code: code.to_owned(),
                message: String::new(),
                field: None,
            })
        };
        assert!(!refusal_counts(&refusal("workspace_mismatch")));
        assert!(!refusal_counts(&refusal("create_expired")));
        assert!(
            !refusal_counts(&refusal("conflict")),
            "a create during a reserve of its slot is tried again"
        );
        assert!(refusal_counts(&refusal("container_identity_conflict")));
        assert!(refusal_counts(&refusal("image_absent")));
        assert!(refusal_counts(&refusal("bad_request")));
    }
}
