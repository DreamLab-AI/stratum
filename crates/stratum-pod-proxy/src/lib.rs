//! The pod proxy: the only path from a job container to a pod.
//!
//! **Unpublished.** This crate is internal to a Stratum node.
//!
//! A job container has no network. Its one way out is the lease socket
//! `/run/stratum/pod.sock`, which this process binds for each lease in its
//! view at `<lease dir>/<lease>/pod.sock`: the directory is created with
//! mode 0750 and the socket is set to 0660 with `chmod` after `bind`, so
//! the process umask never decides who can connect. On each request the
//! proxy:
//!
//! 1. parses the bytes with the gate's strict HTTP/1.1 grammar
//!    ([`stratum_gate::wire`]), because every container is treated as
//!    hostile;
//! 2. checks the lease secret the job presents (`Authorization: Bearer
//!    <64 hex>`) against the hash in the controller's lease view, in
//!    constant time, and only against the lease of the socket it arrived
//!    on;
//! 3. dispatches on the exact target: `POST /_lease/v1/result` goes to the
//!    controller unsigned, under the lease's own bucket ([`RESULT_BURST`]
//!    results, then one every [`RESULT_REFILL_SECS`] s; beyond it 429
//!    before the body is read), with a `resource` over 1024 bytes refused
//!    (400), and with the controller's final answer to a result (its
//!    acknowledgement, or the 409 of a lease that has started) given again
//!    to an identical repeat without asking; `GET`, `HEAD`, `PUT` and
//!    `DELETE` on
//!    `/pods/<owner>/…` are checked against the lease's grant (method,
//!    path, ACL test, body limit), its per-key token buckets, the
//!    concurrency limits and the body budget; anything else is 404, and
//!    any query string is 400;
//! 4. reads the whole body (10 s read stall, 60 s in all), checks the lease
//!    again, and asks the signer's application socket for a NIP-98
//!    `Authorization` as the installation's key; the proxy holds no key;
//! 5. builds a new request (method, path, body, `Content-Type`, `If-Match`,
//!    `If-None-Match`, the canonical authority as `Host`, the signer's
//!    `Authorization`, a generated `Content-Length`), sends it once to the
//!    gate's proxy listener, and relays only `Content-Type`,
//!    `Content-Length`, `ETag`, `Retry-After` and the body. The pod
//!    server's own 401 becomes a retryable 503 `pod_auth_refused` and is
//!    counted.
//!
//! It learns which leases exist by long-polling the controller's
//! `proxy.sock` (`GET /internal/v1/leases`). Each answer is good for 300 s
//! measured on a monotonic clock from the moment the poll was sent; one
//! deadline covers the whole answer, and a late answer is discarded and
//! renews nothing. When the view's lease has run out every job request is
//! refused with 503 `lease_expired` (the controller allows 10 s more, 310 s,
//! before it counts a revocation enforced). The proxy binds the socket of
//! every newly listed lease *before* it sends the poll that carries the
//! revision listing it, which is how the controller learns that the proxy
//! holds the lease.
//!
//! Each connection carries one request: every answer ends with
//! `Connection: close`, and a relayed body may be chunked.
//!
//! # Example
//!
//! ```no_run
//! use stratum_pod_proxy::{start, ProxyOptions};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let proxy = start(ProxyOptions::new(
//!     "/run/proxy/proxy.sock",
//!     "/run/signer-app/signer-app.sock",
//!     "gate-proxy-listener:7462",
//!     "/run/leases",
//! ))?;
//! println!("proxy boot {}", proxy.boot());
//! proxy.shutdown().await;
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_gate::wire::{Clock, SystemClock, Target};
use stratum_signer::client::AppClient;
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{ViewLeaseState, LEASE_SOCKET_NAME, PROXY_SOCKET_PATH};
use stratum_work_wire::{BootId, RandomUnavailable};
use tokio::task::{AbortHandle, JoinHandle};

mod handler;
mod limits;
mod poller;
mod respond;
mod sockets;
mod view;

pub use limits::{
    ProxyLimits, MAX_CACHED_ANSWER_BYTES, MAX_CACHED_RESULTS_PER_LEASE, RESULT_BURST,
    RESULT_REFILL_SECS,
};

/// The controller's proxy socket, as mounted in the proxy container.
pub const DEFAULT_CONTROLLER_SOCKET: &str = PROXY_SOCKET_PATH;

/// The signer's application socket, as mounted in the proxy container.
pub const DEFAULT_SIGNER_SOCKET: &str = "/run/signer-app/signer-app.sock";

/// The gate's proxy listener: a name resolved at each connection, because
/// a restarted gate can change address.
pub const DEFAULT_GATE: &str = "gate-proxy-listener:7462";

/// The lease bridge, as mounted in the proxy container.
pub const DEFAULT_LEASE_DIR: &str = "/run/leases";

/// The `wait` each lease-view poll asks for, in seconds.
pub const POLL_WAIT_SECS: u64 = 30;

// The whole-poll deadline is the gate's (`stratum_gate::wire::POLL_DEADLINE`):
// the same 30 s wait plus 15 s.
const _: () = assert!(
    stratum_gate::wire::POLL_DEADLINE.as_secs() == POLL_WAIT_SECS + 15,
    "the lease-view poll asks for the gate's wait"
);

/// The longest a view answer is honoured for, from the sending of its
/// poll, whatever `lease_secs` it states.
pub const MAX_VIEW_LEASE_SECS: u64 = 300;

/// A request body must arrive whole within this, or the request is 408.
pub const BODY_DEADLINE: Duration = Duration::from_secs(60);

/// A job that sends or reads nothing for this long is disconnected.
pub const READ_STALL: Duration = Duration::from_secs(10);

/// The `Retry-After` of a 503 `pod_auth_refused`, in seconds.
pub const POD_AUTH_RETRY_AFTER_SECS: u64 = 5;

/// The longest the reconnect backoff grows to.
pub const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Every time bound the proxy applies. [`Default`] gives the contract's
/// figures; tests shorten them through [`ProxyOptions::with_timeouts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyTimeouts {
    /// The time a job has to send a whole request head.
    pub head: Duration,
    /// The read and write stall bound on a lease socket.
    pub stall: Duration,
    /// The whole-body deadline on a lease socket.
    pub body: Duration,
    /// The bound on one exchange with the gate or the controller's result
    /// route, to the response head; also each read of the body relayed.
    pub upstream: Duration,
    /// The bound on one call to the signer.
    pub signer: Duration,
    /// The `wait` each lease-view poll asks for, in seconds.
    pub poll_wait_secs: u64,
    /// The one deadline for a whole lease-view poll.
    pub poll_deadline: Duration,
    /// The longest the reconnect backoff grows to.
    pub backoff_max: Duration,
    /// How long a closing connection is drained for, so that a refusal
    /// sent before an unread body is not destroyed by a reset.
    pub linger: Duration,
}

impl Default for ProxyTimeouts {
    fn default() -> Self {
        Self {
            head: stratum_gate::wire::REQUEST_HEAD_TIMEOUT,
            stall: READ_STALL,
            body: BODY_DEADLINE,
            upstream: stratum_gate::wire::UPSTREAM_TIMEOUT,
            signer: stratum_signer::client::DEFAULT_TIMEOUT,
            poll_wait_secs: POLL_WAIT_SECS,
            poll_deadline: stratum_gate::wire::POLL_DEADLINE,
            backoff_max: RECONNECT_BACKOFF_MAX,
            linger: Duration::from_millis(500),
        }
    }
}

/// How to run a proxy: its three peers, the lease bridge, and (for tests)
/// a clock, limits and timeouts.
#[derive(Debug, Clone)]
pub struct ProxyOptions {
    controller_socket: PathBuf,
    signer_socket: PathBuf,
    gate: String,
    lease_dir: PathBuf,
    clock: Arc<dyn Clock>,
    limits: ProxyLimits,
    timeouts: ProxyTimeouts,
}

impl ProxyOptions {
    /// Options with the system clock and the contract's limits and
    /// timeouts. `gate` is `host:port`, resolved at each connection.
    pub fn new(
        controller_socket: impl Into<PathBuf>,
        signer_socket: impl Into<PathBuf>,
        gate: impl Into<String>,
        lease_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            controller_socket: controller_socket.into(),
            signer_socket: signer_socket.into(),
            gate: gate.into(),
            lease_dir: lease_dir.into(),
            clock: Arc::new(SystemClock),
            limits: ProxyLimits::default(),
            timeouts: ProxyTimeouts::default(),
        }
    }

    /// Replaces the clock: the view lease and the token buckets read its
    /// monotonic reading, the lease deadline its wall time.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Replaces the limits (tests only; the contract's are the default).
    #[must_use]
    pub fn with_limits(mut self, limits: ProxyLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Replaces the timeouts (tests only; the contract's are the default).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: ProxyTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// The lease bridge directory.
    pub fn lease_dir(&self) -> &Path {
        &self.lease_dir
    }
}

/// Why the proxy could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The lease bridge is not a directory this process can use.
    #[error("the lease directory is not usable")]
    LeaseDir(#[source] std::io::Error),
    /// The operating system's random generator failed (the boot
    /// identifier).
    #[error("the random generator is unavailable")]
    Random(#[from] RandomUnavailable),
}

/// State shared by the poller, the accept loops and the request handlers.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) boot: BootId,
    pub(crate) controller: Target,
    pub(crate) gate: Target,
    pub(crate) signer: AppClient,
    pub(crate) lease_dir: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) timeouts: ProxyTimeouts,
    pub(crate) view: view::ViewState,
    pub(crate) limiter: Arc<limits::Limiter>,
    pub(crate) pod_auth_refused: AtomicU64,
    /// The accept loop of each lease socket this process has bound.
    pub(crate) sockets: Mutex<HashMap<LeaseId, AbortHandle>>,
}

impl Shared {
    pub(crate) fn sockets(&self) -> MutexGuard<'_, HashMap<LeaseId, AbortHandle>> {
        self.sockets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A running proxy. Dropping it stops the poller and every accept loop;
/// lease directories are left in place for the next process (a running
/// container's mount pins them).
#[derive(Debug)]
pub struct ProxyHandle {
    shared: Arc<Shared>,
    poller: Option<JoinHandle<()>>,
}

impl ProxyHandle {
    /// This process's boot identifier, sent with every poll.
    pub fn boot(&self) -> BootId {
        self.shared.boot
    }

    /// The cumulative count of pod-server 401s relayed as 503
    /// `pod_auth_refused`.
    pub fn pod_auth_refused(&self) -> u64 {
        self.shared.pod_auth_refused.load(Ordering::Relaxed)
    }

    /// The path of `lease`'s socket under the lease bridge.
    pub fn lease_socket(&self, lease: &LeaseId) -> PathBuf {
        self.shared
            .lease_dir
            .join(lease.to_hex())
            .join(LEASE_SOCKET_NAME)
    }

    /// The leases whose sockets this process serves now, in no order.
    pub fn bound_leases(&self) -> Vec<LeaseId> {
        self.shared.sockets().keys().copied().collect()
    }

    /// Stops the poller and every accept loop. Requests already accepted
    /// run to their end. The directory of a lease that is still running
    /// stays, because a running container's mount pins it; the directory
    /// of a lease the view lists as `ended` is removed, since its job is
    /// over and nothing would otherwise remove it until the next start.
    pub async fn shutdown(mut self) {
        self.stop();
        if let Some(poller) = self.poller.take() {
            let _ = poller.await;
        }
        let Some(view) = self.shared.view.held() else {
            return;
        };
        for (lease, entry) in &view.leases {
            if entry.state != ViewLeaseState::Ended {
                continue;
            }
            match sockets::remove_lease(&self.shared.lease_dir, lease) {
                Ok(()) => tracing::info!(lease = %lease, "ended lease directory removed at stop"),
                Err(err) => {
                    tracing::error!(lease = %lease, error = %err, "could not remove an ended lease directory at stop");
                }
            }
        }
    }

    fn stop(&self) {
        if let Some(poller) = &self.poller {
            poller.abort();
        }
        for (_, task) in self.shared.sockets().drain() {
            task.abort();
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts a proxy: checks the lease bridge, takes a boot identifier and
/// starts the lease-view poller. Lease sockets are bound as the view lists
/// them. Call it from within a Tokio runtime, whose tasks then serve the
/// proxy.
///
/// # Errors
///
/// [`StartError::LeaseDir`] when the lease bridge is missing or not a
/// directory; [`StartError::Random`] when no boot identifier can be made.
pub fn start(options: ProxyOptions) -> Result<ProxyHandle, StartError> {
    let meta = std::fs::metadata(&options.lease_dir).map_err(StartError::LeaseDir)?;
    if !meta.is_dir() {
        return Err(StartError::LeaseDir(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            "the lease directory is not a directory",
        )));
    }
    let boot = BootId::generate()?;
    let shared = Arc::new(Shared {
        boot,
        controller: Target::Unix(options.controller_socket),
        gate: Target::Tcp(options.gate),
        signer: AppClient::new(options.signer_socket).with_timeout(options.timeouts.signer),
        lease_dir: options.lease_dir,
        clock: options.clock,
        timeouts: options.timeouts,
        view: view::ViewState::default(),
        limiter: Arc::new(limits::Limiter::new(options.limits)),
        pod_auth_refused: AtomicU64::new(0),
        sockets: Mutex::new(HashMap::new()),
    });
    tracing::info!(boot = %boot, "pod proxy started");
    let poller = tokio::spawn(poller::run(Arc::clone(&shared)));
    Ok(ProxyHandle {
        shared,
        poller: Some(poller),
    })
}
