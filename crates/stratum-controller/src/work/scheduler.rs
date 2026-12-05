//! The scheduler: periods, eligible jobs and launches.
//!
//! Each pass, on a wake (`App::work.scheduler`) or every second:
//!
//! 1. **Periods** (E3b.20). For every scheduled installation (`active`,
//!    `schedule_secs > 0`, owner `active`, application not disabled) the
//!    latest ended period without a job becomes a job and the earlier
//!    ended periods without one are recorded `skipped`. The skips are
//!    written first, in ascending chunks, then the job, so a pass cut short
//!    never hides a period: the next pass starts from the highest period
//!    with a job. Manual runs (`run`) are the API's; their jobs appear here
//!    as eligible jobs.
//! 2. **Claims** (E3b.19). Eligible jobs, oldest first, up to the free room
//!    under `runner.max_concurrent_jobs` (the claim counts current leases
//!    again in its own transaction, so two owners cannot race past it). A
//!    job's next attempt waits, beyond the store's backoff, until each
//!    earlier lease's container is shown stopped and its window closed
//!    (**settled**, under the owner lock, by a list that rule 3 lets prove
//!    absence). Nothing is claimed while the runner answers for another
//!    node, or does not answer. The secret is drawn here, its hash goes to
//!    the claim, and the secret itself moves into the launch task.
//! 3. **Launches** run as their own tasks (`work::launch`), ended at
//!    shutdown.
//!
//! Every wake cause other than `Jobs` may be a revocation committed
//! elsewhere (withdrawal, suspension, application disable, an ended lease),
//! so the pass announces a new lease view revision for it.

use std::time::Duration;

use stratum_node_core::{
    DidNostr, ImageId, InstallationId, JobCeilings, JobLimits, ManifestRule, Schedule, UnixTime,
    ValidManifest,
};
use stratum_store::{
    Actor, ClaimArgs, JobError, LeaseState, NewJob, SlotState, Store,
    WorkspaceMode as StoreWorkspaceMode,
};
use stratum_work_wire::lease::{LeaseId, LeaseSecret, MonoNanos, NOT_AFTER_MARGIN};
use stratum_work_wire::runner::WorkspaceMount;
use tokio::task::JoinSet;

use super::launch::{self, Launch};
use super::runner::{self as work_runner, check_node, with_store};
use super::wake::WakeCause;
use crate::convert::ToWire;
use crate::server::App;

/// How often the scheduler looks without a wake.
const TICK: Duration = Duration::from_secs(1);

/// Most skipped periods written in one transaction.
const SKIP_CHUNK: u64 = 512;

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

/// One pass: periods, then claims.
async fn pass(app: &App, launches: &mut JoinSet<launch::Ended>) {
    if let Some(Err(err)) = with_store(app, periods).await {
        tracing::warn!(error = %err, "the scheduler could not create period jobs");
    }
    claims(app, launches).await;
}

/// Creates the latest ended period's job of every scheduled installation,
/// recording the earlier ended periods without a job `skipped`.
fn periods(store: &mut Store, now: UnixTime) -> Result<(), JobError> {
    let installations = store.scheduled_installations().map_err(JobError::from)?;
    for installation in installations {
        let Some(activated) = installation.activated_at() else {
            continue;
        };
        let Ok(schedule) = Schedule::new(installation.schedule_secs(), activated) else {
            continue;
        };
        let last = store
            .last_period(installation.id())
            .map_err(JobError::from)?;
        let Some(ended) = schedule.ended_periods(last, now) else {
            continue;
        };
        let generation = installation.generation();
        let mut start = ended.skip.start;
        while start < ended.skip.end {
            let end = ended.skip.end.min(start.saturating_add(SKIP_CHUNK));
            let mut skips = Vec::new();
            for period in start..end {
                skips.push(NewJob {
                    id: new_id()?,
                    installation: installation.id().to_owned(),
                    period,
                });
            }
            store.skip_periods(&skips, generation, now)?;
            start = end;
        }
        store.create_job(
            &NewJob {
                id: new_id()?,
                installation: installation.id().to_owned(),
                period: ended.run,
            },
            generation,
            Actor::System,
            now,
        )?;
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
    /// Earlier leases of the job not yet settled in this process.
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
    /// Anything else (a store or conversion failure): the job stays
    /// pending and the refusal is logged.
    Other(String),
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

/// Reads the eligible jobs and what their launches need, with room for
/// at most `max_current` current leases. A job whose application's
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
    max_current: u64,
    ceilings: &JobCeilings,
    settled: &work_runner::WorkState,
) -> Vec<Candidate> {
    let room = match store.current_lease_count() {
        Ok(count) => max_current.saturating_sub(count),
        Err(err) => {
            tracing::warn!(error = %err, "the scheduler could not count current leases");
            return Vec::new();
        }
    };
    if room == 0 {
        return Vec::new();
    }
    let limit = usize::try_from(room.saturating_mul(2)).unwrap_or(usize::MAX);
    let jobs = match store.eligible_jobs(now, limit) {
        Ok(jobs) => jobs,
        Err(err) => {
            tracing::warn!(error = %err, "the scheduler could not read eligible jobs");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for job in jobs {
        match candidate(store, &job, ceilings, settled) {
            Ok(Some(candidate)) => out.push(candidate),
            Ok(None) => {}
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
    let image = crate::convert::image_id(application.image_id()).map_err(|u| u.what.to_owned())?;
    let installation_id =
        crate::convert::installation_id(installation.id()).map_err(|u| u.what.to_owned())?;
    let bounds = installation
        .activated_at()
        .and_then(|at| Schedule::new(installation.schedule_secs(), at).ok())
        .and_then(|schedule| schedule.period_bounds(job.period()));
    let mut unsettled = Vec::new();
    for lease in store.leases_of_job(job.id()).map_err(|e| e.to_string())? {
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
    let max_current = u64::from(app.max_concurrent_jobs());
    let ceilings = app.job_ceilings();
    let Some(found) = with_store(app, move |store, now| {
        candidates(store, now, max_current, &ceilings, &shared)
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
        match claim(app, &work, candidate, max_current).await {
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
    /// Not claimed (the job changed, or the store refused); look at the
    /// next.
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
    max_current: u64,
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
                    max_current,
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
    Claimed::Launch(Box::new(Launch {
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

/// Settles the earlier leases of `candidate`'s job, under the owner lock:
/// each container shown stopped (stopping it if the list shows it may run)
/// and each window closed. A list proves a container absent only if it
/// began at least 30 s after this process started and after the
/// `not_after` of any unknown create of that lease (rule 3). `false` when
/// anything is not yet proven; the job waits for a later pass.
async fn settle(
    app: &App,
    runner: &crate::runner_client::RunnerHandle,
    candidate: &Candidate,
) -> bool {
    let work = work_runner::state(app);
    let mut guard = app.owners().lock(candidate.owner).await;
    let list_began = MonoNanos::now();
    let started = app.owners().started();
    if !started
        .saturating_add(NOT_AFTER_MARGIN)
        .has_passed(list_began)
    {
        return false;
    }
    let Ok(list) = runner.containers(Some(candidate.owner)).await else {
        return false;
    };
    let mut all = true;
    for lease in &candidate.unsettled {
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
