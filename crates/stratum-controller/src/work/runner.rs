//! Runner bookkeeping: the runner's node DID check, the in-memory facts the
//! scheduler, the launches and the reconcile share, and small helpers for
//! runner and store calls. The socket handle itself is
//! [`RunnerHandle`] (`App::runner`).
//!
//! # Shared facts
//!
//! [`WorkState`] holds, for one server start and in memory only:
//!
//! - the leases whose launch is in flight in this process. Their secret
//!   lives only in the launch task. The reconcile leaves them alone; any
//!   other `claimed` lease was claimed by a process that is gone, or by a
//!   launch that gave up, and is judged as a lost claim;
//! - the earlier leases shown settled: container shown stopped and window
//!   closed. E3b.19 makes a job's next attempt wait for both, on top of the
//!   store's backoff, and Step 4f makes the installation's next job wait
//!   for them too;
//! - the leases this process claimed. Only this process sends a create for
//!   one of them, and it records every create whose outcome it does not
//!   know, so a runner list can show such a lease's container stopped or
//!   absent without the 30 s after the start that a lease claimed by an
//!   earlier process needs.
//!
//! It is a field of the server's state (`AppInner::work_state`), made at
//! each start, so a restart never inherits it.
//!
//! # Runner answers
//!
//! An unreachable runner, a 5xx answer (`daemon_unavailable`,
//! `daemon_error`, `internal`) or an interrupted call leaves a call's
//! outcome **unknown** ([`outcome_unknown`]); it is never evidence that a
//! container is stopped or was not created.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use stratum_node_core::{DidNostr, UnixTime};
use stratum_store::{ExpiryCause, Store};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{codes, ClientError, Info, RunnerClient, Stopped};

use super::parts::STOP_TIMEOUT;
use super::wake::WakeCause;
use crate::runner_client::{RunnerError, RunnerHandle};
use crate::server::App;

#[derive(Debug, Default)]
struct Facts {
    launching: HashSet<LeaseId>,
    claimed: HashSet<LeaseId>,
    settled: HashSet<LeaseId>,
}

/// The work engine's in-memory facts for one server start.
#[derive(Debug, Default)]
pub(crate) struct WorkState {
    facts: Mutex<Facts>,
}

impl WorkState {
    fn facts(&self) -> std::sync::MutexGuard<'_, Facts> {
        self.facts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Marks `lease` as launching in this process. Called before its claim
    /// is committed, so no reconcile can see the claim without the mark.
    pub(crate) fn begin_launch(&self, lease: LeaseId) {
        let mut facts = self.facts();
        facts.launching.insert(lease);
        facts.claimed.insert(lease);
    }

    /// Whether this process claimed `lease` (or tried to): no earlier
    /// process can have sent a create for it.
    pub(crate) fn claimed_here(&self, lease: &LeaseId) -> bool {
        self.facts().claimed.contains(lease)
    }

    /// The launch of `lease` is over (started, abandoned or refused).
    pub(crate) fn end_launch(&self, lease: &LeaseId) {
        self.facts().launching.remove(lease);
    }

    /// Whether `lease`'s launch is in flight in this process.
    pub(crate) fn is_launching(&self, lease: &LeaseId) -> bool {
        self.facts().launching.contains(lease)
    }

    /// Records that `lease`'s container was shown stopped and its window
    /// closed.
    pub(crate) fn mark_settled(&self, lease: LeaseId) {
        self.facts().settled.insert(lease);
    }

    /// Whether `lease` is settled (see [`mark_settled`](Self::mark_settled)).
    pub(crate) fn is_settled(&self, lease: &LeaseId) -> bool {
        self.facts().settled.contains(lease)
    }
}

/// The work state of `app`'s server start.
pub(crate) fn state(app: &App) -> Arc<WorkState> {
    Arc::clone(&app.work_state)
}

/// Whether a failed runner call leaves its outcome unknown: unreachable,
/// interrupted, or a 5xx answer (`daemon_unavailable`, `daemon_error`,
/// `internal`). Only a 4xx refusal is a known outcome.
pub(crate) fn outcome_unknown(err: &RunnerError) -> bool {
    match err {
        RunnerError::Client(
            ClientError::Refused { status, code, .. } | ClientError::Blocked { status, code, .. },
        ) => *status >= 500 || code == codes::DAEMON_UNAVAILABLE || code == codes::DAEMON_ERROR,
        _ => true,
    }
}

/// Why the runner may not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeCheck {
    /// The runner did not answer `/v1/info`.
    Unreachable,
    /// The runner answers for another node: it is never used.
    OtherNode,
}

/// Checks that the runner answers for this node (plan §2.3). A runner for
/// another node is refused and reported in the log (and by `/readyz`).
/// Returns the answer, whose slots are recorded in `App::slots` (every
/// `info` the controller reads for its own node updates that view).
///
/// # Errors
///
/// [`NodeCheck`] when the runner is unreachable or another node's.
pub(crate) async fn check_node(app: &App, runner: &RunnerHandle) -> Result<Info, NodeCheck> {
    match runner.info().await {
        Ok(info) if info.node == app.node_did => {
            app.slots().update(&info);
            Ok(info)
        }
        Ok(info) => {
            tracing::error!(
                runner_node = %info.node,
                node = %app.node_did,
                "the runner answers for another node; it is not used"
            );
            Err(NodeCheck::OtherNode)
        }
        Err(err) => {
            tracing::warn!(error = %err, "the runner did not answer");
            Err(NodeCheck::Unreachable)
        }
    }
}

/// Stops `lease`'s container with a client whose timeout is
/// [`STOP_TIMEOUT`] (30 s): a stop takes up to 10 s of grace plus the kill,
/// so the handle's 10 s default would regularly time out.
///
/// # Errors
///
/// [`RunnerError`] when the call fails.
pub(crate) async fn stop(runner: &RunnerHandle, lease: LeaseId) -> Result<Stopped, RunnerError> {
    let socket = runner.socket().to_path_buf();
    match tokio::task::spawn_blocking(move || {
        RunnerClient::new(socket)
            .with_timeout(STOP_TIMEOUT)
            .stop(&lease)
    })
    .await
    {
        Ok(result) => result.map_err(RunnerError::Client),
        Err(_) => Err(RunnerError::Interrupted),
    }
}

/// Runs `f` on a blocking thread with the store (under `Core`, taken there
/// and released before returning) and the wall time read once. `None` when
/// the blocking task did not complete.
pub(crate) async fn with_store<T, F>(app: &App, f: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce(&mut Store, UnixTime) -> T + Send + 'static,
{
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let now = app.clock.now();
        let mut core = app.core();
        f(&mut core.store, now)
    })
    .await
    .ok()
}

/// Closes `lease`'s signing window on `pk` through the signer bridge.
/// Closing a window that is not open succeeds. Returns whether the signer
/// answered.
pub(crate) async fn close_window(app: &App, pk: DidNostr, lease: LeaseId) -> bool {
    let app = app.clone();
    let signer_lease = crate::convert::signer_lease(&lease);
    tokio::task::spawn_blocking(move || app.signer.close_window(&pk, signer_lease))
        .await
        .is_ok_and(|answer| match answer {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!(lease = %lease, error = %err, "closing a signing window failed");
                false
            }
        })
}

/// Announces a lease that stopped being current: forgets its listing,
/// publishes a lease view revision and wakes the workers with
/// `WakeCause::Lease` (the enforcement worker closes its window and stops
/// its container).
pub(crate) fn lease_left(app: &App, lease: LeaseId, owner: DidNostr) {
    let view = app.proxy_view();
    view.forget_listing(&lease);
    view.nudge();
    app.work().wake(&WakeCause::Lease { lease, owner });
}

/// Expires `lease` for `cause` and announces it. Returns whether the
/// store expired it; a lease no longer current is left as it is.
pub(crate) async fn expire(app: &App, lease: LeaseId, owner: DidNostr, cause: ExpiryCause) -> bool {
    expire_with_exit_code(app, lease, owner, cause, None).await
}

/// [`expire`], storing `exit_code` (the code the runner read for the
/// lease's exited container) in the same transaction.
pub(crate) async fn expire_with_exit_code(
    app: &App,
    lease: LeaseId,
    owner: DidNostr,
    cause: ExpiryCause,
    exit_code: Option<i64>,
) -> bool {
    let hex = lease.to_hex();
    match with_store(app, move |store, now| {
        store.expire_lease_with_exit_code(&hex, cause, exit_code, now)
    })
    .await
    {
        Some(Ok(_)) => {
            tracing::info!(lease = %lease, cause = ?cause, ?exit_code, "a lease expired");
            lease_left(app, lease, owner);
            true
        }
        Some(Err(err)) => {
            tracing::debug!(lease = %lease, error = %err, "an expiry did nothing");
            false
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use stratum_work_wire::runner::ClientError;

    use super::outcome_unknown;
    use crate::runner_client::RunnerError;

    fn refused(status: u16, code: &str) -> RunnerError {
        RunnerError::Client(ClientError::Refused {
            status,
            code: code.to_owned(),
            message: String::new(),
            field: None,
        })
    }

    #[test]
    fn e3b_23_an_unreachable_runner_or_a_daemon_failure_leaves_the_outcome_unknown() {
        assert!(outcome_unknown(&RunnerError::Interrupted));
        assert!(outcome_unknown(&RunnerError::Client(ClientError::Protocol)));
        assert!(outcome_unknown(&RunnerError::Client(ClientError::Io(
            std::io::Error::other("down")
        ))));
        assert!(outcome_unknown(&refused(503, "daemon_unavailable")));
        assert!(outcome_unknown(&refused(502, "daemon_error")));
        assert!(outcome_unknown(&refused(500, "internal")));
        assert!(!outcome_unknown(&refused(409, "create_expired")));
        assert!(!outcome_unknown(&refused(409, "image_absent")));
        assert!(!outcome_unknown(&refused(400, "bad_request")));
        assert!(
            !outcome_unknown(&RunnerError::Client(ClientError::Blocked {
                status: 409,
                code: "workspace_wipe_incomplete".to_owned(),
                message: String::new(),
                blocked: Vec::new(),
            })),
            "a blocked wipe is a known refusal"
        );
    }
}
