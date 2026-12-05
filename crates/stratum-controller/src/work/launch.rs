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

use std::fmt;
use std::time::Duration;

use stratum_node_core::{
    DidNostr, ErrorCode, ImageId, InstallationId, JobLimits, PodPath, UnixTime,
};
use stratum_store::ExpiryCause;
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret, MonoNanos};
use stratum_work_wire::runner::{ClientError, CreateRequest, JobEnv, RunLimits};

use super::owners::OwnerGuard;
use super::runner::{expire, outcome_unknown, state, with_store};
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
    /// The lease deadline: claim time + timeout.
    pub(crate) deadline: UnixTime,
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
    /// The runner refused or failed the attempt; the lease expired.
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
    let mut guard = app.owners().lock(launch.owner).await;
    if !launchable(app, lease).await {
        return Ended::Stale;
    }
    let deadline = launch.deadline;
    let app_pk = launch.app_pk;
    let owner = launch.owner;
    let limit = not_after();
    let request = create_request(launch, limit);
    let created = match runner.create(request).await {
        Ok(created) => created,
        Err(err) if outcome_unknown(&err) => {
            guard.record_unknown_create(lease, limit);
            tracing::warn!(lease = %lease, error = %err, "a create's outcome is unknown");
            return Ended::Unknown;
        }
        Err(err) => {
            let counted = refusal_counts(&err);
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
            return Ended::Refused;
        }
    };
    if !created.limits_verified {
        tracing::warn!(lease = %lease, "limits not applied: the attempt fails");
        expire(app, lease, owner, ExpiryCause::LimitsNotApplied).await;
        return Ended::Refused;
    }
    if created.state != stratum_work_wire::runner::ContainerState::Running {
        tracing::warn!(
            lease = %lease,
            state = ?created.state,
            "container is no longer running after limit verification; counting attempt without opening window"
        );
        expire(
            app,
            lease,
            owner,
            ExpiryCause::ClaimLost {
                container_started: true,
            },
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
    let lease_hex = lease.to_hex();
    let name = created.name;
    let started = with_store(app, move |store, now| {
        store.start_lease(&lease_hex, &name, now)
    })
    .await;
    drop(guard);
    match started {
        Some(Ok(_)) => {
            app.proxy_view().nudge();
            Ended::Started
        }
        Some(Err(err)) => {
            tracing::info!(lease = %lease, error = %err, "a stale start did nothing");
            let _ = super::runner::close_window(app, app_pk, lease).await;
            app.work().wake(&WakeCause::Lease { lease, owner });
            Ended::Stale
        }
        None => Ended::GaveUp,
    }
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
        workspace: None,
        not_after: limit,
    }
}

/// Whether a known refusal counts the attempt: every 4xx except
/// `create_expired` (the runner never began it).
fn refusal_counts(err: &RunnerError) -> bool {
    !matches!(
        err,
        RunnerError::Client(ClientError::Refused { code, .. })
            if code == ErrorCode::CREATE_EXPIRED.as_str()
    )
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
