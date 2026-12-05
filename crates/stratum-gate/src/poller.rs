//! The directory client (E2.14 and "Controller sockets"): a long poll on
//! `gate.sock` that keeps the member directory current and reports whether
//! the gate is drained and tainted.
//!
//! Each request names the gate's boot identifier, the epoch and revision it
//! has applied (absent on the first), `drained`, `tainted` and `wait`. The
//! controller answers at once when the epoch is not its own or its revision
//! is newer, otherwise when the directory changes or the wait ends. Every
//! applied answer renews the lease, which runs from the moment the poll it
//! answers was sent, on the monotonic clock. One deadline,
//! [`POLL_DEADLINE`], covers the whole poll: connect, send, response head
//! and body; a poll that misses it is abandoned and its answer, if any,
//! never applied. When what the gate would report changes while a
//! request is parked, that request is dropped and a new one sent at once, so
//! a backup waiting for `drained` learns of it without waiting out the poll.
//! When the controller is away the client reconnects with a doubling backoff.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

use crate::directory::{Directory, Report};
use crate::upstream::{exchange, read_whole, Outgoing, Target, UpstreamError};
use crate::Shared;

/// The `wait` the gate asks for, in seconds: 30, the most the contract
/// allows.
pub const POLL_WAIT_SECS: u64 = 30;

/// How much longer than `wait` the gate waits for an answer before it treats
/// the controller as away.
const POLL_GRACE: Duration = Duration::from_secs(15);

/// The one deadline for a whole long poll, head and body: the 30 s `wait`
/// plus 15 s. The gate's directory poll uses it, and so does the pod
/// proxy's lease-view poll (re-exported as
/// [`wire::POLL_DEADLINE`](crate::wire::POLL_DEADLINE)).
pub const POLL_DEADLINE: Duration = Duration::from_secs(POLL_WAIT_SECS + 15);

// The two definitions agree.
const _: () = assert!(
    POLL_DEADLINE.as_secs() == POLL_WAIT_SECS + POLL_GRACE.as_secs(),
    "the poll deadline is the wait plus the grace"
);

/// How often the client re-reads its report while a request is parked, to
/// notice the taint window ending (a change of time, not of state).
const REPORT_TICK: Duration = Duration::from_millis(250);

/// First reconnection delay.
const INITIAL_BACKOFF: Duration = Duration::from_millis(100);

/// Largest directory answer read: 8 MiB.
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

fn query(shared: &Shared, report: Report) -> String {
    let mut q = format!(
        "gate={}&wait={POLL_WAIT_SECS}&drained={}&tainted={}",
        shared.boot_id, report.drained, report.tainted
    );
    if let Some((epoch, rev)) = shared.state.applied() {
        let _ = write!(q, "&epoch={epoch}&after={rev}");
    }
    q
}

/// One poll: connect, send, read the head and the whole body, all within
/// one deadline.
async fn poll_once(shared: &Shared, query: &str) -> Result<Vec<u8>, UpstreamError> {
    let request = Outgoing {
        method: "GET".to_owned(),
        target: format!("/internal/v1/directory?{query}"),
        headers: Vec::new(),
        host: "localhost".to_owned(),
        body: Vec::new(),
    };
    let deadline = shared.timeouts.poll;
    let target = Target::Unix(shared.gate_sock.clone());
    let whole = async {
        let answer = exchange(&target, &request, deadline).await?;
        read_whole(answer, MAX_ANSWER_BYTES, deadline).await
    };
    let (status, body) = tokio::time::timeout(deadline, whole)
        .await
        .map_err(|_| UpstreamError::Timeout)??;
    if status == 200 {
        Ok(body)
    } else {
        Err(UpstreamError::Protocol)
    }
}

/// Resolves when the report differs from `sent`.
async fn report_changes(shared: &Shared, rx: &mut watch::Receiver<u64>, sent: Report) {
    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    tokio::time::sleep(REPORT_TICK).await;
                }
            }
            () = tokio::time::sleep(REPORT_TICK) => {}
        }
        if shared.state.report(shared.clock.now()) != sent {
            return;
        }
    }
}

/// Runs the directory client until the task is aborted.
pub(crate) async fn run(shared: Arc<Shared>) {
    let mut rx = shared.state.subscribe();
    let mut backoff = INITIAL_BACKOFF;
    let mut healthy = true;
    loop {
        let report = shared.state.report(shared.clock.now());
        let q = query(&shared, report);
        rx.mark_unchanged();
        // Read before anything is sent, so the lease can only be shorter
        // than 300 s after the controller's answer, never longer.
        let sent = shared.clock.monotonic();
        let outcome = tokio::select! {
            result = poll_once(&shared, &q) => Some(result),
            () = report_changes(&shared, &mut rx, report) => None,
        };
        let failure = match outcome {
            None => continue,
            Some(Ok(body)) => match Directory::parse(&body) {
                Ok(directory) => {
                    shared.state.apply(directory, sent);
                    None
                }
                Err(err) => Some(err.to_string()),
            },
            Some(Err(err)) => Some(format!("{err:?}").to_lowercase()),
        };
        match failure {
            None => {
                if !healthy {
                    tracing::info!("directory client reconnected to the controller");
                }
                healthy = true;
                backoff = INITIAL_BACKOFF;
            }
            Some(reason) => {
                if healthy {
                    tracing::warn!(%reason, "directory request failed; retrying with backoff");
                }
                healthy = false;
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(shared.reconnect_max);
            }
        }
    }
}
