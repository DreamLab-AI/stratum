//! The poll: once a second the service sends the controller its boot, the
//! leases whose socket it holds and its cumulative usage, and applies the
//! view it is answered with.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::Cidr;
use stratum_work_wire::egress::{
    EgressPoll, EgressView, EGRESS_POLL_PATH, MAX_HELD, MAX_USAGE_ROWS, POLL_SECS,
};
use stratum_work_wire::BootId;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::registry::Egress;
use super::sockets::Sockets;
use super::tunnel::{Connector, Resolver};

/// The largest answer the service reads.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// How long one poll may take.
const POLL_TIMEOUT: Duration = Duration::from_secs(10);

/// What the poller needs.
#[derive(Debug, Clone)]
pub struct PollerConfig {
    /// The controller's `egress.sock`.
    pub controller_socket: PathBuf,
    /// This service's boot identifier.
    pub boot: BootId,
    /// Reads the networks this service is attached to, at each poll; the
    /// binary uses [`read_own_networks`](super::read_own_networks). `None`
    /// is "could not be read", and then the LAN class reaches nothing.
    pub own_networks: fn() -> Option<Vec<Cidr>>,
}

/// What one poll came to.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PollOutcome {
    /// A view was applied.
    Applied,
    /// The controller said a newer service took over: every lease was
    /// closed.
    Replaced,
    /// The controller could not be reached or answered badly; nothing
    /// changed, and the last view's freshness runs on.
    Failed(String),
}

/// Sends one request and returns the status and body.
async fn post(path: &Path, body: &[u8]) -> io::Result<(u16, Vec<u8>)> {
    let mut stream = UnixStream::connect(path).await?;
    let head = format!(
        "POST {EGRESS_POLL_PATH} HTTP/1.1\r\nHost: egress\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    let mut answer = Vec::new();
    let mut limited = (&mut stream).take(
        u64::try_from(MAX_ANSWER_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    limited.read_to_end(&mut answer).await?;
    if answer.len() > MAX_ANSWER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer is too large",
        ));
    }
    let split = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no head in the answer"))?;
    let head = std::str::from_utf8(&answer[..split])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the head is not UTF-8"))?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no status"))?;
    Ok((status, answer[split + 4..].to_vec()))
}

/// One poll: reports, and applies what the controller answers.
pub async fn poll_once<R: Resolver, C: Connector>(
    config: &PollerConfig,
    egress: &Arc<Egress<R, C>>,
    sockets: &Sockets,
) -> PollOutcome {
    let mut held = sockets.held();
    held.truncate(MAX_HELD);
    let mut usage = egress.usage_reports();
    usage.truncate(MAX_USAGE_ROWS);
    let poll = EgressPoll {
        boot: config.boot,
        held,
        usage,
    };
    let Ok(body) = serde_json::to_vec(&poll) else {
        return PollOutcome::Failed("the poll could not be written".to_owned());
    };
    let answered = timeout(POLL_TIMEOUT, post(&config.controller_socket, &body)).await;
    let (status, body) = match answered {
        Ok(Ok(answer)) => answer,
        Ok(Err(err)) => return PollOutcome::Failed(err.to_string()),
        Err(_) => return PollOutcome::Failed("the controller did not answer".to_owned()),
    };
    match status {
        200 => match serde_json::from_slice::<EgressView>(&body) {
            Ok(view) => {
                egress.apply_view(&view);
                // A failed reading replaces the last good one: the LAN class
                // reaches nothing until the next that succeeds.
                egress.set_own_networks_reading((config.own_networks)());
                sockets.sync(egress);
                PollOutcome::Applied
            }
            Err(_) => PollOutcome::Failed("the answer is not an egress view".to_owned()),
        },
        409 => {
            // A newer service has the same socket paths: close ours and
            // leave the bridge alone, so as not to unlink its sockets.
            egress.close_all();
            sockets.forget_all();
            PollOutcome::Replaced
        }
        other => PollOutcome::Failed(format!("the controller answered {other}")),
    }
}

/// Polls until the task is dropped.
pub async fn run_poller<R: Resolver, C: Connector>(
    config: PollerConfig,
    egress: Arc<Egress<R, C>>,
    sockets: Arc<Sockets>,
) {
    let mut last_failure: Option<String> = None;
    loop {
        match poll_once(&config, &egress, &sockets).await {
            PollOutcome::Applied => {
                if last_failure.take().is_some() {
                    tracing::info!("the controller answers again");
                }
            }
            PollOutcome::Replaced => {
                tracing::warn!("a newer egress service has taken over; every lease is closed");
            }
            PollOutcome::Failed(why) => {
                if last_failure.as_deref() != Some(why.as_str()) {
                    tracing::warn!(%why, "the egress poll failed");
                    last_failure = Some(why);
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(POLL_SECS)).await;
    }
}
