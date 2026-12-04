//! `stratum-gate`: the only listener a remote caller reaches on a Stratum
//! node.
//!
//! The gate treats every byte on its listener as hostile. It holds nothing
//! durable (no key, no database, no state volume): an in-memory copy of the
//! member directory, a replay cache and a random boot identifier. It is
//! trusted for three things only: the membership check, confining callers
//! to pod and admission routes, and filtering headers. The pod server
//! verifies every signature and access rule again.
//!
//! # What a request goes through
//!
//! A request is read under a strict HTTP/1.1 grammar and refused with 400
//! if it breaks it. For `/pods/<64 lowercase hex>/…` and
//! `/pods/<64 lowercase hex>.acl` the decisions are, in order:
//!
//! 1. grammar (400), path outside the allow-list (404), path shape (400);
//! 2. `Host` other than the canonical authority (421), `Origin` other than
//!    the canonical origin (403);
//! 3. no directory, or its lease has run out (503 `gate_unavailable`, logged
//!    as `lease_expired` when the lease has run out; this
//!    also covers the unsigned profile read, so a gate whose lease has run
//!    out serves nothing from a pod);
//! 4. method other than `GET`, `HEAD`, `PUT`, `DELETE`, or `DELETE` of a
//!    root ACL (405);
//!
//!    then **the unsigned profile read**: a `GET` or `HEAD` with no
//!    `Authorization` field at all whose request target, as received, is
//!    byte for byte `/pods/<64 lowercase hex>/profile/card`. It is
//!    forwarded when the owner is `provisioned`, `active` or `suspended`
//!    and fewer than [`MAX_PROFILE_READS`] are in flight (503 otherwise);
//!    any other owner gets the same 404, field for field and byte for
//!    byte, as a private or missing card. See "The profile read" below;
//! 5. `Authorization` missing or not a well-formed event (401 with
//!    `WWW-Authenticate: Nostr`). Any `Authorization` field, even an empty
//!    or malformed one, selects this signed processing;
//! 6. the claimed author is `suspended` (403 `suspended`); otherwise not
//!    `active`, and not a `provisioned` owner addressing their own pod
//!    (403), decided before any signature is verified;
//! 7. signature, event ID, kind, tags, URL (`<canonical origin><path>[?query]`
//!    exactly as received), method or time (401);
//! 8. the owner in the path is `suspended` (403 `suspended`, whoever signs,
//!    the owner included); otherwise not `active` and not a `provisioned`
//!    owner who is the requester (404);
//! 9. a body larger than `max_pod_body_bytes`, or than the whole body
//!    budget, by its `Content-Length` (413); a `PUT` to an owner the
//!    directory marks `over_quota` (507 `insufficient_storage`, decided on
//!    the head alone, bytes that came with it discarded); the length is
//!    reserved from the body budget (503 with `Retry-After: 1` if it does
//!    not fit now); the whole body is read (408 if it stalls or misses the
//!    whole-body deadline). Then, by the clock read again and under one
//!    lock: the lease is tested once more (503, as in decision 3); the
//!    requester's and the owner's state are read again from the directory
//!    held now (`suspended` or unknown at either end is 403 `suspended`,
//!    anything decisions 6 and 8 would now refuse is refused as they
//!    would); a `PUT` to an owner now over quota is 507; and for a write,
//!    writes paused (503 with `Retry-After`), pod volume low (507),
//!    otherwise a write permit is taken. A refusal here returns what was
//!    taken before it, so a request refused with 408, 503 or 507 spends
//!    nothing and can be sent again unchanged, and a slow upload never
//!    holds a write permit;
//! 10. by a clock read immediately before it, the replay reservation: an
//!     event dated before the gate's start during its first 60 seconds
//!     (401), one that has left the signing window while its body arrived
//!     (401), one already reserved (401), cache full (503);
//! 11. the upstream request is built from the parsed parts and sent once;
//!     the permit and the budget are released when the pod server answers.
//!
//! The upstream request carries the parsed method, the validated path and
//! query, the body, the `Authorization` value unchanged and only
//! `Content-Type`, `Content-Length`, `Accept`, `If-Match`, `If-None-Match`
//! and `Range`; the gate sets `Host` itself. The response loses
//! `Set-Cookie`, every `Access-Control-*` field and every hop-by-hop field;
//! the gate sets its own framing.
//!
//! # The profile read
//!
//! The one request served without a signature. Upstream it carries no
//! `Authorization`, no body and only `Host`, `Accept: text/turtle` (whatever
//! the caller sent) and `Connection: close`: no conditional or range field.
//! An upstream 200 whose `Content-Type` is exactly `text/turtle` and whose
//! body is at most [`PROFILE_MAX_BYTES`](stratum_node_core::PROFILE_MAX_BYTES)
//! is answered 200 with `Content-Type: text/turtle`, `Content-Length`,
//! `ETag` and `Last-Modified` (each when upstream sent exactly one),
//! `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox` and
//! `Cache-Control: no-store`, plus `Connection: close` when the connection
//! ends; the body for `GET` only. Every other upstream answer is the gate's
//! own 404; an upstream that cannot be reached or breaks off is 503
//! `pod_unavailable`; an exchange whose answer, served or refused, is not
//! written within [`PROFILE_DEADLINE`] has its connection closed with no
//! answer, and a slot is held until its answer is written. The owner's
//! state and the lease are tested against the directory held at the time,
//! under the directory's lock, before forwarding and again once the answer
//! is in: an owner no longer listed then gets the same 404, and a lease run
//! out by then gets 503, so the card is not relayed. It takes no write
//! permit, no body budget and no replay entry. A later request on the same
//! connection is judged on its own.
//!
//! A refusal of a `HEAD` request carries the same status and fields as the
//! `GET` refusal, `Content-Length` included, and no body.
//!
//! `/api/v1/admission/…` goes through the grammar, `Host` and `Origin`, the
//! rate limit on `redeem` (429 with `Retry-After`) and a 64 KiB body limit,
//! then to the controller's `tenant.sock` with `Authorization`,
//! `Content-Type` and `Content-Length` only. The controller authenticates
//! it. Every other path is 404.
//!
//! # The directory
//!
//! A background client long-polls the controller's `gate.sock`. Each answer
//! replaces the directory when its epoch differs from the one held, whatever
//! its revision, and renews a lease of at most [`MAX_LEASE_SECS`]. Each
//! request reports `drained` (writes paused and no permit held; a write
//! holds its permit only from after its body is read until the pod server
//! answers) and
//! `tainted` (within [`TAINT_SECS`] of the gate's start or of a forwarded
//! write that ended without an answer from the pod server).
//!
//! # Bounds
//!
//! At most [`MAX_CONNECTIONS`] connections are served at once; a request
//! head is at most [`MAX_HEAD_BYTES`] and must arrive within
//! [`REQUEST_HEAD_TIMEOUT`]; a body read that makes no progress for
//! [`REQUEST_BODY_TIMEOUT`], or a pod request body not complete within
//! [`REQUEST_BODY_DEADLINE`], ends the request (408 for a pod request, the
//! connection closed for an admission request). Pod request bodies held
//! in memory at once total at most the body budget
//! ([`DEFAULT_BODY_BUDGET_BYTES`] unless
//! [`GateOptions::with_body_budget_bytes`] says otherwise); admission bodies
//! are outside it, being bounded at [`MAX_ADMISSION_BODY_BYTES`] each.
//!
//! # Request log
//!
//! One JSON line per request goes to standard output (or the writer given to
//! [`GateOptions::with_log_writer`]): time, method, route class, owner key,
//! requester key, decision, status and byte counts. Never an `Authorization`
//! value, a query string or a body.
//!
//! # Examples
//!
//! ```no_run
//! use stratum_gate::GateOptions;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let gate = stratum_gate::start(GateOptions::new("pod:3000", "/run/stratum")).await?;
//! println!("gate listening on {}", gate.local_addr());
//! gate.shutdown().await;
//! # Ok(())
//! # }
//! ```

mod budget;
mod clock;
mod directory;
mod handler;
mod http;
mod log;
mod poller;
mod ratelimit;
mod replay;
mod upstream;

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::{RequestPolicy, UnixTime};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Semaphore};
use tokio::task::JoinHandle;

pub use budget::DEFAULT_BODY_BUDGET_BYTES;
pub use clock::{Clock, ManualClock, SystemClock};
pub use directory::{MAX_LEASE_SECS, TAINT_SECS};
pub use handler::{BUDGET_RETRY_AFTER_SECS, MAX_ADMISSION_BODY_BYTES, PAUSED_RETRY_AFTER_SECS};
pub use http::MAX_HEAD_BYTES;
pub use poller::POLL_WAIT_SECS;
pub use ratelimit::{
    PodRateLimits, DEFAULT_APP_KEYS_BURST, DEFAULT_APP_KEYS_RATE, DEFAULT_NODE_BURST,
    DEFAULT_NODE_RATE, DEFAULT_PRINCIPAL_BURST, DEFAULT_PRINCIPAL_RATE,
};
pub use replay::{DEFAULT_REPLAY_CAPACITY, REPLAY_RETENTION_SECS};

use crate::budget::BodyBudget;
use crate::directory::{ListenerKind, State};
use crate::log::RequestLog;
use crate::ratelimit::{PodRateLimiter, RateLimiter};
use crate::replay::ReplayCache;

/// Most connections served at once: 256. Further callers wait in the
/// kernel's listen backlog until one closes.
pub const MAX_CONNECTIONS: usize = 256;

/// Most connections served at once on the proxy listener (`proxy-gate`): 16,
/// counting toward [`MAX_CONNECTIONS`] so members keep at least 240.
pub const MAX_PROXY_CONNECTIONS: usize = 16;

/// Default buffered pod request body budget on the proxy listener: 128 MiB,
/// counting toward [`DEFAULT_BODY_BUDGET_BYTES`] so members keep at least
/// 384 MiB.
pub const DEFAULT_PROXY_BODY_BUDGET_BYTES: u64 = 128 * 1024 * 1024;

/// Longest time to receive a complete request head, from accept or from the
/// end of the previous response: 10 seconds.
pub const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest a body read may make no progress: 10 seconds. A pod request
/// body that stalls this long is refused with 408; an admission body that
/// does closes the connection.
pub const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest a whole pod request body may take to arrive, however steadily it
/// comes: 300 seconds. Past it the request is refused with 408.
pub const REQUEST_BODY_DEADLINE: Duration = Duration::from_secs(300);

/// Longest the gate waits for an upstream response head, and for each read
/// of an upstream body: 60 seconds.
pub const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest pause between attempts to reach the controller: 5 seconds.
pub const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(5);

/// Most unsigned profile reads in flight at once: 32. A further one is
/// refused with 503.
pub const MAX_PROFILE_READS: usize = 32;

/// Longest an unsigned profile exchange may take, from the moment the gate
/// takes it up as the profile read until its answer, served or refused, is
/// written: 10 seconds. Past it the connection is closed with no answer.
pub const PROFILE_DEADLINE: Duration = Duration::from_secs(10);

/// The default listen address, `127.0.0.1:7461`.
pub const DEFAULT_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 7461);

/// The controller's socket for the directory, in the run directory.
pub const GATE_SOCKET: &str = "gate.sock";

/// The controller's socket for tenant routes, in the run directory.
pub const TENANT_SOCKET: &str = "tenant.sock";

fn len_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The read and upstream deadlines.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub(crate) head: Duration,
    pub(crate) body: Duration,
    pub(crate) body_total: Duration,
    pub(crate) upstream: Duration,
    /// The whole of one directory poll, head and body.
    pub(crate) poll: Duration,
    /// The whole of one unsigned profile exchange.
    pub(crate) profile: Duration,
}

/// Everything a connection and the directory client share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) started_at: UnixTime,
    pub(crate) boot_id: String,
    pub(crate) state: Arc<State>,
    pub(crate) replay: ReplayCache,
    pub(crate) body_budget: Arc<BodyBudget>,
    pub(crate) proxy_body_budget: Arc<BodyBudget>,
    pub(crate) limiter: RateLimiter,
    pub(crate) pod_limiter: Option<PodRateLimiter>,
    pub(crate) log: RequestLog,
    pub(crate) upstream: String,
    pub(crate) tenant_sock: PathBuf,
    pub(crate) gate_sock: PathBuf,
    pub(crate) timeouts: Timeouts,
    pub(crate) reconnect_max: Duration,
    pub(crate) policy: RequestPolicy,
    /// Slots for unsigned profile reads in flight.
    pub(crate) profile_slots: Arc<Semaphore>,
}

/// Whether the listen address may be non-loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListenScope {
    LoopbackOnly,
    PrivateNetwork,
}

/// Options for [`start`].
pub struct GateOptions {
    listen: SocketAddr,
    proxy_listen: Option<SocketAddr>,
    scope: ListenScope,
    upstream: String,
    run_dir: PathBuf,
    clock: Arc<dyn Clock>,
    log: Box<dyn Write + Send>,
    timeouts: Timeouts,
    replay_capacity: usize,
    body_budget_bytes: u64,
    proxy_body_budget_bytes: u64,
    proxy_max_connections: usize,
    pod_rate_limits: Option<PodRateLimits>,
    reconnect_max: Duration,
}

impl std::fmt::Debug for GateOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GateOptions")
            .field("listen", &self.listen)
            .field("proxy_listen", &self.proxy_listen)
            .field("scope", &self.scope)
            .field("upstream", &self.upstream)
            .field("run_dir", &self.run_dir)
            .field("clock", &self.clock)
            .field("timeouts", &self.timeouts)
            .field("replay_capacity", &self.replay_capacity)
            .field("body_budget_bytes", &self.body_budget_bytes)
            .field("proxy_body_budget_bytes", &self.proxy_body_budget_bytes)
            .field("proxy_max_connections", &self.proxy_max_connections)
            .field("pod_rate_limits", &self.pod_rate_limits)
            .field("reconnect_max", &self.reconnect_max)
            .finish_non_exhaustive()
    }
}

impl GateOptions {
    /// Forwards pod routes to `upstream` (`host:port`, plain HTTP) and uses
    /// the controller sockets in `run_dir`, listening on [`DEFAULT_LISTEN`]
    /// with the system clock, standard output for the request log and the
    /// default bounds.
    pub fn new(upstream: impl Into<String>, run_dir: impl Into<PathBuf>) -> Self {
        Self {
            listen: DEFAULT_LISTEN,
            proxy_listen: None,
            scope: ListenScope::LoopbackOnly,
            upstream: upstream.into(),
            run_dir: run_dir.into(),
            clock: Arc::new(SystemClock),
            log: Box::new(std::io::stdout()),
            timeouts: Timeouts {
                head: REQUEST_HEAD_TIMEOUT,
                body: REQUEST_BODY_TIMEOUT,
                body_total: REQUEST_BODY_DEADLINE,
                upstream: UPSTREAM_TIMEOUT,
                poll: poller::POLL_DEADLINE,
                profile: PROFILE_DEADLINE,
            },
            replay_capacity: DEFAULT_REPLAY_CAPACITY,
            body_budget_bytes: DEFAULT_BODY_BUDGET_BYTES,
            proxy_body_budget_bytes: DEFAULT_PROXY_BODY_BUDGET_BYTES,
            proxy_max_connections: MAX_PROXY_CONNECTIONS,
            pod_rate_limits: Some(PodRateLimits::default()),
            reconnect_max: RECONNECT_BACKOFF_MAX,
        }
    }

    /// Sets the listen address. It must be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_listen(mut self, addr: SocketAddr) -> Self {
        self.listen = addr;
        self
    }

    /// Enables the second listener on `proxy-gate` for application keys only.
    /// Must be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_proxy_listen(mut self, addr: SocketAddr) -> Self {
        self.proxy_listen = Some(addr);
        self
    }

    /// Replaces the proxy listener's buffered pod body budget
    /// ([`DEFAULT_PROXY_BODY_BUDGET_BYTES`] by default), always capped by the
    /// global body budget.
    #[must_use]
    pub fn with_proxy_body_budget_bytes(mut self, bytes: u64) -> Self {
        self.proxy_body_budget_bytes = bytes;
        self
    }

    /// Replaces the proxy listener's connection limit
    /// ([`MAX_PROXY_CONNECTIONS`] by default), always capped by
    /// [`MAX_CONNECTIONS`].
    #[must_use]
    pub fn with_proxy_max_connections(mut self, connections: usize) -> Self {
        self.proxy_max_connections = connections;
        self
    }

    /// Replaces the signed pod-request rate limits
    /// ([`PodRateLimits::default`] by default), or disables them when `None`.
    /// For tests only (E3b.11a); the gate binary always uses the defaults.
    #[must_use]
    pub fn with_pod_rate_limits(mut self, limits: Option<PodRateLimits>) -> Self {
        self.pod_rate_limits = limits;
        self
    }

    /// Asserts that the network namespace is private, so the listen address
    /// may be a non-loopback address such as `0.0.0.0:7461`; the same rule
    /// as `stratumd --bind-private-network`. For a container whose port is
    /// published on the host's loopback address only. Nothing else changes:
    /// `Host` must still be the canonical authority.
    #[must_use]
    pub fn with_bind_private_network(mut self) -> Self {
        self.scope = ListenScope::PrivateNetwork;
        self
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Sends the request log to `writer` instead of standard output.
    #[must_use]
    pub fn with_log_writer(mut self, writer: impl Write + Send + 'static) -> Self {
        self.log = Box::new(writer);
        self
    }

    /// Replaces the head deadline and the body stall deadline
    /// ([`REQUEST_HEAD_TIMEOUT`] and [`REQUEST_BODY_TIMEOUT`] by default).
    /// For tests; the binary uses the defaults.
    #[must_use]
    pub fn with_read_timeouts(mut self, head: Duration, body: Duration) -> Self {
        self.timeouts.head = head;
        self.timeouts.body = body;
        self
    }

    /// Replaces the whole-body deadline for pod request bodies
    /// ([`REQUEST_BODY_DEADLINE`] by default). For tests; the binary uses
    /// the default.
    #[must_use]
    pub fn with_body_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.body_total = deadline;
        self
    }

    /// Replaces the upstream deadline ([`UPSTREAM_TIMEOUT`] by default).
    #[must_use]
    pub fn with_upstream_timeout(mut self, timeout: Duration) -> Self {
        self.timeouts.upstream = timeout;
        self
    }

    /// Replaces the one deadline for a whole directory poll, connect, send,
    /// head and body ([`POLL_WAIT_SECS`] plus 15 seconds by default). For
    /// tests; the binary uses the default.
    #[must_use]
    pub fn with_poll_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.poll = deadline;
        self
    }

    /// Replaces the deadline for an unsigned profile exchange
    /// ([`PROFILE_DEADLINE`] by default). For tests; the binary uses the
    /// default.
    #[must_use]
    pub fn with_profile_deadline(mut self, deadline: Duration) -> Self {
        self.timeouts.profile = deadline;
        self
    }

    /// Replaces the replay cache capacity ([`DEFAULT_REPLAY_CAPACITY`] by
    /// default).
    #[must_use]
    pub fn with_replay_capacity(mut self, capacity: usize) -> Self {
        self.replay_capacity = capacity;
        self
    }

    /// Replaces the gate-wide budget for buffered pod request bodies
    /// ([`DEFAULT_BODY_BUDGET_BYTES`] by default). A pod request reserves its
    /// `Content-Length` from the budget before its body is read and returns
    /// it when the upstream exchange ends; one that does not fit now is
    /// refused with 503 and `Retry-After: 1`, and one larger than the whole
    /// budget with 413.
    #[must_use]
    pub fn with_body_budget_bytes(mut self, bytes: u64) -> Self {
        self.body_budget_bytes = bytes;
        self
    }

    /// Replaces the longest pause between attempts to reach the controller
    /// ([`RECONNECT_BACKOFF_MAX`] by default).
    #[must_use]
    pub fn with_reconnect_backoff_max(mut self, max: Duration) -> Self {
        self.reconnect_max = max;
        self
    }

    /// Returns the run directory.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }
}

/// Why the gate refused to start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The listen address is not loopback and the private-network assertion
    /// was not given.
    #[error("listen address {0} is not a loopback address; pass --bind-private-network only where the port cannot be reached from other machines")]
    NotLoopback(SocketAddr),
    /// The boot identifier could not be drawn from the operating system.
    #[error("drawing the boot identifier failed")]
    Random,
    /// The listener could not be bound.
    #[error("binding the listener failed")]
    Bind(#[source] std::io::Error),
}

/// A running gate.
#[derive(Debug)]
pub struct GateHandle {
    addr: SocketAddr,
    proxy_addr: Option<SocketAddr>,
    boot_id: String,
    shutdown: Option<oneshot::Sender<()>>,
    proxy_shutdown: Option<oneshot::Sender<()>>,
    accept: JoinHandle<()>,
    proxy_accept: Option<JoinHandle<()>>,
    poller: JoinHandle<()>,
    body_budget: Arc<BodyBudget>,
    proxy_body_budget: Arc<BodyBudget>,
}

impl GateHandle {
    /// Returns the address the member listener is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the address the proxy listener is bound to, if enabled.
    pub fn proxy_addr(&self) -> Option<SocketAddr> {
        self.proxy_addr
    }

    /// Returns this gate's boot identifier: 16 random bytes in hex, new at
    /// every start.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Returns how many bytes are reserved from the body budget now.
    ///
    /// A pod request reserves its declared `Content-Length` once its head
    /// has passed every decision taken before the body (the quota test
    /// included), immediately before the first body byte is read, and
    /// returns it when the upstream exchange ends or the request is
    /// refused. A non-zero value therefore means some request is reading
    /// or holding a body.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_gate::GateOptions;
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let gate = stratum_gate::start(GateOptions::new("pod:3000", "/run/stratum")).await?;
    /// assert_eq!(gate.body_bytes_reserved(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn body_bytes_reserved(&self) -> u64 {
        self.body_budget.used()
    }

    /// Returns how many bytes are reserved from the proxy listener's body
    /// budget now.
    pub fn proxy_body_bytes_reserved(&self) -> u64 {
        self.proxy_body_budget.used()
    }

    /// Stops accepting connections and stops the directory client.
    /// Requests already accepted run to completion on their own tasks, so an
    /// upstream write in flight is not abandoned.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.proxy_shutdown.take() {
            let _ = tx.send(());
        }
        let _ = (&mut self.accept).await;
        if let Some(mut handle) = self.proxy_accept.take() {
            let _ = (&mut handle).await;
        }
        self.poller.abort();
        let _ = (&mut self.poller).await;
    }
}

/// Starts the gate: binds the listener (and optional proxy listener) and
/// starts the directory client.
///
/// # Errors
///
/// [`StartError`] when a listen address is refused, the boot identifier
/// cannot be drawn, or a listener cannot be bound.
#[expect(
    clippy::too_many_lines,
    reason = "binds member and optional proxy listeners and starts the directory poller"
)]
pub async fn start(options: GateOptions) -> Result<GateHandle, StartError> {
    if !options.listen.ip().is_loopback() && options.scope != ListenScope::PrivateNetwork {
        return Err(StartError::NotLoopback(options.listen));
    }
    if let Some(proxy_listen) = options.proxy_listen {
        if !proxy_listen.ip().is_loopback() && options.scope != ListenScope::PrivateNetwork {
            return Err(StartError::NotLoopback(proxy_listen));
        }
    }
    let mut boot = [0u8; 16];
    getrandom::fill(&mut boot).map_err(|_| StartError::Random)?;
    let listener = TcpListener::bind(options.listen)
        .await
        .map_err(StartError::Bind)?;
    let addr = listener.local_addr().map_err(StartError::Bind)?;
    let proxy_listener = match options.proxy_listen {
        Some(proxy_addr) => {
            let bound = TcpListener::bind(proxy_addr)
                .await
                .map_err(StartError::Bind)?;
            let local = bound.local_addr().map_err(StartError::Bind)?;
            Some((bound, local))
        }
        None => None,
    };
    if !addr.ip().is_loopback() {
        tracing::warn!(
            %addr,
            "listening on a non-loopback address; the caller has asserted that the network is private and the port is published only on the host's loopback address"
        );
    }
    let started_at = options.clock.now();
    // The first monotonic reading fixes the system clock's origin.
    let _ = options.clock.monotonic();
    let boot_id = hex::encode(boot);
    let proxy_budget_cap = options
        .proxy_body_budget_bytes
        .min(options.body_budget_bytes);
    let shared = Arc::new(Shared {
        clock: options.clock,
        started_at,
        boot_id: boot_id.clone(),
        state: Arc::new(State::new(started_at)),
        replay: ReplayCache::new(options.replay_capacity),
        body_budget: BodyBudget::new(options.body_budget_bytes),
        proxy_body_budget: BodyBudget::new(proxy_budget_cap),
        limiter: RateLimiter::default(),
        pod_limiter: options.pod_rate_limits.map(PodRateLimiter::new),
        log: RequestLog::new(options.log),
        upstream: options.upstream,
        tenant_sock: options.run_dir.join(TENANT_SOCKET),
        gate_sock: options.run_dir.join(GATE_SOCKET),
        timeouts: options.timeouts,
        reconnect_max: options.reconnect_max,
        policy: RequestPolicy::new(),
        profile_slots: Arc::new(Semaphore::new(MAX_PROFILE_READS)),
    });
    let body_budget = Arc::clone(&shared.body_budget);
    let proxy_body_budget = Arc::clone(&shared.proxy_body_budget);
    let poller = tokio::spawn(poller::run(Arc::clone(&shared)));
    let global_permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let (tx, rx) = oneshot::channel();
    let accept = tokio::spawn(accept_loop(
        listener,
        Arc::clone(&shared),
        ListenerKind::Member,
        Arc::clone(&global_permits),
        None,
        rx,
    ));
    let (proxy_addr, proxy_shutdown, proxy_accept) = match proxy_listener {
        Some((bound, local)) => {
            let proxy_cap = options.proxy_max_connections.min(MAX_CONNECTIONS);
            let proxy_permits = Arc::new(Semaphore::new(proxy_cap));
            let (ptx, prx) = oneshot::channel();
            let handle = tokio::spawn(accept_loop(
                bound,
                Arc::clone(&shared),
                ListenerKind::Proxy,
                Arc::clone(&global_permits),
                Some(proxy_permits),
                prx,
            ));
            tracing::info!(%local, boot = %boot_id, "stratum-gate proxy listener active");
            (Some(local), Some(ptx), Some(handle))
        }
        None => (None, None, None),
    };
    tracing::info!(%addr, boot = %boot_id, "stratum-gate listening");
    Ok(GateHandle {
        addr,
        proxy_addr,
        boot_id,
        shutdown: Some(tx),
        proxy_shutdown,
        accept,
        proxy_accept,
        poller,
        body_budget,
        proxy_body_budget,
    })
}

/// Accepts at most [`MAX_CONNECTIONS`] connections globally (and, for the
/// proxy listener, at most `listener_permits` of them); each runs on its own
/// task holding its permit(s).
async fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    kind: ListenerKind,
    global_permits: Arc<Semaphore>,
    listener_permits: Option<Arc<Semaphore>>,
    mut stop: oneshot::Receiver<()>,
) {
    loop {
        let local_permit = match &listener_permits {
            Some(sem) => tokio::select! {
                _ = &mut stop => return,
                permit = Arc::clone(sem).acquire_owned() => match permit {
                    Ok(permit) => Some(permit),
                    Err(_) => return,
                },
            },
            None => None,
        };
        let global_permit = tokio::select! {
            _ = &mut stop => return,
            permit = Arc::clone(&global_permits).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
        };
        let accepted = tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, _)) => {
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    handler::serve_connection(shared, stream, kind).await;
                    drop(global_permit);
                    drop(local_permit);
                });
            }
            Err(err) => {
                drop(global_permit);
                drop(local_permit);
                if !matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                ) {
                    tracing::error!(error = %err, "accept failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
}
