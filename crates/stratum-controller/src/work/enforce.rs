//! The enforcement worker: signer disable and destroy, and stops, by cause.
//!
//! **Owner: engineer F (Step 3b-2 wave 1).**
//!
//! Woken through [`WorkHandles::enforce`](crate::work::WorkHandles::enforce)
//! with a [`WakeCause`]; it acts on `Suspension`, `Installation`,
//! `Application` and `Lease` causes and ignores `Jobs`. At start, and
//! whenever its queue overflowed, it does a full pass over every suspended
//! member, every withdrawn or removed installation and every installation
//! of a disabled application, because nothing about enforcement is stored.
//!
//! For each piece of work it takes the owner's lock (one owner at a time),
//! re-checks the cause against the store, and only then acts:
//!
//! | Cause | Current while | Effects |
//! |---|---|---|
//! | `Suspension { owner, suspension }` | the member is `suspended` with that number, or `removed` | wake the key sync worker (it disables the keys and confirms them); close the signer windows of the owner's leases that are no longer current; stop every container of the owner, of every generation (`stop_owner`); list them |
//! | `Installation { installation, owner }` | the installation is `withdrawn` or `removed`, or its application is `disabled` | wake the key sync worker; close the windows of its non-current leases; list the owner's containers and stop the installation's by lease; list again; for a `withdrawn` installation, destroy its key once the signer has confirmed it disabled and lists no open window |
//! | `Application(id)` | the application is `disabled` | as `Installation`, for each of its installations, one owner lock after another; no key is destroyed |
//! | `Lease { lease, owner }` | the lease is not current | close its window; stop its container if it was revoked or expired |
//!
//! A resumed member's queued suspension work therefore does nothing, and
//! because the worker never asks the signer to enable a key, a delayed
//! answer it waits for can never re-enable one: the signer orders every
//! change by key revision, and the store keeps the highest confirmation.
//!
//! A scope becomes `stopped` only through [`parts::judge_list`]: a list
//! that began after every create of unknown outcome had passed its
//! `not_after`, at least 30 s after this process started, showing no
//! container of the scope that may run. Unreachable runners and signers
//! prove nothing: the work is retried, first after [`RETRY_INTERVAL`] and then
//! at doubling waits up to [`MAX_RETRY_INTERVAL`] (the wait starts again
//! once nothing is queued), for as long as its cause is current and
//! unproven, so the part stays `stopping`
//! (or `disabling`) meanwhile.

use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::{DidNostr, MemberState, UnixTime};
use stratum_signer::wire::KeyState;
use stratum_store as store;
use stratum_store::{
    ApplicationState, ConfirmedKeyState, InstallationState, KeyDisableReason, LeaseState,
};
use stratum_work_wire::lease::{LeaseId, MonoNanos};
use stratum_work_wire::runner::{ClientError, ContainerList, RunnerClient};

use super::parts::{self, FloorKey, Proof, Scope, STOP_TIMEOUT};
use super::wake::WakeCause;
use crate::runner_client::{RunnerError, RunnerHandle};
use crate::server::App;

/// How long the worker waits before it tries unproven work again.
pub(crate) const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The ceiling of the retry back-off: the wait doubles after each round
/// that leaves work unproven, from [`RETRY_INTERVAL`] up to this, and
/// returns to [`RETRY_INTERVAL`] once a round leaves nothing queued.
pub(crate) const MAX_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// The wait after a round that left work queued, given the wait before it
/// (`None` for the first such round).
fn next_retry_delay(previous: Option<Duration>) -> Duration {
    previous.map_or(RETRY_INTERVAL, |wait| {
        wait.saturating_mul(2).min(MAX_RETRY_INTERVAL)
    })
}

/// The longest a signing window can last: the signer refuses an `until`
/// more than a day ahead. A lease whose deadline passed longer ago than
/// this has no window to close.
const WINDOW_HORIZON_SECS: u64 = 86_400;

/// One piece of queued work.
#[derive(Debug, Clone)]
enum Work {
    Suspension {
        owner: DidNostr,
        suspension: u64,
        windows_closed: bool,
    },
    Installation {
        installation: String,
        owner: DidNostr,
        windows_closed: bool,
    },
    Application {
        application: String,
    },
    Lease {
        lease: LeaseId,
        owner: DidNostr,
    },
}

impl Work {
    fn from_cause(cause: &WakeCause) -> Option<Self> {
        Some(match cause {
            WakeCause::Suspension { owner, suspension } => Self::Suspension {
                owner: *owner,
                suspension: *suspension,
                windows_closed: false,
            },
            WakeCause::Installation {
                installation,
                owner,
            } => Self::Installation {
                installation: installation.to_hex(),
                owner: *owner,
                windows_closed: false,
            },
            WakeCause::Application(application) => Self::Application {
                application: application.to_hex(),
            },
            WakeCause::Lease { lease, owner } => Self::Lease {
                lease: *lease,
                owner: *owner,
            },
            // The scheduler's.
            WakeCause::Jobs => return None,
        })
    }

    /// Whether `self` and `other` name the same work (progress flags
    /// aside).
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Suspension {
                    owner: a,
                    suspension: x,
                    ..
                },
                Self::Suspension {
                    owner: b,
                    suspension: y,
                    ..
                },
            ) => a == b && x == y,
            (
                Self::Installation {
                    installation: a, ..
                },
                Self::Installation {
                    installation: b, ..
                },
            )
            | (Self::Application { application: a }, Self::Application { application: b }) => {
                a == b
            }
            (Self::Lease { lease: a, .. }, Self::Lease { lease: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// Adds `work` to `queue` unless the same work is already there.
fn enqueue(queue: &mut Vec<Work>, work: Work) {
    if !queue.iter().any(|queued| queued.same(&work)) {
        queue.push(work);
    }
}

/// What a full scan of the store found.
struct FullPass {
    /// The work it implies.
    work: Vec<Work>,
    /// Whether every member row was read. When `false` the scan is still
    /// owed.
    complete: bool,
}

/// How a piece of work ended this round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Nothing is left to do: the cause is stale, or every effect is done
    /// and proven.
    Done,
    /// Try again after the retry wait ([`RETRY_INTERVAL`], backing off to
    /// [`MAX_RETRY_INTERVAL`]).
    Retry,
}

impl Step {
    fn and(self, other: Self) -> Self {
        if self == Self::Done && other == Self::Done {
            Self::Done
        } else {
            Self::Retry
        }
    }
}

/// Runs the worker until shutdown. Spawned once at server start, on every
/// node.
///
/// Returns at once when the node has no runner configured
/// ([`App::runner`] is `None`), so a node without work behaves as before
/// Step 3b-2.
pub(crate) async fn run(app: App) {
    let Some(runner) = app.runner().cloned() else {
        return;
    };
    let mut shutdown = app.shutdown.subscribe();
    if *shutdown.borrow() {
        return;
    }
    let worker = Worker::new(app.clone(), &runner);
    let mut queue = Vec::new();
    // Whether a full scan of the store is still owed: true at start, set by
    // an overflow, cleared only by a scan that read the whole store. A failed
    // scan leaves it set and the loop retries it with backoff, whether or not
    // any work is queued, so the work it would have found is not lost.
    let mut scan_owed = true;
    let mut backoff: Option<Duration> = None;
    loop {
        let taken = app.work().enforce.take();
        scan_owed |= taken.overflowed;
        if scan_owed {
            if let Some(found) = worker.full_pass().await {
                for work in found.work {
                    enqueue(&mut queue, work);
                }
                // A member row that did not decode leaves the scan owed
                // (issue #99): its member may be suspended, and only a scan
                // that reads the row can say so.
                scan_owed = !found.complete;
            }
        }
        for cause in &taken.causes {
            if let Some(work) = Work::from_cause(cause) {
                enqueue(&mut queue, work);
            }
        }
        let round = std::mem::take(&mut queue);
        tokio::select! {
            retry = worker.round(round) => queue = retry,
            _ = shutdown.wait_for(|stopping| *stopping) => break,
        }
        let pending = !queue.is_empty() || scan_owed;
        backoff = pending.then(|| next_retry_delay(backoff));
        let wait = backoff.unwrap_or(RETRY_INTERVAL);
        tokio::select! {
            () = app.work().enforce.woken() => {}
            () = tokio::time::sleep(wait), if pending => {}
            _ = shutdown.wait_for(|stopping| *stopping) => break,
        }
    }
    tracing::debug!(worker = "enforce", "work worker stopped");
}

/// The worker's handles.
struct Worker {
    app: App,
    /// The runner client for stops and the lists after them
    /// ([`STOP_TIMEOUT`]), never the handle's 10 s client.
    slow: Arc<RunnerClient>,
    state: Arc<parts::EnforceState>,
}

/// Why a store read on the blocking pool failed.
#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error("store read failed: {0}")]
    Store(#[from] store::DatabaseError),
    #[error("blocking task failed")]
    Task,
}

impl Worker {
    fn new(app: App, runner: &RunnerHandle) -> Self {
        let slow = Arc::new(RunnerClient::new(runner.socket()).with_timeout(STOP_TIMEOUT));
        let state = parts::state(&app);
        Self { app, slow, state }
    }

    /// Confirms the runner answers for this node's DID before any stop or
    /// proving list (Codex Wave 4 review: a mispointed runner socket must
    /// never stop another node's containers or count its empty list as proof).
    /// Uses the 30 s slow client so a slow runner never fails on a 10 s timeout.
    async fn check_runner_node(&self) -> bool {
        match self.slow(RunnerClient::info).await {
            Ok(info) if info.node == self.app.node_did => true,
            Ok(info) => {
                tracing::error!(
                    expected = %self.app.node_did,
                    reported = %info.node,
                    "runner node DID mismatch; refusing enforcement calls"
                );
                false
            }
            Err(err) => {
                tracing::warn!(error = %err, "runner info check failed; work stays stopping");
                false
            }
        }
    }

    /// Runs `read` against the store on the blocking pool. The `Core` guard
    /// is taken and released there, never across an `.await`.
    async fn read<T, F>(&self, read: F) -> Result<T, ReadError>
    where
        T: Send + 'static,
        F: FnOnce(&store::Store, UnixTime) -> Result<T, store::DatabaseError> + Send + 'static,
    {
        let app = self.app.clone();
        tokio::task::spawn_blocking(move || {
            let now = app.clock.now();
            let core = app.core();
            read(&core.store, now)
        })
        .await
        .map_err(|_| ReadError::Task)?
        .map_err(ReadError::Store)
    }

    /// A runner call on the slow client.
    async fn slow<T, F>(&self, call: F) -> Result<T, RunnerError>
    where
        T: Send + 'static,
        F: FnOnce(&RunnerClient) -> Result<T, ClientError> + Send + 'static,
    {
        let client = Arc::clone(&self.slow);
        match tokio::task::spawn_blocking(move || call(&client)).await {
            Ok(result) => result.map_err(RunnerError::Client),
            Err(_) => Err(RunnerError::Interrupted),
        }
    }

    /// Lists `owner`'s containers, reading `CLOCK_MONOTONIC` before the
    /// request is sent (rule 3 counts from when the list began).
    async fn list(&self, owner: DidNostr) -> (MonoNanos, Result<ContainerList, RunnerError>) {
        let began = MonoNanos::now();
        let list = self
            .slow(move |client| client.containers(Some(&owner)))
            .await;
        (began, list)
    }

    /// Every piece of work a start or an overflow implies, or `None` when the
    /// store could not be read: the caller keeps the scan owed and retries.
    ///
    /// A member row that does not decode no longer fails the pass (issue
    /// #99): the work of every other member is returned, so their
    /// suspensions are enforced, and [`FullPass::complete`] is `false`, so
    /// the scan is retried until the row is repaired. Nothing is stopped for
    /// the member of that row, whose state cannot be read; the gate refuses
    /// it, since it is in no directory.
    async fn full_pass(&self) -> Option<FullPass> {
        if self.state.take_scan_failure() {
            tracing::warn!("enforcement full pass failed by injection; retrying");
            return None;
        }
        let read = self
            .read(|store, now| {
                let mut work = Vec::new();
                let rows = store.members_lenient()?;
                for err in rows.undecodable() {
                    tracing::error!(error = %err, "enforcement cannot read a member row; the other members are enforced and the scan stays owed until the row is repaired");
                }
                let complete = rows.is_complete();
                for member in rows.into_members() {
                    // A removed member's worker may still run after a restart
                    // lost the in-memory proof: stopping again is idempotent.
                    if matches!(
                        member.state(),
                        MemberState::Suspended | MemberState::Removed
                    ) {
                        work.push(Work::Suspension {
                            owner: member.did(),
                            suspension: member.suspension(),
                            windows_closed: false,
                        });
                    }
                }
                for installation in store.installations()? {
                    if parts::installation_scope_key(store, &installation)?.is_some() {
                        work.push(Work::Installation {
                            installation: installation.id().to_owned(),
                            owner: installation.owner(),
                            windows_closed: false,
                        });
                    }
                    // Also enqueue idempotent window-close / container-stop
                    // work for any non-current lease whose signing deadline
                    // has not yet passed (e.g. a controller crash after
                    // job.succeeded committed before the lease wake ran).
                    for (_, lease) in closable_leases(store, &installation, now)? {
                        work.push(Work::Lease {
                            lease,
                            owner: installation.owner(),
                        });
                    }
                }
                Ok(FullPass { work, complete })
            })
            .await;
        match read {
            Ok(pass) => Some(pass),
            Err(err) => {
                tracing::warn!(error = %err, "enforcement full pass could not read the store; retrying");
                None
            }
        }
    }

    /// One round over `queue`; returns the work to retry.
    async fn round(&self, queue: Vec<Work>) -> Vec<Work> {
        let mut retry = Vec::new();
        for mut work in queue {
            let step = match &mut work {
                Work::Suspension {
                    owner,
                    suspension,
                    windows_closed,
                } => self.suspension(*owner, *suspension, windows_closed).await,
                Work::Installation {
                    installation,
                    owner,
                    windows_closed,
                } => {
                    self.installation(installation.clone(), owner, windows_closed)
                        .await
                }
                Work::Application { application } => self.application(application.clone()).await,
                Work::Lease { lease, owner } => self.lease(*lease, *owner).await,
            };
            if step == Step::Retry {
                enqueue(&mut retry, work);
            }
        }
        retry
    }

    /// A suspension (or a removal, which keeps the suspension number).
    async fn suspension(
        &self,
        owner: DidNostr,
        suspension: u64,
        windows_closed: &mut bool,
    ) -> Step {
        let mut guard = self.app.owners().lock(owner).await;
        let member = match self.read(move |store, _| store.member(owner)).await {
            Ok(member) => member,
            Err(err) => {
                tracing::warn!(error = %err, "enforcement could not read the member; retrying");
                return Step::Retry;
            }
        };
        let Some(member) = member.filter(|m| {
            m.suspension() == suspension
                && matches!(m.state(), MemberState::Suspended | MemberState::Removed)
        }) else {
            // Stale: if the member is now under a newer suspension/removal,
            // forget only this stale suspension number so we never erase the
            // newer suspension's proof; otherwise (resumed/active) forget all.
            let still_suspended = self
                .read(move |store, _| store.member(owner))
                .await
                .ok()
                .flatten()
                .is_some_and(|m| {
                    matches!(m.state(), MemberState::Suspended | MemberState::Removed)
                });
            if still_suspended {
                self.state.forget_suspension(owner, suspension);
            } else {
                self.state.forget_suspensions_of(owner);
            }
            tracing::debug!(member = %owner, suspension, "stale suspension work does nothing");
            return Step::Done;
        };
        self.app.signer.request_sync();
        let generation = member.generation();
        if !*windows_closed {
            *windows_closed = self.close_owner_windows(owner, generation).await;
        }
        let scope = parts::suspension_scope(&member);
        if self.state.proof(&scope).is_some() {
            return if *windows_closed {
                Step::Done
            } else {
                Step::Retry
            };
        }
        self.state.record_seen(scope.clone());
        if !self.check_runner_node().await {
            return Step::Retry;
        }
        // A failed stop must never be followed by a proving list: a worker
        // the stop could not reach would then be recorded as stopped.
        if let Err(err) = self.slow(move |client| client.stop_owner(&owner)).await {
            tracing::warn!(member = %owner, error = %err, "owner stop failed; retrying");
            drop(guard);
            return Step::Retry;
        }
        let (began, list) = self.list(owner).await;
        let proven = match list {
            Ok(list) => {
                // The owner's workspace worker is not a job entry; the
                // list shows it apart, and a running one is not stopped.
                let workspace_running = list
                    .workspaces
                    .iter()
                    .any(|w| w.owner == owner && w.state.may_run());
                parts::judge_list(
                    &mut guard,
                    &list.containers,
                    |entry| entry.owner == owner,
                    began,
                    self.app.owners().started(),
                ) && !workspace_running
            }
            Err(err) => {
                tracing::warn!(member = %owner, error = %err, "runner list failed; work stays stopping");
                false
            }
        };
        drop(guard);
        if proven {
            self.state.record_proof(scope, Proof { list_began: began });
            tracing::info!(member = %owner, suspension, "suspended member's work stopped");
        }
        if proven && *windows_closed {
            Step::Done
        } else {
            Step::Retry
        }
    }

    /// Closes the windows of every lease of `owner`'s installations in
    /// `generation` that is no longer current and whose deadline (a
    /// window's `until`) has not long passed. Returns whether every close
    /// was answered.
    async fn close_owner_windows(&self, owner: DidNostr, generation: u64) -> bool {
        let leases = self
            .read(move |store, now| {
                let mut out = Vec::new();
                for installation in store.installations_of(owner, generation)? {
                    out.extend(closable_leases(store, &installation, now)?);
                }
                Ok(out)
            })
            .await;
        match leases {
            Ok(leases) => self.close_windows(leases).await,
            Err(err) => {
                tracing::warn!(error = %err, "enforcement could not read leases; retrying");
                false
            }
        }
    }

    /// Closes each `(key, lease)` window at the signer. The close also
    /// drops it from the windows the bridge reopens after a signer restart.
    async fn close_windows(&self, windows: Vec<(DidNostr, LeaseId)>) -> bool {
        if windows.is_empty() {
            return true;
        }
        let app = self.app.clone();
        let closed = tokio::task::spawn_blocking(move || {
            let mut all = true;
            for (pk, lease) in windows {
                let signer_lease = crate::convert::signer_lease(&lease);
                if let Err(err) = app.signer.close_window(&pk, signer_lease) {
                    tracing::warn!(lease = %lease.to_hex(), error = %err, "signer window close failed; retrying");
                    all = false;
                }
            }
            all
        })
        .await;
        closed.unwrap_or(false)
    }

    /// A withdrawn or removed installation, or one of a disabled
    /// application.
    async fn installation(
        &self,
        installation: String,
        cause_owner: &mut DidNostr,
        windows_closed: &mut bool,
    ) -> Step {
        let owner = *cause_owner;
        let mut guard = self.app.owners().lock(owner).await;
        let id = installation.clone();
        let read = self
            .read(move |store, now| {
                let Some(found) = store.installation(&id)? else {
                    return Ok(None);
                };
                let Some(key) = parts::installation_scope_key(store, &found)? else {
                    return Ok(None);
                };
                let windows = closable_leases(store, &found, now)?;
                Ok(Some((found, key, windows)))
            })
            .await;
        let (found, key, windows) = match read {
            Ok(Some(current)) => current,
            Ok(None) => {
                tracing::debug!(installation = %installation, "installation work is not current; nothing to do");
                return Step::Done;
            }
            Err(err) => {
                tracing::warn!(error = %err, "enforcement could not read the installation; retrying");
                return Step::Retry;
            }
        };
        if found.owner() != owner {
            // The cause named another owner: take the right lock next time.
            *cause_owner = found.owner();
            return Step::Retry;
        }
        parts::touch_floor(&self.app, key);
        self.app.signer.request_sync();
        if !*windows_closed {
            *windows_closed = self.close_windows(windows).await;
        }
        let scope = Scope::Installation(installation.clone());
        let mut step = if *windows_closed {
            Step::Done
        } else {
            Step::Retry
        };
        if self.state.proof(&scope).is_none() {
            self.state.record_seen(scope.clone());
            if self.check_runner_node().await {
                let proven = self
                    .stop_installation(&mut guard, owner, &installation)
                    .await;
                match proven {
                    Some(began) => {
                        self.state.record_proof(scope, Proof { list_began: began });
                        tracing::info!(installation = %installation, "installation's work stopped");
                    }
                    None => step = Step::Retry,
                }
            } else {
                step = Step::Retry;
            }
        }
        if found.state() == InstallationState::Withdrawn {
            step = step.and(self.destroy_withdrawn_key(&found).await);
        }
        drop(guard);
        step
    }

    /// Stops the installation's containers by lease and lists again, under
    /// the owner lock held by the caller. Returns when the proving list
    /// began, or `None` if nothing is proven yet.
    async fn stop_installation(
        &self,
        guard: &mut super::owners::OwnerGuard,
        owner: DidNostr,
        installation: &str,
    ) -> Option<MonoNanos> {
        let in_scope = |entry: &stratum_work_wire::runner::ContainerEntry| {
            entry.owner == owner && entry.installation.to_hex() == installation
        };
        let started = self.app.owners().started();
        let (began, first) = self.list(owner).await;
        let first = match first {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(installation, error = %err, "runner list failed; work stays stopping");
                return None;
            }
        };
        let running: Vec<LeaseId> = first
            .containers
            .iter()
            .filter(|entry| in_scope(entry) && entry.state.may_run())
            .map(|entry| entry.lease)
            .collect();
        if running.is_empty() {
            return parts::judge_list(guard, &first.containers, in_scope, began, started)
                .then_some(began);
        }
        // The list showed them, so their creates are known.
        parts::judge_list(guard, &first.containers, in_scope, began, started);
        for lease in running {
            if let Err(err) = self.slow(move |client| client.stop(&lease)).await {
                tracing::warn!(lease = %lease.to_hex(), error = %err, "container stop failed; work stays stopping");
            }
        }
        let (began, second) = self.list(owner).await;
        match second {
            Ok(list) => parts::judge_list(guard, &list.containers, in_scope, began, started)
                .then_some(began),
            Err(err) => {
                tracing::warn!(installation, error = %err, "runner list failed; work stays stopping");
                None
            }
        }
    }

    /// Destroys a withdrawn installation's key once the signer has
    /// confirmed it disabled at its current revision and lists no open
    /// window for it. Called under the owner lock; takes the writer lock
    /// (only if free, so a running backup never holds an owner lock up)
    /// and then `Core`, in that order.
    async fn destroy_withdrawn_key(&self, installation: &store::Installation) -> Step {
        let Some(pk) = installation.app_pk() else {
            return Step::Done;
        };
        let generation = installation.generation();
        let app = self.app.clone();
        let outcome = tokio::task::spawn_blocking(move || destroy_key(&app, pk, generation)).await;
        match outcome {
            Ok(Ok(Destroy::Done)) => Step::Done,
            Ok(Ok(Destroy::NotYet(why))) => {
                tracing::debug!(pk = %pk.to_hex(), why, "withdrawn key not destroyed yet");
                Step::Retry
            }
            Ok(Err(err)) => {
                tracing::warn!(pk = %pk.to_hex(), error = %err, "withdrawn key destroy failed; retrying");
                Step::Retry
            }
            Err(_) => Step::Retry,
        }
    }

    /// A disabled application: each installation, one owner lock at a
    /// time.
    async fn application(&self, application: String) -> Step {
        let id = application.clone();
        let read = self
            .read(move |store, _| {
                let Some(found) = store.application(&id)? else {
                    return Ok(None);
                };
                if found.state() != ApplicationState::Disabled {
                    return Ok(None);
                }
                Ok(Some(
                    store
                        .installations()?
                        .into_iter()
                        .filter(|i| i.application_id() == id)
                        .map(|i| (i.id().to_owned(), i.owner()))
                        .collect::<Vec<_>>(),
                ))
            })
            .await;
        let installations = match read {
            Ok(Some(installations)) => installations,
            Ok(None) => return Step::Done,
            Err(err) => {
                tracing::warn!(error = %err, "enforcement could not read the application; retrying");
                return Step::Retry;
            }
        };
        parts::touch_floor(&self.app, FloorKey::Application(application));
        let mut step = Step::Done;
        for (installation, mut owner) in installations {
            let mut windows_closed = false;
            step = step.and(
                self.installation(installation, &mut owner, &mut windows_closed)
                    .await,
            );
        }
        step
    }

    /// A lease that is no longer current: its window closed and, if it was
    /// revoked or expired, its container stopped.
    async fn lease(&self, lease: LeaseId, owner: DidNostr) -> Step {
        let guard = self.app.owners().lock(owner).await;
        let id = lease.to_hex();
        let read = self
            .read(move |store, _| {
                let Some(found) = store.lease(&id)? else {
                    return Ok(None);
                };
                if found.state().is_current() {
                    return Ok(None);
                }
                let pk = store
                    .installation(found.installation_id())?
                    .and_then(|i| i.app_pk());
                Ok(Some((found.state(), pk)))
            })
            .await;
        let (state, pk) = match read {
            Ok(Some(found)) => found,
            Ok(None) => return Step::Done,
            Err(err) => {
                tracing::warn!(error = %err, "enforcement could not read the lease; retrying");
                return Step::Retry;
            }
        };
        let mut step = Step::Done;
        if let Some(pk) = pk {
            if !self.close_windows(vec![(pk, lease)]).await {
                step = Step::Retry;
            }
        }
        if matches!(state, LeaseState::Revoked | LeaseState::Expired) {
            if self.check_runner_node().await {
                match self.slow(move |client| client.stop(&lease)).await {
                    Ok(_) => {}
                    Err(err) if err.code() == Some(stratum_work_wire::runner::codes::NOT_FOUND) => {
                    }
                    Err(err) => {
                        tracing::warn!(lease = %lease.to_hex(), error = %err, "container stop failed; retrying");
                        step = Step::Retry;
                    }
                }
            } else {
                step = Step::Retry;
            }
        }
        drop(guard);
        step
    }
}

/// The `(key, lease)` windows of `installation` that may still be open:
/// leases that are not current and whose deadline passed less than a day
/// ago.
fn closable_leases(
    store: &store::Store,
    installation: &store::Installation,
    now: UnixTime,
) -> Result<Vec<(DidNostr, LeaseId)>, store::DatabaseError> {
    let Some(pk) = installation.app_pk() else {
        return Ok(Vec::new());
    };
    let horizon = now.as_secs().saturating_sub(WINDOW_HORIZON_SECS);
    let mut out = Vec::new();
    for job in store.jobs_of(installation.id())? {
        if job.updated_at().as_secs() < horizon {
            continue;
        }
        for lease in store.leases_of_job(job.id())? {
            if lease.state().is_current() || lease.deadline().as_secs() < horizon {
                continue;
            }
            if let Ok(id) = lease.id().parse::<LeaseId>() {
                out.push((pk, id));
            }
        }
    }
    Ok(out)
}

/// How a destroy attempt ended.
#[derive(Debug)]
enum Destroy {
    Done,
    NotYet(&'static str),
}

/// Why a destroy attempt failed.
#[derive(Debug, thiserror::Error)]
enum DestroyError {
    #[error("signer bridge call failed: {0}")]
    Bridge(#[from] crate::signer_client::SignerBridgeError),
    #[error("store failed: {0}")]
    Store(String),
}

/// The blocking part of [`Worker::destroy_withdrawn_key`].
///
/// The worker decides and records the intent; the signer bridge destroys.
/// Once the store holds the withdrawal's disable confirmed at the key's
/// revision and the signer lists the key disabled with no open window,
/// the key is marked destroy-pending in the store. The key reconcile
/// (`keysync::reconcile_now`, taking the writer lock only if it is free,
/// because the owner lock is held and a backup can run long) then destroys
/// it through the bridge's checked destroy, which tracks the signer's boot
/// and treats a key the signer already destroyed as gone, and records it
/// destroyed. If the writer lock is busy, or the signer does not answer,
/// the intent stays and the key sync worker finishes it: a destroy-pending
/// key is always unsettled.
fn destroy_key(app: &App, pk: DidNostr, generation: u64) -> Result<Destroy, DestroyError> {
    let Some(key) = read_key(app, pk)? else {
        return Ok(Destroy::Done);
    };
    if key.is_destroyed() {
        return Ok(Destroy::Done);
    }
    if !key.is_destroy_pending() {
        if !key.has_reason(KeyDisableReason::Withdrawal) {
            return Ok(Destroy::NotYet(
                "the key does not carry the withdrawal reason",
            ));
        }
        let confirmed_disabled = key
            .confirmed()
            .is_some_and(|c| c.state == ConfirmedKeyState::Disabled && c.rev >= key.key_rev());
        if !confirmed_disabled {
            app.signer.request_sync();
            return Ok(Destroy::NotYet("the disable is not confirmed yet"));
        }
        let list = app.signer.list_keys()?;
        // A key the signer no longer lists was destroyed by a process that
        // crashed before recording it: the reconcile records it.
        if let Some(entry) = list.keys.iter().find(|entry| entry.pk == pk) {
            if entry.state != KeyState::Disabled {
                app.signer.request_sync();
                return Ok(Destroy::NotYet(
                    "the signer does not report the key disabled",
                ));
            }
            if entry.windows != 0 {
                return Ok(Destroy::NotYet("the signer reports an open window"));
            }
        }
        let mut core = app.core();
        match core.store.mark_app_key_destroy_pending(pk, generation) {
            Ok(_) => {}
            Err(store::AppKeyError::InvalidTransition) => {
                return Ok(Destroy::NotYet("the key changed before its destroy"));
            }
            Err(err) => return Err(DestroyError::Store(err.to_string())),
        }
    }
    let now = app.clock.now();
    if crate::keysync::reconcile_now(app, now, crate::keysync::WriterLock::TryOnly)?.is_none() {
        return Ok(Destroy::NotYet("the writer lock is busy"));
    }
    match read_key(app, pk)? {
        Some(key) if !key.is_destroyed() => {
            app.signer.request_sync();
            Ok(Destroy::NotYet(
                "the key reconcile has not destroyed it yet",
            ))
        }
        _ => {
            tracing::info!(pk = %pk.to_hex(), "withdrawn installation's key destroyed");
            Ok(Destroy::Done)
        }
    }
}

/// Reads `pk`'s row under `Core`.
fn read_key(app: &App, pk: DidNostr) -> Result<Option<store::AppKey>, DestroyError> {
    app.core()
        .store
        .app_key(pk)
        .map_err(|e| DestroyError::Store(e.to_string()))
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{ApplicationId, InstallationId, NostrSecretKey};
    use stratum_work_wire::lease::LeaseId;

    use std::time::Duration;

    use super::{enqueue, next_retry_delay, Step, Work, MAX_RETRY_INTERVAL, RETRY_INTERVAL};
    use crate::work::wake::WakeCause;

    fn owner() -> stratum_node_core::DidNostr {
        NostrSecretKey::from_hex(&"01".repeat(32))
            .expect("fixed test key")
            .public()
    }

    #[test]
    fn the_retry_wait_doubles_to_a_ceiling() {
        let mut wait = None;
        let mut seen = Vec::new();
        for _ in 0..6 {
            let next = next_retry_delay(wait);
            seen.push(next.as_secs());
            wait = Some(next);
        }
        assert_eq!(seen, [5, 10, 20, 40, 60, 60]);
        assert_eq!(next_retry_delay(None), RETRY_INTERVAL);
        assert_eq!(
            next_retry_delay(Some(MAX_RETRY_INTERVAL)),
            MAX_RETRY_INTERVAL
        );
        assert_eq!(
            next_retry_delay(Some(Duration::MAX)),
            MAX_RETRY_INTERVAL,
            "no overflow"
        );
    }

    #[test]
    fn jobs_wakes_are_not_enforcement_work() {
        assert!(Work::from_cause(&WakeCause::Jobs).is_none());
    }

    #[test]
    fn the_same_work_is_queued_once_whatever_its_progress() {
        let mut queue = Vec::new();
        enqueue(
            &mut queue,
            Work::from_cause(&WakeCause::Suspension {
                owner: owner(),
                suspension: 3,
            })
            .expect("work"),
        );
        enqueue(
            &mut queue,
            Work::Suspension {
                owner: owner(),
                suspension: 3,
                windows_closed: true,
            },
        );
        enqueue(
            &mut queue,
            Work::from_cause(&WakeCause::Suspension {
                owner: owner(),
                suspension: 4,
            })
            .expect("work"),
        );
        enqueue(
            &mut queue,
            Work::from_cause(&WakeCause::Application(ApplicationId::from_bytes([1; 16])))
                .expect("work"),
        );
        enqueue(
            &mut queue,
            Work::from_cause(&WakeCause::Installation {
                installation: InstallationId::from_bytes([2; 16]),
                owner: owner(),
            })
            .expect("work"),
        );
        enqueue(
            &mut queue,
            Work::from_cause(&WakeCause::Lease {
                lease: LeaseId::from_bytes([3; 16]),
                owner: owner(),
            })
            .expect("work"),
        );
        assert_eq!(queue.len(), 5);
    }

    #[test]
    fn a_step_is_done_only_when_both_are() {
        assert_eq!(Step::Done.and(Step::Done), Step::Done);
        assert_eq!(Step::Done.and(Step::Retry), Step::Retry);
        assert_eq!(Step::Retry.and(Step::Done), Step::Retry);
    }
}
