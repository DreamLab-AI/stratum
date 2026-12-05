//! The container reconcile and the exit poll.
//!
//! A pass runs at start, on a wake (`App::work.reconcile`), every 2 s while
//! any lease is current (the exit poll, plan Q9) and at least every 30 s
//! (the reconcile). Each pass:
//!
//! 1. expires every current lease past its deadline (`lease.expired`, the
//!    job back to `pending` or `failed` in the same transaction), whether
//!    or not the runner answers;
//! 2. checks that the runner answers for this node; a runner for another
//!    node, or one that does not answer, is never acted on;
//! 3. reads the current leases, **then** lists every container of the node
//!    (`GET /v1/containers`, no owner). A lease `started` before the list
//!    began has its container in the list unless it is gone;
//! 4. owner by owner, holding that owner's lock while it acts:
//!    - a container whose lease is not current is stopped (30 s timeout)
//!      and removed;
//!    - a `started` lease whose container exited ends without a result
//!      (exit code recorded; the job backs off or fails), and the container
//!      is removed once its code is read; one whose container is absent
//!      ends as an attempt without a result;
//!    - a `claimed` lease this process is not launching is a **lost
//!      claim** (claimed by a previous process, whose secret is gone, or a
//!      launch whose create's outcome was unknown). It is judged by
//!      [`judge_lost_claim`]: listed with a start, it expires counting the
//!      attempt once (`ClaimLost { container_started: true }`, one
//!      transaction) and the container is stopped; listed created and never
//!      started, it expires without counting; absent, it expires without
//!      counting only once the list began 30 s after this process started
//!      and after the `not_after` of an unknown create of it, because a
//!      create sent earlier could still land (rule 3).
//!
//! The first pass after a start also reopens the signing window of every
//! `started` lease (a restart resumes from the last recorded step): the
//! signer keeps windows across a controller restart, but not across its
//! own, and the bridge only reopens windows it remembers.
//!
//! Every lease this ends or expires is announced to the proxy view and
//! woken as `WakeCause::Lease`, so the enforcement worker closes its window.
//! An unreachable runner, or a failed call, is never evidence that a
//! container stopped: nothing is concluded from it.

use std::collections::HashMap;
use std::time::Duration;

use stratum_node_core::DidNostr;
use stratum_store::{ExpiryCause, JobError, Lease, LeaseState};
use stratum_work_wire::lease::{LeaseId, MonoNanos, NOT_AFTER_MARGIN};
use stratum_work_wire::runner::{ContainerEntry, ContainerState};

use super::owners::OwnerGuard;
use super::runner::{self as work_runner, check_node, expire, lease_left, with_store};
use crate::runner_client::RunnerHandle;
use crate::server::App;

/// How often the exit poll runs while any lease is current.
const EXIT_POLL: Duration = Duration::from_secs(2);

/// The longest interval between two reconcile passes.
const RECONCILE: Duration = Duration::from_secs(30);

/// What to do with a `claimed` lease no launch of this process holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LostClaim {
    /// The list cannot yet show what happened; look again later.
    Wait,
    /// Expire the lease; `counted` when its container started.
    Expire {
        /// Whether the attempt counts.
        counted: bool,
    },
}

/// Judges a lost claim from one list (see the module documentation).
/// `entry` is the lease's container in a list that began at `list_began`;
/// `process_started` is this process's start; `unknown_not_after` is the
/// `not_after` of an unknown create of this lease still recorded.
pub(crate) fn judge_lost_claim(
    entry: Option<&ContainerEntry>,
    list_began: MonoNanos,
    process_started: MonoNanos,
    unknown_not_after: Option<MonoNanos>,
) -> LostClaim {
    match entry {
        Some(entry)
            if entry.started_at.is_some()
                || matches!(
                    entry.state,
                    ContainerState::Running | ContainerState::Exited
                ) =>
        {
            LostClaim::Expire { counted: true }
        }
        Some(_) => LostClaim::Expire { counted: false },
        None => {
            let after_start = process_started
                .saturating_add(NOT_AFTER_MARGIN)
                .has_passed(list_began);
            let after_create = unknown_not_after.is_none_or(|limit| limit.has_passed(list_began));
            if after_start && after_create {
                LostClaim::Expire { counted: false }
            } else {
                LostClaim::Wait
            }
        }
    }
}

/// Runs the worker until shutdown. Spawned once at server start, on every
/// node; returns at once when the node has no runner configured
/// ([`App::runner`] is `None`).
pub(crate) async fn run(app: App) {
    let Some(runner) = app.runner().cloned() else {
        return;
    };
    let mut shutdown = app.shutdown.subscribe();
    let mut windows_reopened = false;
    let mut last_pass: Option<tokio::time::Instant> = None;
    let mut woken = true;
    loop {
        let _ = app.work().reconcile.take();
        let due = last_pass.is_none_or(|at| at.elapsed() >= RECONCILE);
        if (woken || due || any_current(&app).await)
            && pass(&app, &runner, &mut windows_reopened).await
        {
            last_pass = Some(tokio::time::Instant::now());
        }
        tokio::select! {
            () = app.work().reconcile.woken() => woken = true,
            () = tokio::time::sleep(EXIT_POLL) => woken = false,
            _ = shutdown.wait_for(|stopping| *stopping) => return,
        }
    }
}

/// Whether any lease is current.
async fn any_current(app: &App) -> bool {
    with_store(app, |store, _| store.current_lease_count())
        .await
        .and_then(Result::ok)
        .is_some_and(|count| count > 0)
}

/// One pass. `true` when the runner's list was read and acted on.
async fn pass(app: &App, runner: &RunnerHandle, windows_reopened: &mut bool) -> bool {
    // Expiry is a store transition at the deadline: it needs no runner.
    expire_past_deadline(app).await;
    if check_node(app, runner).await.is_err() {
        return false;
    }
    if !*windows_reopened {
        *windows_reopened = reopen_windows(app).await;
    }
    let Some(Ok(snapshot)) = with_store(app, |store, _| store.current_leases()).await else {
        return false;
    };
    let list_began = MonoNanos::now();
    let list = match runner.containers(None).await {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(error = %err, "the runner's list failed; nothing is concluded");
            return false;
        }
    };
    let mut leases: HashMap<DidNostr, Vec<Lease>> = HashMap::new();
    for lease in snapshot {
        leases.entry(lease.owner()).or_default().push(lease);
    }
    let mut containers: HashMap<DidNostr, Vec<ContainerEntry>> = HashMap::new();
    for entry in list.containers {
        containers.entry(entry.owner).or_default().push(entry);
    }
    let mut owners: Vec<DidNostr> = leases.keys().chain(containers.keys()).copied().collect();
    owners.sort_by_key(|did| *did.as_bytes());
    owners.dedup();
    for owner in owners {
        let mut guard = app.owners().lock(owner).await;
        let owned_leases = leases.remove(&owner).unwrap_or_default();
        let owned_containers = containers.remove(&owner).unwrap_or_default();
        act_on_owner(
            app,
            runner,
            &mut guard,
            &owned_leases,
            &owned_containers,
            list_began,
        )
        .await;
    }
    true
}

/// Expires every current lease past its deadline, under its owner's lock.
async fn expire_past_deadline(app: &App) {
    let Some(Ok(past)) = with_store(app, |store, now| store.leases_past_deadline(now)).await else {
        return;
    };
    for lease in past {
        let Ok(id) = crate::convert::lease_id(lease.id()) else {
            continue;
        };
        let owner = lease.owner();
        let guard = app.owners().lock(owner).await;
        expire(app, id, owner, ExpiryCause::Deadline).await;
        drop(guard);
    }
}

/// Reopens the window of every `started` lease through the bridge, which
/// then remembers it, each under its owner's lock after reading the lease
/// again. `true` when every open was answered.
async fn reopen_windows(app: &App) -> bool {
    let Some(Ok(view)) = with_store(app, |store, now| {
        store.lease_view(now).map(|entries| {
            entries
                .into_iter()
                .filter(|e| e.lease.state() == LeaseState::Started)
                .map(|e| {
                    (
                        e.lease.id().to_owned(),
                        e.lease.owner(),
                        e.app_pk,
                        e.lease.deadline(),
                    )
                })
                .collect::<Vec<_>>()
        })
    })
    .await
    else {
        return false;
    };
    let mut all = true;
    for (hex, owner, pk, deadline) in view {
        let Ok(lease) = crate::convert::lease_id(&hex) else {
            continue;
        };
        // Under the owner lock, the lease read again: a revocation moves
        // it out of `started` in the revoking transaction, and a window
        // never opens for a lease that is no longer `started`.
        let guard = app.owners().lock(owner).await;
        let reread = hex.clone();
        let still = with_store(app, move |store, _| store.lease(&reread))
            .await
            .and_then(Result::ok)
            .flatten()
            .is_some_and(|l| l.state() == LeaseState::Started);
        if !still {
            continue;
        }
        let bridge = app.clone();
        let signer_lease = crate::convert::signer_lease(&lease);
        let opened = tokio::task::spawn_blocking(move || {
            bridge
                .signer
                .open_window(&pk, signer_lease, deadline.as_secs())
        })
        .await;
        drop(guard);
        if !matches!(opened, Ok(Ok(_))) {
            tracing::warn!(lease = %lease, "reopening a started lease's window failed");
            all = false;
        }
    }
    all
}

/// Acts on one owner's leases and containers from one list, holding the
/// owner's lock.
async fn act_on_owner(
    app: &App,
    runner: &RunnerHandle,
    guard: &mut OwnerGuard,
    leases: &[Lease],
    containers: &[ContainerEntry],
    list_began: MonoNanos,
) {
    let work = work_runner::state(app);
    for entry in containers {
        guard.resolve_create(&entry.lease);
    }
    for entry in containers {
        if work.is_launching(&entry.lease) {
            continue;
        }
        let hex = entry.lease.to_hex();
        let Some(Ok(row)) = with_store(app, move |store, _| store.lease(&hex)).await else {
            continue;
        };
        match row.as_ref().map(Lease::state) {
            Some(LeaseState::Started) => {
                if entry.state == ContainerState::Exited {
                    end_started(app, entry.lease, entry.owner, entry.exit_code).await;
                    remove(runner, entry.lease).await;
                }
            }
            Some(LeaseState::Claimed) => {
                let unknown = unknown_not_after(guard, &entry.lease);
                let judged =
                    judge_lost_claim(Some(entry), list_began, app.owners().started(), unknown);
                if let LostClaim::Expire { counted } = judged {
                    expire(
                        app,
                        entry.lease,
                        entry.owner,
                        ExpiryCause::ClaimLost {
                            container_started: counted,
                        },
                    )
                    .await;
                    stop_and_remove(runner, entry).await;
                }
            }
            _ => stop_and_remove(runner, entry).await,
        }
    }
    for lease in leases {
        let Ok(id) = crate::convert::lease_id(lease.id()) else {
            continue;
        };
        if containers.iter().any(|c| c.lease == id) || work.is_launching(&id) {
            continue;
        }
        match lease.state() {
            LeaseState::Started => end_started(app, id, lease.owner(), None).await,
            LeaseState::Claimed => {
                let unknown = unknown_not_after(guard, &id);
                let judged = judge_lost_claim(None, list_began, app.owners().started(), unknown);
                if let LostClaim::Expire { counted } = judged {
                    expire(
                        app,
                        id,
                        lease.owner(),
                        ExpiryCause::ClaimLost {
                            container_started: counted,
                        },
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

/// The `not_after` of an unknown create of `lease`, if one is recorded.
fn unknown_not_after(guard: &OwnerGuard, lease: &LeaseId) -> Option<MonoNanos> {
    guard
        .unknown_creates()
        .iter()
        .find(|c| c.lease == *lease)
        .map(|c| c.not_after)
}

/// Ends a `started` lease whose container exited (or is gone) without a
/// result. A lease that is no longer `started` (a result arrived) is left.
async fn end_started(app: &App, lease: LeaseId, owner: DidNostr, exit_code: Option<i64>) {
    let hex = lease.to_hex();
    let ended = with_store(app, move |store, now| {
        store.end_lease_without_result(&hex, exit_code, now)
    })
    .await;
    match ended {
        Some(Ok(_)) => lease_left(app, lease, owner),
        Some(Err(err))
            if !matches!(
                err,
                JobError::LeaseNotCurrent { .. } | JobError::JobNotRunning { .. }
            ) =>
        {
            tracing::warn!(lease = %lease, error = %err, "ending a lease failed");
        }
        _ => {}
    }
}

/// Stops a container whose lease is not current, then removes it once it
/// is shown stopped.
async fn stop_and_remove(runner: &RunnerHandle, entry: &ContainerEntry) {
    if entry.state.may_run() {
        match work_runner::stop(runner, entry.lease).await {
            Ok(stopped) if !stopped.state.may_run() => {}
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(lease = %entry.lease, error = %err, "stopping a container failed");
                return;
            }
        }
    }
    remove(runner, entry.lease).await;
}

/// Removes a stopped container; a failure is left for the next pass.
async fn remove(runner: &RunnerHandle, lease: LeaseId) {
    if let Err(err) = runner.remove(lease).await {
        tracing::debug!(lease = %lease, error = %err, "removing a container failed");
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{InstallationId, NostrSecretKey, UnixTime};
    use stratum_work_wire::lease::{LeaseId, MonoNanos};
    use stratum_work_wire::runner::{ContainerEntry, ContainerState};

    use super::{judge_lost_claim, LostClaim};

    const SEC: u64 = 1_000_000_000;

    fn entry(state: ContainerState, started_at: Option<UnixTime>) -> ContainerEntry {
        ContainerEntry {
            lease: LeaseId::from_bytes([1; 16]),
            owner: NostrSecretKey::from_hex(&"22".repeat(32))
                .expect("key")
                .public(),
            generation: 1,
            installation: InstallationId::from_bytes([2; 16]),
            state,
            started_at,
            exit_code: None,
            slot: None,
        }
    }

    fn mono(secs: u64) -> MonoNanos {
        MonoNanos::new(secs * SEC)
    }

    #[test]
    fn e3b_18_a_lost_claim_whose_container_started_counts_at_once() {
        let started = Some(UnixTime::from_secs(5));
        for (state, started_at) in [
            (ContainerState::Running, started),
            (ContainerState::Exited, started),
            (ContainerState::Exited, None),
        ] {
            assert_eq!(
                judge_lost_claim(Some(&entry(state, started_at)), mono(101), mono(100), None),
                LostClaim::Expire { counted: true },
                "{state:?} listed right after the start"
            );
        }
    }

    #[test]
    fn e3b_18_a_lost_claim_created_and_never_started_expires_uncounted() {
        assert_eq!(
            judge_lost_claim(
                Some(&entry(ContainerState::Created, None)),
                mono(101),
                mono(100),
                None
            ),
            LostClaim::Expire { counted: false }
        );
    }

    #[test]
    fn e3b_18_an_absent_lost_claim_waits_for_30_s_after_the_start_and_its_not_after() {
        assert_eq!(
            judge_lost_claim(None, mono(129), mono(100), None),
            LostClaim::Wait,
            "a create of the previous process may still land"
        );
        assert_eq!(
            judge_lost_claim(None, mono(131), mono(100), None),
            LostClaim::Expire { counted: false }
        );
        assert_eq!(
            judge_lost_claim(None, mono(131), mono(100), Some(mono(140))),
            LostClaim::Wait,
            "an unknown create of this process may still land"
        );
        assert_eq!(
            judge_lost_claim(None, mono(141), mono(100), Some(mono(140))),
            LostClaim::Expire { counted: false }
        );
    }
}
