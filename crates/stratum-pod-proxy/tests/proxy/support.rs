//! Scripted peers for the proxy, each recording what it received: the
//! controller's `proxy.sock`, the signer's application socket and the
//! gate's proxy listener (TCP). Requests are read with the gate's own
//! grammar (`stratum_gate::wire`), so what the proxy sends must also pass
//! it. A manual clock drives the view lease, the deadline and the buckets.

#![allow(dead_code, reason = "each test binary uses part of the harness")]

use std::collections::VecDeque;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_gate::wire::{parse_request_head, Clock as _, Conn, ManualClock, RequestHead};
use stratum_node_core::{
    AclMode, ContainerGrant, ContainerPath, DidNostr, InstallationId, PodMethod, Sha256Digest,
    UnixTime,
};
use stratum_pod_proxy::{start, ProxyHandle, ProxyLimits, ProxyOptions, ProxyTimeouts};
use stratum_work_wire::lease::{LeaseId, LeaseSecret};
use stratum_work_wire::proxy::{LeaseView, LeaseViewQuery, ViewLease, ViewLeaseState};
use stratum_work_wire::{BootId, Epoch};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;

/// The manual clock's starting reading (wall and monotonic).
pub(crate) const NOW: u64 = 1_800_000_000;

/// The pod owner of every test lease.
pub(crate) const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// Another member, whose pod no test lease is granted.
pub(crate) const OTHER: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
/// The application key of lease 1.
pub(crate) const APP_1: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";
/// The application key of lease 2.
pub(crate) const APP_2: &str = "e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13";

/// The canonical origin the controller double hands out.
pub(crate) const ORIGIN: &str = "https://stratum.test:8443";
/// Its authority.
pub(crate) const AUTHORITY: &str = "stratum.test:8443";

/// The `Authorization` the signer double returns.
pub(crate) const SIGNED: &str = "Nostr c2lnbmVkLWJ5LXRoZS1zY3JpcHRlZC1zaWduZXI=";

const STEP: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn did(hex: &str) -> DidNostr {
    DidNostr::from_hex(hex).expect("valid key")
}

/// A lease secret from one repeated byte, as 64 hex characters.
pub(crate) fn secret(byte: u8) -> LeaseSecret {
    LeaseSecret::from_hex(&format!("{byte:02x}").repeat(32)).expect("secret")
}

pub(crate) fn lease_id(n: u8) -> LeaseId {
    LeaseId::from_bytes([n; 16])
}

pub(crate) fn grant(path: &str, modes: &[AclMode], ops: &[PodMethod]) -> ContainerGrant {
    ContainerGrant {
        path: ContainerPath::parse(path).expect("container path"),
        modes: modes.to_vec(),
        operations: ops.to_vec(),
    }
}

/// Lease `n`, started, with `secret(n)`, application key 1 (lease 2 and
/// above: key 2), owner [`OWNER`], a deadline an hour after [`NOW`], a
/// 1 KiB body limit, and two containers: `reports/` (read and write,
/// `GET`, `HEAD`, `PUT`) and `inputs/` (read, `GET`).
pub(crate) fn lease(n: u8) -> ViewLease {
    ViewLease {
        lease: lease_id(n),
        state: ViewLeaseState::Started,
        secret_sha256: Sha256Digest::from_bytes(secret(n).sha256()),
        installation: InstallationId::from_bytes([n; 16]),
        app_pk: did(if n == 1 { APP_1 } else { APP_2 }),
        owner: did(OWNER),
        generation: 1,
        deadline: UnixTime::from_secs(NOW + 3600),
        max_body_bytes: 1024,
        containers: vec![
            grant(
                "reports/",
                &[AclMode::Read, AclMode::Write],
                &[PodMethod::Get, PodMethod::Head, PodMethod::Put],
            ),
            grant("inputs/", &[AclMode::Read], &[PodMethod::Get]),
        ],
        secrets: vec!["api_token".to_owned(), "extra".to_owned()],
    }
}

pub(crate) fn with_state(mut lease: ViewLease, state: ViewLeaseState) -> ViewLease {
    lease.state = state;
    lease
}

/// Reads one request with the gate's grammar: the raw head, the parsed
/// head and the body.
async fn read_request<S>(conn: &mut Conn<S>) -> Option<(Vec<u8>, RequestHead, Vec<u8>)>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let raw = conn
        .read_head(64 * 1024, tokio::time::Instant::now() + STEP)
        .await
        .ok()?;
    let head = parse_request_head(&raw).ok()?;
    let n = usize::try_from(head.content_length.unwrap_or(0)).ok()?;
    let body = conn.read_body_exact(n, STEP).await.ok()?;
    Some((raw, head, body))
}

fn response(status: u16, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} X\r\n").into_bytes();
    for (name, value) in extra {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(body);
    out
}

// ---------------------------------------------------------------------------
// The controller's proxy.sock.

/// One poll as the controller double received it.
#[derive(Debug, Clone)]
pub(crate) struct Poll {
    pub(crate) query: LeaseViewQuery,
    /// The lease sockets present (as sockets) when the poll arrived.
    pub(crate) sockets_present: Vec<LeaseId>,
}

#[derive(Debug)]
struct ControllerState {
    epoch: Epoch,
    rev: u64,
    leases: Vec<ViewLease>,
    origin: String,
    polls: Vec<Poll>,
    results: Vec<Vec<u8>>,
    result_answer: (u16, Vec<u8>),
    /// The `POST /internal/v1/secrets/release` bodies received, and what
    /// the controller answers them.
    releases: Vec<Vec<u8>>,
    release_answer: (u16, Vec<u8>),
    /// Real delay before every answer while set.
    delay: Option<Duration>,
    /// Seconds the manual clock advances before the next answer.
    advance: Option<u64>,
}

/// A scripted controller on `proxy.sock`: answers a poll at once when the
/// proxy's applied revision is behind, else parks it until a new view is
/// published.
#[derive(Debug, Clone)]
pub(crate) struct Controller {
    state: Arc<Mutex<ControllerState>>,
    changed: Arc<Notify>,
    polled: Arc<Notify>,
    socket: PathBuf,
    lease_dir: PathBuf,
    clock: ManualClock,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Controller {
    fn new(
        socket: PathBuf,
        lease_dir: PathBuf,
        clock: ManualClock,
        leases: Vec<ViewLease>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(ControllerState {
                epoch: Epoch::from_bytes([0xe0; 16]),
                rev: 1,
                leases,
                origin: ORIGIN.to_owned(),
                polls: Vec::new(),
                results: Vec::new(),
                result_answer: (
                    200,
                    format!(r#"{{"job":"{}","state":"succeeded"}}"#, "ab".repeat(16)).into_bytes(),
                ),
                releases: Vec::new(),
                release_answer: (200, b"{}".to_vec()),
                delay: None,
                advance: None,
            })),
            changed: Arc::new(Notify::new()),
            polled: Arc::new(Notify::new()),
            socket,
            lease_dir,
            clock,
            task: Arc::new(Mutex::new(None)),
        }
    }

    /// Binds the socket and serves until [`stop`](Self::stop).
    pub(crate) fn serve(&self) {
        let _ = std::fs::remove_file(&self.socket);
        let listener = UnixListener::bind(&self.socket).expect("bind proxy.sock");
        let me = self.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let me = me.clone();
                tokio::spawn(async move { me.connection(stream).await });
            }
        });
        *lock(&self.task) = Some(task);
    }

    /// Stops answering: the listener closes and the socket is removed.
    pub(crate) fn stop(&self) {
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
        let _ = std::fs::remove_file(&self.socket);
    }

    fn sockets_present(&self) -> Vec<LeaseId> {
        let mut found = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.lease_dir) {
            for entry in entries.flatten() {
                let Some(id) = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<LeaseId>().ok())
                else {
                    continue;
                };
                let sock = entry.path().join("pod.sock");
                if std::fs::symlink_metadata(&sock).is_ok_and(|m| m.file_type().is_socket()) {
                    found.push(id);
                }
            }
        }
        found
    }

    async fn connection(&self, stream: UnixStream) {
        let mut conn = Conn::new(stream);
        let Some((_, head, body)) = read_request(&mut conn).await else {
            return;
        };
        let answer = match (head.method.as_str(), head.path()) {
            ("GET", "/internal/v1/leases") => {
                let Some(query) = head.query().and_then(|q| LeaseViewQuery::parse(q).ok()) else {
                    let _ = conn
                        .write_all_within(&response(400, &[], b"{}"), STEP)
                        .await;
                    return;
                };
                self.poll(query).await
            }
            ("POST", "/internal/v1/exchange") => {
                lock(&self.state).results.push(body);
                response(200, &[("Content-Type", "application/json")], b"null")
            }
            ("POST", "/internal/v1/results") => {
                let mut state = lock(&self.state);
                state.results.push(body);
                let (status, body) = state.result_answer.clone();
                response(
                    status,
                    &[("Content-Type", "application/json"), ("X-Internal", "1")],
                    &body,
                )
            }
            ("POST", "/internal/v1/secrets/release") => {
                let mut state = lock(&self.state);
                state.releases.push(body);
                let (status, body) = state.release_answer.clone();
                response(status, &[("Content-Type", "application/json")], &body)
            }
            _ => response(404, &[], b"{}"),
        };
        let _ = conn.write_all_within(&answer, STEP).await;
        conn.shutdown(Duration::from_millis(100)).await;
    }

    async fn poll(&self, query: LeaseViewQuery) -> Vec<u8> {
        let record = Poll {
            query,
            sockets_present: self.sockets_present(),
        };
        lock(&self.state).polls.push(record);
        self.polled.notify_waiters();
        loop {
            let changed = self.changed.notified();
            {
                let state = lock(&self.state);
                let behind = query
                    .applied
                    .is_none_or(|a| a.epoch != state.epoch || a.rev < state.rev);
                if behind {
                    break;
                }
            }
            changed.await;
        }
        let (delay, advance) = {
            let mut state = lock(&self.state);
            (state.delay, state.advance.take())
        };
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        if let Some(secs) = advance {
            self.clock.advance(secs);
        }
        let state = lock(&self.state);
        let view = LeaseView {
            epoch: state.epoch,
            rev: state.rev,
            lease_secs: 300,
            canonical_origin: state.origin.clone(),
            leases: state.leases.clone(),
        };
        drop(state);
        let body = serde_json::to_vec(&view).expect("view");
        response(200, &[("Content-Type", "application/json")], &body)
    }

    /// Publishes a new view revision; returns it.
    pub(crate) fn publish(&self, leases: Vec<ViewLease>) -> u64 {
        let rev = {
            let mut state = lock(&self.state);
            state.rev += 1;
            state.leases = leases;
            state.rev
        };
        self.changed.notify_waiters();
        rev
    }

    /// The current revision.
    pub(crate) fn rev(&self) -> u64 {
        lock(&self.state).rev
    }

    /// Delays every answer by `delay` (real time) until cleared.
    pub(crate) fn delay_answers(&self, delay: Option<Duration>) {
        lock(&self.state).delay = delay;
    }

    /// Advances the manual clock by `secs` just before the next answer.
    pub(crate) fn advance_before_next(&self, secs: u64) {
        lock(&self.state).advance = Some(secs);
    }

    /// Sets the answer to the next result reports.
    /// What the controller answers a secret release request.
    pub(crate) fn answer_releases(&self, status: u16, body: &str) {
        lock(&self.state).release_answer = (status, body.as_bytes().to_vec());
    }

    /// Every secret release request the controller received.
    pub(crate) fn releases(&self) -> Vec<serde_json::Value> {
        lock(&self.state)
            .releases
            .iter()
            .map(|body| serde_json::from_slice(body).unwrap_or_default())
            .collect()
    }

    pub(crate) fn answer_results(&self, status: u16, body: &str) {
        lock(&self.state).result_answer = (status, body.as_bytes().to_vec());
    }

    pub(crate) fn polls(&self) -> Vec<Poll> {
        lock(&self.state).polls.clone()
    }

    pub(crate) fn results(&self) -> Vec<Vec<u8>> {
        lock(&self.state).results.clone()
    }

    /// Waits for a poll matching `pred`, returning it.
    pub(crate) async fn wait_poll(&self, what: &str, pred: impl Fn(&Poll) -> bool) -> Poll {
        let wait = async {
            loop {
                let notified = self.polled.notified();
                if let Some(poll) = self.polls().into_iter().find(|p| pred(p)) {
                    return poll;
                }
                notified.await;
            }
        };
        tokio::time::timeout(STEP, wait)
            .await
            .unwrap_or_else(|_| panic!("no poll {what}; polls: {:?}", self.polls()))
    }

    /// Waits until proxy boot `boot` reports revision `rev` applied: its
    /// sockets are then bound.
    pub(crate) async fn wait_applied(&self, boot: BootId, rev: u64) -> Poll {
        self.wait_poll(&format!("from {boot} with after={rev}"), |p| {
            p.query.proxy == boot && p.query.applied.is_some_and(|a| a.rev >= rev)
        })
        .await
    }
}

// ---------------------------------------------------------------------------
// The signer's application socket.

/// What the signer double answers.
#[derive(Debug, Clone)]
pub(crate) enum SignerAnswer {
    Sign,
    /// The value of a secret, as the base64 text the signer sends.
    Value(String),
    Refuse {
        status: u16,
        code: String,
    },
}

#[derive(Debug)]
struct SignerState {
    calls: Vec<serde_json::Value>,
    raw: Vec<Vec<u8>>,
    answers: VecDeque<SignerAnswer>,
}

/// A scripted signer on a Unix socket: records each `POST /v1/nip98` body.
#[derive(Debug, Clone)]
pub(crate) struct Signer {
    state: Arc<Mutex<SignerState>>,
}

impl Signer {
    fn start(socket: &Path) -> Self {
        let listener = UnixListener::bind(socket).expect("bind signer");
        let me = Self {
            state: Arc::new(Mutex::new(SignerState {
                calls: Vec::new(),
                raw: Vec::new(),
                answers: VecDeque::new(),
            })),
        };
        let serving = me.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let me = serving.clone();
                tokio::spawn(async move { me.connection(stream).await });
            }
        });
        me
    }

    async fn connection(&self, stream: UnixStream) {
        let mut conn = Conn::new(stream);
        let Some((raw, head, body)) = read_request(&mut conn).await else {
            return;
        };
        let secret_route = head.path() == "/v1/secret";
        let answer = {
            let mut state = lock(&self.state);
            let mut call: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            if secret_route {
                call["route"] = "secret".into();
            }
            state.calls.push(call);
            let mut all = raw;
            all.extend_from_slice(&body);
            state.raw.push(all);
            state.answers.pop_front().unwrap_or(SignerAnswer::Sign)
        };
        let bytes = match answer {
            SignerAnswer::Sign => response(
                200,
                &[("Content-Type", "application/json")],
                format!(r#"{{"authorization":"{SIGNED}"}}"#).as_bytes(),
            ),
            SignerAnswer::Value(text) => response(
                200,
                &[("Content-Type", "application/json")],
                format!(r#"{{"value":"{text}"}}"#).as_bytes(),
            ),
            SignerAnswer::Refuse { status, code } => response(
                status,
                &[("Content-Type", "application/json")],
                format!(r#"{{"error":{{"code":"{code}","message":"refused"}}}}"#).as_bytes(),
            ),
        };
        let _ = conn.write_all_within(&bytes, STEP).await;
        conn.shutdown(Duration::from_millis(100)).await;
    }

    pub(crate) fn answer_next(&self, answer: SignerAnswer) {
        lock(&self.state).answers.push_back(answer);
    }

    pub(crate) fn calls(&self) -> Vec<serde_json::Value> {
        lock(&self.state).calls.clone()
    }

    /// Every byte the signer received.
    pub(crate) fn raw(&self) -> Vec<Vec<u8>> {
        lock(&self.state).raw.clone()
    }
}

// ---------------------------------------------------------------------------
// The gate's proxy listener.

/// One request as the gate double received it.
#[derive(Debug, Clone)]
pub(crate) struct GateRequest {
    pub(crate) raw_head: Vec<u8>,
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl GateRequest {
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn names(&self) -> Vec<&str> {
        self.headers.iter().map(|(n, _)| n.as_str()).collect()
    }
}

#[derive(Debug)]
struct GateState {
    requests: Vec<GateRequest>,
    answers: VecDeque<Vec<u8>>,
}

/// A scripted gate on TCP. By default it answers 201 with an `ETag`, a
/// `Content-Type` and fields the proxy must not relay.
#[derive(Debug, Clone)]
pub(crate) struct Gate {
    state: Arc<Mutex<GateState>>,
    hold: watch::Sender<bool>,
    arrived: Arc<Notify>,
    pub(crate) addr: String,
}

/// The gate double's default answer.
pub(crate) fn created() -> Vec<u8> {
    response(
        201,
        &[
            ("Content-Type", "text/plain"),
            ("ETag", "\"v1\""),
            ("Set-Cookie", "s=1"),
            ("X-Upstream", "secret-ish"),
            ("Access-Control-Allow-Origin", "*"),
            ("WWW-Authenticate", "Nostr"),
        ],
        b"done",
    )
}

/// The pod server's own 401, relayed by the gate unchanged.
pub(crate) fn pod_server_401() -> Vec<u8> {
    response(401, &[("WWW-Authenticate", "Nostr realm=\"Solid\"")], b"")
}

/// The gate's own 401.
pub(crate) fn gate_401() -> Vec<u8> {
    response(
        401,
        &[
            ("Content-Type", "application/json"),
            ("WWW-Authenticate", "Nostr"),
        ],
        br#"{"error":{"code":"unauthorized","message":"a signed request is required"}}"#,
    )
}

impl Gate {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind gate");
        let addr = listener.local_addr().expect("addr").to_string();
        let (hold, _) = watch::channel(false);
        let me = Self {
            state: Arc::new(Mutex::new(GateState {
                requests: Vec::new(),
                answers: VecDeque::new(),
            })),
            hold,
            arrived: Arc::new(Notify::new()),
            addr,
        };
        let serving = me.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let me = serving.clone();
                tokio::spawn(async move { me.connection(stream).await });
            }
        });
        me
    }

    async fn connection(&self, stream: tokio::net::TcpStream) {
        let mut conn = Conn::new(stream);
        let Some((raw_head, head, body)) = read_request(&mut conn).await else {
            return;
        };
        let answer = {
            let mut state = lock(&self.state);
            state.requests.push(GateRequest {
                raw_head,
                method: head.method.clone(),
                target: head.target.clone(),
                headers: head.headers.clone(),
                body,
            });
            state.answers.pop_front().unwrap_or_else(created)
        };
        self.arrived.notify_waiters();
        let mut gate_hold = self.hold.subscribe();
        while *gate_hold.borrow_and_update() {
            if gate_hold.changed().await.is_err() {
                break;
            }
        }
        let _ = conn.write_all_within(&answer, STEP).await;
        conn.shutdown(Duration::from_millis(100)).await;
    }

    pub(crate) fn answer_next(&self, raw: Vec<u8>) {
        lock(&self.state).answers.push_back(raw);
    }

    /// Holds every answer until [`release`](Self::release).
    pub(crate) fn hold(&self) {
        self.hold.send_replace(true);
    }

    pub(crate) fn release(&self) {
        self.hold.send_replace(false);
    }

    pub(crate) fn requests(&self) -> Vec<GateRequest> {
        lock(&self.state).requests.clone()
    }

    /// Waits until the gate has received `n` requests in all.
    pub(crate) async fn wait_requests(&self, n: usize) {
        let wait = async {
            loop {
                let notified = self.arrived.notified();
                if lock(&self.state).requests.len() >= n {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(STEP, wait)
            .await
            .unwrap_or_else(|_| panic!("the gate did not receive {n} requests"));
    }
}

// ---------------------------------------------------------------------------
// A job on a lease socket.

/// An answer as a job reads it.
#[derive(Debug, Clone)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) raw: Vec<u8>,
}

impl Answer {
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn code(&self) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        value["error"]["code"].as_str().map(str::to_owned)
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.raw).into_owned()
    }
}

/// A job's connection to a lease socket.
#[derive(Debug)]
pub(crate) struct Job {
    stream: UnixStream,
}

impl Job {
    pub(crate) async fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket)
            .await
            .unwrap_or_else(|e| panic!("connect {}: {e}", socket.display()));
        Self { stream }
    }

    pub(crate) fn into_stream(self) -> UnixStream {
        self.stream
    }

    /// Writes `bytes`; `false` once the proxy has closed.
    pub(crate) async fn try_send(&mut self, bytes: &[u8]) -> bool {
        self.stream.write_all(bytes).await.is_ok()
    }

    pub(crate) async fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.expect("write");
    }

    /// Reads the whole answer, to the proxy's close.
    pub(crate) async fn answer(mut self) -> Answer {
        let mut raw = Vec::new();
        tokio::time::timeout(STEP, self.stream.read_to_end(&mut raw))
            .await
            .expect("an answer in time")
            .expect("read");
        parse_answer(raw)
    }
}

fn parse_answer(raw: Vec<u8>) -> Answer {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no complete head in {:?}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .expect("status line");
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.to_owned(), v.trim().to_owned()))
        .collect();
    let body = raw[end + 4..].to_vec();
    Answer {
        status,
        headers,
        body,
        raw,
    }
}

/// Builds a request with `Host: job` and the bearer for `secret`, plus
/// `extra` fields, and a body (with its `Content-Length`) when given.
pub(crate) fn request(
    method: &str,
    target: &str,
    bearer: Option<&str>,
    extra: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Vec<u8> {
    let mut out = format!("{method} {target} HTTP/1.1\r\nHost: job\r\n").into_bytes();
    if let Some(bearer) = bearer {
        out.extend_from_slice(format!("Authorization: Bearer {bearer}\r\n").as_bytes());
    }
    for (name, value) in extra {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    if let Some(body) = body {
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
    } else {
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// A pod path in [`OWNER`]'s pod.
pub(crate) fn pod(rest: &str) -> String {
    format!("/pods/{OWNER}/{rest}")
}

// ---------------------------------------------------------------------------
// The whole harness.

/// A proxy with its three scripted peers in a temporary directory.
#[derive(Debug)]
pub(crate) struct Harness {
    pub(crate) root: tempfile::TempDir,
    pub(crate) clock: ManualClock,
    pub(crate) controller: Controller,
    pub(crate) signer: Signer,
    pub(crate) gate: Gate,
    pub(crate) proxy: Option<ProxyHandle>,
    pub(crate) limits: ProxyLimits,
    pub(crate) timeouts: ProxyTimeouts,
}

impl Harness {
    /// Peers only; call [`start_proxy`](Self::start_proxy) (or use
    /// [`new`](Self::new)).
    pub(crate) async fn peers(leases: Vec<ViewLease>) -> Self {
        let root = tempfile::Builder::new()
            .prefix("pp")
            .tempdir()
            .expect("tempdir");
        std::fs::create_dir(root.path().join("leases")).expect("lease dir");
        let clock = ManualClock::new(NOW);
        let controller = Controller::new(
            root.path().join("proxy.sock"),
            root.path().join("leases"),
            clock.clone(),
            leases,
        );
        controller.serve();
        let signer = Signer::start(&root.path().join("signer.sock"));
        let gate = Gate::start().await;
        Self {
            root,
            clock,
            controller,
            signer,
            gate,
            proxy: None,
            limits: ProxyLimits::default(),
            timeouts: ProxyTimeouts::default(),
        }
    }

    /// Peers and a proxy that has applied the first view.
    pub(crate) async fn new(leases: Vec<ViewLease>) -> Self {
        let mut harness = Self::peers(leases).await;
        harness.start_proxy().await;
        harness
    }

    pub(crate) fn lease_dir(&self) -> PathBuf {
        self.root.path().join("leases")
    }

    /// Starts a proxy and waits until it reports the current revision.
    pub(crate) async fn start_proxy(&mut self) {
        let options = ProxyOptions::new(
            self.root.path().join("proxy.sock"),
            self.root.path().join("signer.sock"),
            self.gate.addr.clone(),
            self.lease_dir(),
        )
        .with_clock(self.clock.clone())
        .with_limits(self.limits)
        .with_timeouts(self.timeouts);
        let proxy = start(options).expect("start");
        let boot = proxy.boot();
        self.proxy = Some(proxy);
        let rev = self.controller.rev();
        self.controller.wait_applied(boot, rev).await;
    }

    pub(crate) fn proxy(&self) -> &ProxyHandle {
        self.proxy.as_ref().expect("a proxy is running")
    }

    pub(crate) fn socket(&self, n: u8) -> PathBuf {
        self.lease_dir().join(lease_id(n).to_hex()).join("pod.sock")
    }

    /// Publishes `leases` and waits until the proxy has applied them.
    pub(crate) async fn publish(&self, leases: Vec<ViewLease>) -> u64 {
        let rev = self.controller.publish(leases);
        self.wait_applied(rev).await;
        rev
    }

    /// Waits until the running proxy reports revision `rev` applied.
    pub(crate) async fn wait_applied(&self, rev: u64) -> Poll {
        self.controller.wait_applied(self.proxy().boot(), rev).await
    }

    /// Sends `bytes` on lease `n`'s socket and reads the answer.
    pub(crate) async fn send(&self, n: u8, bytes: &[u8]) -> Answer {
        let mut job = Job::connect(&self.socket(n)).await;
        job.send(bytes).await;
        job.answer().await
    }

    /// Lease `n`'s bearer value.
    pub(crate) fn bearer(n: u8) -> String {
        secret(n).expose_hex().to_string()
    }

    pub(crate) fn now_mono(&self) -> Duration {
        self.clock.monotonic()
    }
}
