//! The scheduler: periods, calendar occurrences, eligible jobs and
//! launches.
//!
//! Each pass, on a wake (`App::work.scheduler`) or every second:
//!
//! 1. **Periods** (E3b.20, Step 4f). For every interval installation
//!    (`active`, `schedule_secs > 0`, owner `active`, application not
//!    disabled) the store considers the periods that ended since the
//!    highest one with a job, in one transaction
//!    (`Store::consider_interval`): the latest becomes a job and the
//!    earlier ones are counted in one `schedule.missed` record; nothing
//!    while a job of the installation is `pending` or `running`, so a run
//!    that outlasts its interval does not build a queue. Manual runs
//!    (`run`) are the API's; their jobs appear here as eligible jobs.
//! 2. **Calendar occurrences** (Step 4f). For every calendar installation
//!    the scheduler runs (`active`, unpaused, owner `active`, application
//!    not disabled, key enabled) the store considers the occurrences since
//!    the installation's cursor in one transaction
//!    (`Store::consider_calendar`): at most one job, for the latest, and
//!    one `schedule.missed` record for the rest. A pending or running
//!    job defers new occurrences. The scheduler still clears an expired
//!    hold so a later backwards clock step gets a fresh warning.
//!    This process supplies the clock. `stratum-node-core` only does the arithmetic.
//!    A cursor more than 300 s ahead resets to the later of now and
//!    the schedule floor, or stays held if that would not move it back.
//!    The first pass of each hold records and logs its end time. The
//!    record survives a restart, so the warning is not repeated.
//!    Both passes read first and open a write transaction only for
//!    an installation with a change to make.
//!    Then every calendar job under the `skip` policy that waited more
//!    than 300 s for its first lease is recorded `skipped`, outcome `late`
//!    (`Store::skip_late_jobs`).
//! 3. **Claims** (E3b.19, Step 4f). Eligible jobs in the store's order
//!    (the member with the fewest current leases first, then the oldest
//!    job; one job of an installation at a time; no member past
//!    `runner.max_concurrent_jobs_per_tenant`), up to the free room under
//!    `runner.max_concurrent_jobs`. The claim counts the node's, the
//!    installation's and the member's current leases again in its own
//!    transaction, so two owners cannot race past any of them. A
//!    claim waits, beyond the store's backoff, until each earlier lease
//!    of the job, and the latest lease of its installation, has its
//!    container shown stopped and its window closed (**settled**, under
//!    the owner lock, by a list that rule 3 lets prove absence): a lease
//!    that expired is no longer current, and without this the
//!    installation's next job could start while that container is still
//!    being stopped (`Store::leases_before_claim`). The pass goes on down
//!    the list past jobs that cannot be claimed yet, so they do not keep
//!    other members' jobs out of it. Nothing is claimed while the runner answers for another
//!    node, or does not answer. The secret is drawn here, its hash goes to
//!    the claim, and the secret itself moves into the launch task.
//! 4. **Launches** run as their own tasks (`work::launch`), ended at
//!    shutdown.
//!
//! Every wake cause other than `Jobs` may be a revocation committed
//! elsewhere (withdrawal, suspension, application disable, an ended lease),
//! so the pass announces a new lease view revision for it.

use std::time::Duration;

use stratum_node_core::{
    CalendarSchedule, DidNostr, ImageId, InstallationId, JobCeilings, JobLimits, ManifestRule,
    Schedule, UnixTime, ValidManifest,
};
use stratum_store::{
    CalendarPass, ClaimArgs, IntervalPass, JobError, LeaseState, SecretRecordState, SlotState,
    Store, WorkspaceMode as StoreWorkspaceMode,
};
use stratum_work_wire::lease::{LeaseId, LeaseSecret, MonoNanos, NOT_AFTER_MARGIN};
use stratum_work_wire::runner::WorkspaceMount;
use tokio::task::JoinSet;

use super::launch::{self, Launch};
use super::runner::{self as work_runner, check_node, with_store};
use super::wake::{Concurrency, WakeCause};
use crate::convert::ToWire;
use crate::server::App;

/// How often the scheduler looks without a wake.
const TICK: Duration = Duration::from_secs(1);

/// Most eligible jobs read from the store in one pass. The store lists a
/// member's jobs only up to the per-member limit, so this many rows cover
/// hundreds of members; the pass stops reading them once it holds twice
/// as many launchable jobs as there are free slots.
const ELIGIBLE_WINDOW: usize = 1_024;

/// Runs the worker until shutdown. Spawned once at server start, on every
/// node; returns at once when the node has no runner configured
/// ([`App::runner`] is `None`).
pub(crate) async fn run(app: App) {
    if app.runner().is_none() {
        return;
    }
    let mut shutdown = app.shutdown.subscribe();
    let mut launches = JoinSet::new();
    loop {
        let taken = app.work().scheduler.take();
        if taken.overflowed || taken.causes.iter().any(|c| !matches!(c, WakeCause::Jobs)) {
            app.proxy_view().nudge();
        }
        pass(&app, &mut launches).await;
        while launches.try_join_next().is_some() {}
        tokio::select! {
            () = app.work().scheduler.woken() => {}
            () = tokio::time::sleep(TICK) => {}
            _ = shutdown.wait_for(|stopping| *stopping) => break,
        }
    }
    launches.shutdown().await;
}

/// One pass: periods, calendar occurrences, then claims.
async fn pass(app: &App, launches: &mut JoinSet<launch::Ended>) {
    if let Some(Err(err)) = with_store(app, supervise).await {
        tracing::warn!(error = %err, "sidecar supervision failed");
    }
    if let Some(Err(err)) = with_store(app, periods).await {
        tracing::warn!(error = %err, "the scheduler could not create period jobs");
    }
    if let Some(Err(err)) = with_store(app, occurrences).await {
        tracing::warn!(error = %err, "the scheduler could not consider calendar occurrences");
    }
    claims(app, launches).await;
}

// One long-lived service per consenting installation, in bounded epochs.
// The store guard spans selection and creation. Recovery, per-member limits,
// revocation and the settlement barrier are shared with ordinary launches.
fn supervise(store: &mut Store, now: UnixTime) -> Result<(), JobError> {
    for (installation, generation, period) in store.sidecars_due(now)? {
        let new = stratum_store::NewJob {
            id: new_id()?,
            installation,
            period,
        };
        if let Err(error) = store.create_job(&new, generation, stratum_store::Actor::System, now) {
            tracing::warn!(%error, "could not prepare a sidecar epoch");
        }
    }
    Ok(())
}

/// Considers the occurrences of every calendar installation up to `now`,
/// then records the `skip` jobs that waited too long for a lease. One
/// installation's failure is logged and does not stop the others.
fn occurrences(store: &mut Store, now: UnixTime) -> Result<(), JobError> {
    let installations = store.calendar_installations().map_err(JobError::from)?;
    for installation in installations {
        match store.consider_calendar(installation.id(), &new_id()?, now) {
            Ok(CalendarPass::Moved { job, missed }) => {
                tracing::info!(
                    installation = installation.id(),
                    job = job.as_ref().map(|job| job.id()),
                    missed = missed.map(|missed| missed.count),
                    reason = missed.map(|missed| missed.reason.as_str()),
                    "calendar occurrences considered"
                );
            }
            Ok(CalendarPass::Held { until }) => {
                tracing::warn!(
                    installation = installation.id(),
                    until = until.as_secs(),
                    "a calendar schedule is held: its floor lies ahead of the clock (stepped forward during a schedule change); no job is made until the time in `until`, and any schedule change by the owner ends the hold"
                );
            }
            Ok(CalendarPass::Reset { from, to }) => {
                tracing::warn!(
                    installation = installation.id(),
                    from = from.as_secs(),
                    to = to.as_secs(),
                    "a calendar cursor lay ahead of the clock, which was stepped; set back to now, or to the schedule floor when that is later"
                );
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(
                    installation = installation.id(),
                    error = %err,
                    "a calendar installation could not be considered"
                );
            }
        }
    }
    for job in store.skip_late_jobs(now).map_err(JobError::from)? {
        tracing::warn!(
            job = job.id(),
            installation = job.installation_id(),
            "a calendar job was not claimed within 300 s under the skip policy; skipped as late"
        );
    }
    Ok(())
}

/// Considers the ended periods of every interval installation: the
/// latest gets its job unless a job of the installation is in progress.
/// One installation's failure is logged and does not stop the others.
fn periods(store: &mut Store, now: UnixTime) -> Result<(), JobError> {
    let installations = store.scheduled_installations().map_err(JobError::from)?;
    for installation in installations {
        match store.consider_interval(installation.id(), &new_id()?, now) {
            Ok(IntervalPass::Made {
                job,
                missed,
                clock_stepped,
            }) => {
                tracing::info!(
                    installation = installation.id(),
                    job = job.id(),
                    period = job.period(),
                    missed = missed.map(|missed| missed.count),
                    reason = missed.map(|missed| missed.reason.as_str()),
                    "interval periods considered"
                );
                if clock_stepped {
                    tracing::warn!(
                        installation = installation.id(),
                        "a job exists for a period that has not ended; the clock was stepped \
                         or the period was run by hand, and the schedule does not wait for it"
                    );
                }
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(
                    installation = installation.id(),
                    error = %err,
                    "an interval installation could not be considered"
                );
            }
        }
    }
    Ok(())
}

/// A fresh 32-hex identifier.
fn new_id() -> Result<String, JobError> {
    crate::fsutil::random_hex(16).map_err(|_| JobError::InvalidId)
}

/// One eligible job, with what its launch needs.
#[derive(Debug)]
struct Candidate {
    job: String,
    owner: DidNostr,
    generation: u64,
    installation: InstallationId,
    app_pk: DidNostr,
    image: ImageId,
    limits: JobLimits,
    period: u64,
    bounds: Option<(UnixTime, UnixTime)>,
    /// The owner's assigned slot, in this installation's mode, when the
    /// installation has a workspace.
    workspace: Option<WorkspaceMount>,
    /// Earlier leases of the job, and the latest lease of its
    /// installation, not yet settled in this process.
    unsettled: Vec<LeaseId>,
}

/// Why an eligible job cannot be launched.
#[derive(Debug)]
enum Refused {
    /// Its application's manifest asks for a limit above the current
    /// ceiling (named by the manifest field): the job is failed.
    AboveCeiling(String),
    /// Its installation has a workspace and its owner holds no slot that
    /// can be mounted in the job's generation (none, or one that waits for
    /// a wipe or is quarantined): the job is failed.
    Workspace,
    /// Its manifest requires a secret that is not set for its
    /// installation: the job is failed, with no lease and no container.
    SecretMissing(String),
    /// Anything else (a store or conversion failure): the job stays
    /// pending and the refusal is logged.
    Other(String),
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

/// Reads the eligible jobs and what their launches need, in the store's
/// claim order, with room for at most `limits.node` current leases and
/// `limits.per_member` for one member. It reads on down the store's list
/// until it holds twice as many jobs that can be claimed at once as there
/// is room, and beside them at most as many that must first see an
/// earlier lease settled, so jobs that cannot be claimed yet do not keep
/// the members after them out of the pass. A job whose application's
/// manifest asks for a limit above the current `ceilings` (lowered since
/// the approval) is failed `limit_above_ceiling`, as the contract has
/// launch refuse it; a job whose installation has a workspace and whose
/// owner holds no mountable slot is failed `workspace_unavailable`, so it
/// is visible to the owner and does not crowd the bounded window of
/// eligible jobs; a job that cannot be launched for another reason (a
/// conversion failure) is left pending and logged.
fn candidates(
    store: &mut Store,
    now: UnixTime,
    limits: Concurrency,
    ceilings: &JobCeilings,
    settled: &work_runner::WorkState,
) -> Vec<Candidate> {
    let room = match store.current_lease_count() {
        Ok(count) => limits.node.saturating_sub(count),
        Err(err) => {
            tracing::warn!(error = %err, "the scheduler could not count current leases");
            return Vec::new();
        }
    };
    if room == 0 {
        return Vec::new();
    }
    let wanted = usize::try_from(room.saturating_mul(2)).unwrap_or(usize::MAX);
    let jobs = match store.eligible_jobs(now, ELIGIBLE_WINDOW, limits.per_member) {
        Ok(jobs) => jobs,
        Err(err) => {
            tracing::warn!(error = %err, "the scheduler could not read eligible jobs");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    let (mut ready, mut waiting) = (0_usize, 0_usize);
    for job in jobs {
        if ready >= wanted {
            break;
        }
        match candidate(store, &job, ceilings, settled) {
            Ok(Some(candidate)) if candidate.unsettled.is_empty() => {
                ready += 1;
                out.push(candidate);
            }
            // Settling costs a runner call under the owner's lock: at most
            // as many of these a pass as of the others.
            Ok(Some(candidate)) if waiting < wanted => {
                waiting += 1;
                out.push(candidate);
            }
            Ok(Some(_) | None) => {}
            Err(Refused::AboveCeiling(field)) => {
                let failed = store.fail_job_above_ceiling(job.id(), now);
                match failed {
                    Ok(_) => {
                        tracing::warn!(
                            job = job.id(),
                            field,
                            "a limit is above the ceiling; job failed"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(job = job.id(), error = %err, "a job above the ceiling could not be failed");
                    }
                }
            }
            Err(Refused::Workspace) => match store.fail_job_workspace_unavailable(job.id(), now) {
                Ok(_) => {
                    tracing::warn!(
                        job = job.id(),
                        "the owner holds no workspace slot that can be mounted; job failed"
                    );
                }
                Err(err) => {
                    tracing::warn!(job = job.id(), error = %err, "a job without a workspace slot could not be failed");
                }
            },
            Err(Refused::SecretMissing(name)) => {
                match store.fail_job_secret_missing(job.id(), now) {
                    Ok(_) => tracing::warn!(
                        job = job.id(),
                        secret = name,
                        "a required secret is not set; job failed"
                    ),
                    Err(err) => tracing::warn!(
                        job = job.id(),
                        error = %err,
                        "a job without a required secret could not be failed"
                    ),
                }
            }
            Err(Refused::Other(err)) => {
                tracing::warn!(job = job.id(), error = %err, "a job cannot be launched");
            }
        }
    }
    out
}

/// The launch facts of `job`, or `None` when it cannot be launched now.
fn candidate(
    store: &Store,
    job: &stratum_store::Job,
    ceilings: &JobCeilings,
    settled: &work_runner::WorkState,
) -> Result<Option<Candidate>, Refused> {
    let Some(installation) = store
        .installation(job.installation_id())
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let Some(workspace) = workspace_of(store, &installation, job.generation())? else {
        return Ok(None);
    };
    let Some(app_pk) = installation.app_pk() else {
        return Ok(None);
    };
    let Some(application) = store
        .application(installation.application_id())
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let manifest =
        ValidManifest::parse(application.manifest_json().as_bytes(), ceilings).map_err(|e| {
            if e.rule() == ManifestRule::LimitAboveCeiling {
                Refused::AboveCeiling(e.field().to_owned())
            } else {
                Refused::Other(format!("manifest refused at launch: {}", e.rule().as_str()))
            }
        })?;
    // A required secret that is not set fails the job here, before a lease
    // or a container, as a limit above the ceiling does. The store is the
    // authority: no signer call is made in the scheduler's pass.
    let required: Vec<&str> = manifest
        .manifest()
        .secrets
        .iter()
        .filter(|secret| secret.required)
        .map(|secret| secret.name.as_str())
        .collect();
    if !required.is_empty() {
        let set: Vec<String> = store
            .installation_secrets(installation.id())
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|row| row.state() == SecretRecordState::Set)
            .map(|row| row.name().to_owned())
            .collect();
        if let Some(missing) = required.iter().find(|name| !set.iter().any(|s| s == *name)) {
            return Err(Refused::SecretMissing((*missing).to_owned()));
        }
    }
    let image = crate::convert::image_id(application.image_id()).map_err(|u| u.what.to_owned())?;
    let installation_id =
        crate::convert::installation_id(installation.id()).map_err(|u| u.what.to_owned())?;
    let bounds = period_bounds(&installation, job.period()).map_err(|e| e.to_string())?;
    let mut unsettled = Vec::new();
    let earlier = store
        .leases_before_claim(job.id())
        .map_err(|e| e.to_string())?;
    for lease in earlier {
        if lease.state() == LeaseState::Claimed || lease.state() == LeaseState::Started {
            return Ok(None);
        }
        let id = crate::convert::lease_id(lease.id()).map_err(|u| u.what.to_owned())?;
        if !settled.is_settled(&id) {
            unsettled.push(id);
        }
    }
    Ok(Some(Candidate {
        job: job.id().to_owned(),
        owner: installation.owner(),
        generation: job.generation(),
        installation: installation_id,
        app_pk,
        image,
        limits: manifest.limits(),
        period: job.period(),
        bounds,
        workspace: workspace.mount,
        unsettled,
    }))
}

/// The start and end of `period` of `installation`, as the job's
/// `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END`.
///
/// An interval installation: the period's bounds from its anchor. A
/// calendar installation (Step 4f): the period is a minute since the
/// epoch, its end is that minute (the occurrence, for a scheduled job) and
/// its start is the occurrence before it under the schedule now in force.
/// A single scheduled minute has no predecessor. Its window is the
/// minute ending at the requested instant.
/// `None` for a manual installation, or when the arithmetic does not fit.
fn period_bounds(
    installation: &stratum_store::Installation,
    period: u64,
) -> Result<Option<(UnixTime, UnixTime)>, stratum_store::DatabaseError> {
    if let Some(calendar) = installation.calendar_schedule()? {
        let bounds = CalendarSchedule::period_time(period).and_then(|end| {
            if calendar.single_occurrence() == Some(end) {
                return Some((UnixTime::from_secs(end.as_secs().checked_sub(60)?), end));
            }
            let before = UnixTime::from_secs(end.as_secs().checked_sub(1)?);
            Some((calendar.latest_at_or_before(before)?, end))
        });
        return Ok(bounds);
    }
    Ok(installation
        .activated_at()
        .and_then(|at| Schedule::new(installation.schedule_secs(), at).ok())
        .and_then(|schedule| schedule.period_bounds(period)))
}

/// The workspace a job of `installation` gets: none for an installation
/// without one, or the owner's `assigned` slot in the job's generation.
struct JobWorkspace {
    mount: Option<WorkspaceMount>,
}

/// The slot a job of `installation` in `generation` mounts (plan §3.6.4).
/// `Ok(None)` while the owner's slot is only `reserved`: the job stays
/// pending until the reservation is finished. No row, or one that waits
/// for a wipe or is quarantined, is [`Refused::Workspace`]. Only an
/// `assigned` row is ever sent to the runner, and only the owner's own.
fn workspace_of(
    store: &Store,
    installation: &stratum_store::Installation,
    generation: u64,
) -> Result<Option<JobWorkspace>, Refused> {
    if installation.workspace_mode() == StoreWorkspaceMode::None {
        return Ok(Some(JobWorkspace { mount: None }));
    }
    let mode = installation
        .workspace_mode()
        .to_wire()
        .map_err(|u| u.what.to_owned())?;
    let row = store
        .workspace_slot_of(installation.owner(), generation)
        .map_err(|e| e.to_string())?;
    match row.as_ref().map(stratum_store::WorkspaceSlot::state) {
        Some(SlotState::Assigned) => Ok(Some(JobWorkspace {
            mount: row.map(|row| WorkspaceMount {
                slot: row.slot().to_owned(),
                mode,
            }),
        })),
        Some(SlotState::Reserved) => Ok(None),
        _ => Err(Refused::Workspace),
    }
}

/// Claims eligible jobs and spawns their launches.
async fn claims(app: &App, launches: &mut JoinSet<launch::Ended>) {
    let Some(runner) = app.runner().cloned() else {
        return;
    };
    let work = work_runner::state(app);
    let shared = std::sync::Arc::clone(&work);
    let limits = app.job_concurrency();
    let ceilings = app.job_ceilings();
    let Some(found) = with_store(app, move |store, now| {
        candidates(store, now, limits, &ceilings, &shared)
    })
    .await
    else {
        return;
    };
    if found.is_empty() {
        return;
    }
    if check_node(app, &runner).await.is_err() {
        return;
    }
    for candidate in found {
        if !candidate.unsettled.is_empty() && !settle(app, &runner, &candidate).await {
            continue;
        }
        // Both limits apply live (SJ28), and the runner was asked between
        // the read above and here: a claim is held to the limits as they
        // are now, not as they were when the pass began.
        match claim(app, &work, candidate, app.job_concurrency()).await {
            Claimed::Launch(launch) => {
                launches.spawn(launch::run(app.clone(), *launch));
            }
            Claimed::Skipped => {}
            Claimed::Full => break,
        }
    }
}

/// What one claim attempt gave.
#[derive(Debug)]
enum Claimed {
    /// Claimed; launch it.
    Launch(Box<Launch>),
    /// Not claimed (the job changed, its installation or its owner
    /// already holds what it may, or the store refused); look at the next.
    Skipped,
    /// At `runner.max_concurrent_jobs`: claim nothing more this pass.
    Full,
}

/// Claims `candidate`'s job: draws the lease ID and secret, marks the lease
/// launching, commits the claim, then announces the listing revision.
async fn claim(
    app: &App,
    work: &work_runner::WorkState,
    candidate: Candidate,
    limits: Concurrency,
) -> Claimed {
    let (Ok(hex), Ok(secret)) = (crate::fsutil::random_hex(16), LeaseSecret::generate()) else {
        tracing::error!("no random source: nothing is claimed");
        return Claimed::Full;
    };
    let Ok(lease) = crate::convert::lease_id(&hex) else {
        return Claimed::Skipped;
    };
    let secret_sha256 = secret.sha256();
    let timeout = candidate.limits.timeout_secs;
    let job = candidate.job.clone();
    work.begin_launch(lease);
    let claimed = with_store(app, move |store, now| {
        let deadline = UnixTime::from_secs(now.as_secs().saturating_add(timeout));
        store
            .claim_lease(
                &job,
                &ClaimArgs {
                    lease: hex,
                    secret_sha256,
                    deadline,
                    now,
                    max_current: limits.node,
                    max_current_per_member: limits.per_member,
                },
            )
            .map(|lease| lease.deadline())
    })
    .await;
    let deadline = match claimed {
        Some(Ok(deadline)) => deadline,
        Some(Err(JobError::AtCapacity { .. })) => {
            work.end_launch(&lease);
            return Claimed::Full;
        }
        Some(Err(err)) => {
            work.end_launch(&lease);
            tracing::debug!(job = candidate.job, error = %err, "a claim was refused");
            return Claimed::Skipped;
        }
        None => {
            work.end_launch(&lease);
            return Claimed::Skipped;
        }
    };
    app.proxy_view().publish_listing(lease);
    // Whether the lease has egress to wait for, from the same rows and the
    // same function that build the egress service's view.
    let egress = {
        let config = app.core().runtime.running.config().clone();
        let lease_hex = lease.to_hex();
        let tracker = app.clone();
        with_store(app, move |store, now| {
            crate::egress::lease_has_egress(store, &config, tracker.egress(), &lease_hex, now)
        })
        .await
        .unwrap_or(false)
    };
    Claimed::Launch(Box::new(Launch {
        egress,
        lease,
        secret,
        owner: candidate.owner,
        generation: candidate.generation,
        installation: candidate.installation,
        app_pk: candidate.app_pk,
        image: candidate.image,
        limits: candidate.limits,
        period: candidate.period,
        bounds: candidate.bounds,
        workspace: candidate.workspace,
        deadline,
    }))
}

/// Settles the earlier leases `candidate`'s claim waits on (its job's, and
/// the latest of its installation), under the owner lock:
/// each container shown stopped (stopping it if the list shows it may run)
/// and each window closed. A list proves a container absent only if it
/// began after the `not_after` of any unknown create of that lease and,
/// for a lease an earlier process claimed, at least 30 s after this
/// process started (rule 3): a create that process sent could still land.
/// A lease this process claimed has no such create, so the job after it
/// need not wait out the start; but while its own launch is still in
/// flight nothing is proven. `false` when anything is not yet proven; the
/// job waits for a later pass.
async fn settle(
    app: &App,
    runner: &crate::runner_client::RunnerHandle,
    candidate: &Candidate,
) -> bool {
    let work = work_runner::state(app);
    let mut guard = app.owners().lock(candidate.owner).await;
    let list_began = MonoNanos::now();
    let started = app.owners().started();
    let start_margin_passed = started
        .saturating_add(NOT_AFTER_MARGIN)
        .has_passed(list_began);
    // A lease whose launch is still in flight here may yet get its create:
    // no list proves it stopped until that launch is over.
    let provable = |lease: &LeaseId| {
        !work.is_launching(lease) && (start_margin_passed || work.claimed_here(lease))
    };
    if !candidate.unsettled.iter().any(provable) {
        return false;
    }
    let Ok(list) = runner.containers(Some(candidate.owner)).await else {
        return false;
    };
    let mut all = true;
    for lease in &candidate.unsettled {
        if !provable(lease) {
            all = false;
            continue;
        }
        if guard
            .unknown_creates()
            .iter()
            .any(|c| c.lease == *lease && !c.not_after.has_passed(list_began))
        {
            all = false;
            continue;
        }
        if let Some(entry) = list.containers.iter().find(|c| c.lease == *lease) {
            guard.resolve_create(lease);
            if entry.state.may_run() {
                match work_runner::stop(runner, *lease).await {
                    Ok(stopped) if !stopped.state.may_run() => {}
                    _ => {
                        all = false;
                        continue;
                    }
                }
            }
            if let Err(err) = runner.remove(*lease).await {
                tracing::debug!(lease = %lease, error = %err, "removing a stopped container failed");
            }
        }
        if !work_runner::close_window(app, candidate.app_pk, *lease).await {
            all = false;
            continue;
        }
        work.mark_settled(*lease);
    }
    drop(guard);
    all
}
