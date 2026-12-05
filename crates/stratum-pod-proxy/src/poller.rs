//! The lease-view client: a long poll on the controller's `proxy.sock`.
//!
//! Each poll names this process's boot identifier, the epoch and revision
//! it has applied *and whose sockets it has bound* (absent until then),
//! the wait, and the cumulative `pod_auth_refused` count. The monotonic
//! reading is taken before anything is sent, and an applied answer renews
//! the view's lease to that reading plus `lease_secs` (at most 300 s), so
//! the lease can only end early, never late. One deadline covers the whole
//! poll, connect to the last byte of the body; an answer that misses it is
//! discarded and renews nothing. The same deadline is also checked on the
//! injected clock, so a test's manual clock can make an answer late.
//!
//! After an answer is applied, in this order: every listed lease without a
//! socket gets one; every directory of a lease no longer listed is removed
//! (at the first applied answer of the process, every lease directory not
//! listed); and only if every listed lease now has a socket does the next
//! poll carry the new revision. That poll is how the controller learns the
//! proxy holds the leases it lists. A failure keeps the view (a revocation
//! is applied whatever happens to the sockets), backs off, and retries.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use stratum_gate::wire::{exchange, read_limited, Outgoing, UpstreamError};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{AppliedRevision, LeaseView, LeaseViewQuery, LEASES_PATH};

use crate::sockets;
use crate::view::HeldView;
use crate::Shared;

/// The largest view answer read.
const MAX_VIEW_BYTES: usize = 8 * 1024 * 1024;

/// The first reconnect backoff; it doubles up to the configured maximum.
const INITIAL_BACKOFF: Duration = Duration::from_millis(100);

/// Why a poll produced no applicable answer. Fixed text only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum PollError {
    #[error("the controller could not be reached")]
    Connect,
    #[error("the poll missed its deadline")]
    Deadline,
    #[error("the controller's answer was malformed")]
    Protocol,
    #[error("the connection to the controller failed")]
    Io,
    #[error("the controller refused the poll")]
    Refused,
    #[error("the answer arrived after the poll deadline and was discarded")]
    Late,
    #[error("a lease socket could not be bound")]
    Bind,
}

impl From<UpstreamError> for PollError {
    fn from(err: UpstreamError) -> Self {
        match err {
            UpstreamError::Connect => Self::Connect,
            UpstreamError::Timeout => Self::Deadline,
            UpstreamError::Io => Self::Io,
            _ => Self::Protocol,
        }
    }
}

/// One poll: connect, send, read the head and the whole body, all within
/// one deadline from `sent`.
async fn poll_once(shared: &Shared, query: &str, sent: Duration) -> Result<LeaseView, PollError> {
    let request = Outgoing {
        method: "GET".to_owned(),
        target: format!("{LEASES_PATH}?{query}"),
        headers: Vec::new(),
        host: "localhost".to_owned(),
        body: Vec::new(),
    };
    let deadline = shared.timeouts.poll_deadline;
    let whole = async {
        let answer = exchange(&shared.controller, &request, deadline).await?;
        let status = answer.head.status;
        let body = read_limited(answer, MAX_VIEW_BYTES, deadline).await?;
        Ok::<_, UpstreamError>((status, body))
    };
    let (status, body) = tokio::time::timeout(deadline, whole)
        .await
        .map_err(|_| PollError::Deadline)??;
    if shared.clock.monotonic().saturating_sub(sent) > deadline {
        return Err(PollError::Late);
    }
    if status != 200 {
        return Err(PollError::Refused);
    }
    let body = body.ok_or(PollError::Protocol)?;
    serde_json::from_slice(&body).map_err(|_| PollError::Protocol)
}

/// Which lease directories a reconcile removes besides those of leases
/// this process bound and the view no longer lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sweep {
    /// The first applied answer of the process: also every lease directory
    /// present that the view does not list (left by an earlier process).
    Present,
    /// Later answers: only the leases this process bound.
    Bound,
}

/// Binds every listed lease that has no socket, then removes the
/// directories of leases no longer listed. Returns whether every listed
/// lease has a live socket.
fn reconcile(shared: &Arc<Shared>, view: &HeldView, sweep: Sweep) -> bool {
    let listed: HashSet<LeaseId> = view.leases.keys().copied().collect();
    let mut complete = true;
    let mut bound = shared.sockets();
    for lease in &listed {
        if bound.get(lease).is_some_and(|task| !task.is_finished()) {
            continue;
        }
        match sockets::bind_lease(&shared.lease_dir, lease)
            .and_then(tokio::net::UnixListener::from_std)
        {
            Ok(listener) => {
                let task = tokio::spawn(sockets::accept_loop(Arc::clone(shared), *lease, listener));
                bound.insert(*lease, task.abort_handle());
                tracing::info!(lease = %lease, "lease socket bound");
            }
            Err(err) => {
                complete = false;
                tracing::error!(lease = %lease, error = %err, "could not bind a lease socket");
            }
        }
    }
    let mut gone: Vec<LeaseId> = bound
        .keys()
        .filter(|lease| !listed.contains(lease))
        .copied()
        .collect();
    for lease in &gone {
        if let Some(task) = bound.remove(lease) {
            task.abort();
        }
    }
    drop(bound);
    if sweep == Sweep::Present {
        match sockets::lease_dirs(&shared.lease_dir) {
            Ok(present) => gone.extend(present.into_iter().filter(|l| !listed.contains(l))),
            Err(err) => tracing::error!(error = %err, "could not list the lease directory"),
        }
    }
    for lease in gone {
        match sockets::remove_lease(&shared.lease_dir, &lease) {
            Ok(()) => tracing::info!(lease = %lease, "lease directory removed"),
            Err(err) => {
                tracing::error!(lease = %lease, error = %err, "could not remove a lease directory");
            }
        }
    }
    complete
}

/// Runs the lease-view client until the task is aborted.
pub(crate) async fn run(shared: Arc<Shared>) {
    let mut reported: Option<AppliedRevision> = None;
    let mut sweep = Sweep::Present;
    let mut backoff = INITIAL_BACKOFF;
    let mut healthy = true;
    loop {
        let query = LeaseViewQuery {
            proxy: shared.boot,
            applied: reported,
            wait: shared.timeouts.poll_wait_secs,
            pod_auth_refused: shared.pod_auth_refused.load(Ordering::Relaxed),
        }
        .to_query();
        // Read before anything is sent, so the lease can only be shorter
        // than 300 s after the controller's answer, never longer.
        let sent = shared.clock.monotonic();
        let outcome = match poll_once(&shared, &query, sent).await {
            Ok(answer) => match HeldView::from_wire(answer) {
                Ok((view, lease_secs)) => {
                    let applied = AppliedRevision {
                        epoch: view.epoch,
                        rev: view.rev,
                    };
                    let keys = view.leases.values().map(|l| l.app_pk).collect();
                    let leases = view.leases.keys().copied().collect();
                    if shared.view.apply(view, lease_secs, sent) {
                        shared.limiter.retain_keys(&keys);
                        shared.limiter.retain_leases(&leases);
                        let complete = shared
                            .view
                            .held()
                            .is_some_and(|held| reconcile(&shared, &held, sweep));
                        sweep = Sweep::Bound;
                        if complete {
                            reported = Some(applied);
                            Ok(())
                        } else {
                            Err(PollError::Bind)
                        }
                    } else {
                        Ok(())
                    }
                }
                Err(err) => {
                    if healthy {
                        tracing::warn!(reason = %err, "lease view not applied");
                    }
                    Err(PollError::Protocol)
                }
            },
            Err(err) => Err(err),
        };
        match outcome {
            Ok(()) => {
                if !healthy {
                    tracing::info!("lease view client reconnected to the controller");
                }
                healthy = true;
                backoff = INITIAL_BACKOFF;
            }
            Err(err) => {
                if healthy {
                    tracing::warn!(reason = %err, "lease view poll failed; retrying with backoff");
                }
                healthy = false;
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(shared.timeouts.backoff_max);
            }
        }
    }
}
