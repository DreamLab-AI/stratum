//! Stand-ins and helpers shared by the gate's integration tests: a recording
//! upstream (raw TCP, byte-exact), a stand-in controller serving `gate.sock`
//! and `tenant.sock`, a raw-bytes client and a log capture.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::Router;
use stratum_gate::{GateHandle, GateOptions, ManualClock};
use stratum_node_core::{ExpectedRequest, NostrSecretKey, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener};
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;

pub(crate) const ORIGIN: &str = "https://stratum.test";
pub(crate) const HOST: &str = "stratum.test";
pub(crate) const T0: u64 = 1_700_000_000;

pub(crate) fn key(n: u8) -> NostrSecretKey {
    NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32)).expect("test key")
}

pub(crate) fn pk(key: &NostrSecretKey) -> String {
    key.public().to_hex()
}

/// An `Authorization` value signed by `key` over `<ORIGIN><target>`.
pub(crate) fn sign(
    key: &NostrSecretKey,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    at: u64,
) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let url = format!("{ORIGIN}{target}");
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut aux = [0u8; 32];
    aux[..8].copy_from_slice(&at.to_le_bytes());
    aux[8..16].copy_from_slice(&n.to_le_bytes());
    key.sign_request(
        &ExpectedRequest::new(method, &url, body),
        UnixTime::from_secs(at),
        &aux,
    )
    .expect("signing")
}

/// An `Authorization` value signed by `key` over `<ORIGIN><target>` with a
/// unique nonce tag so repeated identical requests in one second have distinct
/// event IDs.
pub(crate) fn sign_nonce(
    key: &NostrSecretKey,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    at: u64,
) -> String {
    static NONCE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let url = format!("{ORIGIN}{target}");
    let n = NONCE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut aux = [0u8; 32];
    aux[..8].copy_from_slice(&at.to_le_bytes());
    aux[8..16].copy_from_slice(&n.to_le_bytes());
    let mut nonce = [0u8; 16];
    nonce[..8].copy_from_slice(&n.to_be_bytes());
    nonce[8..16].copy_from_slice(&at.to_be_bytes());
    key.sign_request_with_nonce(
        &ExpectedRequest::new(method, &url, body),
        UnixTime::from_secs(at),
        &nonce,
        &aux,
    )
    .expect("signing")
}

// ---------------------------------------------------------------- upstream

/// One request the recording upstream received.
#[derive(Debug, Clone)]
pub(crate) struct Recorded {
    /// The request head exactly as received, through the blank line.
    pub(crate) head: String,
    pub(crate) body: Vec<u8>,
}

/// What the recording upstream does with a request.
#[derive(Debug, Clone)]
pub(crate) enum Behaviour {
    /// Answer at once with these bytes.
    Respond(Vec<u8>),
    /// Wait for the notify, then answer with these bytes.
    Hold(Arc<Notify>, Vec<u8>),
    /// Close the connection without answering.
    Close,
}

pub(crate) fn ok_response() -> Vec<u8> {
    b"HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nETag: \"abc\"\r\nSet-Cookie: s=1\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: ETag\r\nX-Pod: yes\r\nContent-Length: 2\r\n\r\nok"
        .to_vec()
}

#[derive(Debug, Clone)]
pub(crate) struct Upstream {
    pub(crate) addr: SocketAddr,
    pub(crate) recorded: Arc<Mutex<Vec<Recorded>>>,
    pub(crate) behaviour: Arc<Mutex<Behaviour>>,
    /// Requests whose answer has been written.
    pub(crate) answered: Arc<Mutex<usize>>,
}

impl Upstream {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind upstream");
        let up = Self {
            addr: listener.local_addr().expect("addr"),
            recorded: Arc::default(),
            behaviour: Arc::new(Mutex::new(Behaviour::Respond(ok_response()))),
            answered: Arc::default(),
        };
        let this = up.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let this = this.clone();
                tokio::spawn(async move { this.serve(stream).await });
            }
        });
        up
    }

    async fn serve(self, mut stream: TcpStream) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..end]).into_owned();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |v| v.trim().parse::<usize>().expect("length"));
        while buf.len() < end + length {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let body = buf[end..].to_vec();
        self.recorded
            .lock()
            .expect("lock")
            .push(Recorded { head, body });
        let behaviour = self.behaviour.lock().expect("lock").clone();
        match behaviour {
            Behaviour::Respond(bytes) => {
                let _ = stream.write_all(&bytes).await;
            }
            Behaviour::Hold(notify, bytes) => {
                notify.notified().await;
                let _ = stream.write_all(&bytes).await;
            }
            Behaviour::Close => return,
        }
        *self.answered.lock().expect("lock") += 1;
        let _ = stream.shutdown().await;
    }

    pub(crate) fn set(&self, behaviour: Behaviour) {
        *self.behaviour.lock().expect("lock") = behaviour;
    }

    pub(crate) fn count(&self) -> usize {
        self.recorded.lock().expect("lock").len()
    }

    pub(crate) fn last(&self) -> Recorded {
        self.recorded
            .lock()
            .expect("lock")
            .last()
            .cloned()
            .expect("a recorded request")
    }
}

// -------------------------------------------------------------- controller

/// The directory the stand-in controller serves.
#[derive(Debug, Clone)]
pub(crate) struct Dir {
    pub(crate) epoch: String,
    pub(crate) rev: u64,
    pub(crate) pod_writes: &'static str,
    pub(crate) members: Vec<(String, &'static str)>,
    /// Listed application keys: `(app_pk, owner_pk)`.
    pub(crate) app_keys: Vec<(String, String)>,
    /// Members sent with `"over_quota":true`; every other member is sent
    /// without the field, which means false.
    pub(crate) over_quota: Vec<String>,
    pub(crate) max_pod_body_bytes: u64,
    pub(crate) admission_per_minute: u32,
    /// `browser_origins` (forum tier, FT7): `None` leaves the field out, as
    /// an alpha.13 controller does; `Some` sends it, even when empty.
    pub(crate) browser_origins: Option<Vec<String>>,
    /// `session_browser_origins` (D28): `None` leaves the field out.
    pub(crate) session_browser_origins: Option<Vec<String>>,
    /// `stewards` (forum tier, review FT-1 L1): `None` leaves the field
    /// out, as an alpha.13 controller does; `Some` sends it, even when
    /// empty.
    pub(crate) stewards: Option<Vec<String>>,
}

impl Dir {
    pub(crate) fn new(members: Vec<(String, &'static str)>) -> Self {
        Self {
            epoch: "e1".repeat(8),
            rev: 1,
            pod_writes: "open",
            members,
            app_keys: Vec::new(),
            over_quota: Vec::new(),
            max_pod_body_bytes: 1024,
            admission_per_minute: 30,
            browser_origins: None,
            session_browser_origins: None,
            stewards: None,
        }
    }

    fn json(&self) -> String {
        let members: Vec<String> = self
            .members
            .iter()
            .map(|(pk, state)| {
                if self.over_quota.contains(pk) {
                    format!(r#"{{"pk":"{pk}","state":"{state}","over_quota":true}}"#)
                } else {
                    format!(r#"{{"pk":"{pk}","state":"{state}"}}"#)
                }
            })
            .collect();
        let app_keys_field = if self.app_keys.is_empty() {
            String::new()
        } else {
            let entries: Vec<String> = self
                .app_keys
                .iter()
                .map(|(pk, owner)| format!(r#"{{"pk":"{pk}","owner":"{owner}"}}"#))
                .collect();
            format!(r#","app_keys":[{}]"#, entries.join(","))
        };
        let origins_field = self
            .browser_origins
            .as_ref()
            .map_or_else(String::new, |list| {
                let entries: Vec<String> = list
                    .iter()
                    .map(|o| serde_json::Value::from(o.as_str()).to_string())
                    .collect();
                format!(r#","browser_origins":[{}]"#, entries.join(","))
            });
        let session_origins_field =
            self.session_browser_origins
                .as_ref()
                .map_or_else(String::new, |list| {
                    let entries: Vec<String> = list
                        .iter()
                        .map(|o| serde_json::Value::from(o.as_str()).to_string())
                        .collect();
                    format!(r#","session_browser_origins":[{}]"#, entries.join(","))
                });
        let stewards_field = self.stewards.as_ref().map_or_else(String::new, |list| {
            let entries: Vec<String> = list
                .iter()
                .map(|k| serde_json::Value::from(k.as_str()).to_string())
                .collect();
            format!(r#","stewards":[{}]"#, entries.join(","))
        });
        format!(
            r#"{{"epoch":"{}","rev":{},"lease_secs":300,"canonical_origin":"{ORIGIN}","pod_writes":"{}","members":[{}]{}{}{}{},"limits":{{"max_pod_body_bytes":{},"admission_requests_per_minute":{}}}}}"#,
            self.epoch,
            self.rev,
            self.pod_writes,
            members.join(","),
            app_keys_field,
            origins_field,
            session_origins_field,
            stewards_field,
            self.max_pod_body_bytes,
            self.admission_per_minute
        )
    }
}

/// One request received on `tenant.sock`.
#[derive(Debug, Clone)]
pub(crate) struct TenantRequest {
    pub(crate) method: String,
    pub(crate) uri: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

#[derive(Debug)]
struct CtlInner {
    dir: watch::Sender<Dir>,
    queries: Mutex<Vec<HashMap<String, String>>>,
    tenant: Mutex<Vec<TenantRequest>>,
    /// Raised by [`Controller::stop`]. A poll parked before a stop is
    /// answered 503, as a real controller's restart would drop it, instead
    /// of with a directory from after the stop.
    stops: std::sync::atomic::AtomicU64,
    /// When set, the next directory answer waits for this notification
    /// before it is sent (taken by that answer).
    hold: Mutex<Option<Arc<Notify>>>,
    /// When set, `tenant.sock` answers with this status, these fields and
    /// this body instead of its usual 200.
    tenant_answer: Mutex<Option<TenantAnswer>>,
}

/// An answer `tenant.sock` gives in place of its usual 200.
#[derive(Debug, Clone)]
pub(crate) struct TenantAnswer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(&'static str, &'static str)>,
    pub(crate) body: &'static str,
}

/// A stand-in controller: `gate.sock` with the long-poll rules of the
/// contract, `tenant.sock` recording what it receives.
#[derive(Debug, Clone)]
pub(crate) struct Controller {
    inner: Arc<CtlInner>,
    run_dir: PathBuf,
    tasks: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

fn parse_query(uri: &Uri) -> HashMap<String, String> {
    uri.query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

async fn directory(State(ctl): State<Arc<CtlInner>>, uri: Uri) -> Response {
    let q = parse_query(&uri);
    ctl.queries.lock().expect("lock").push(q.clone());
    let stops = ctl.stops.load(std::sync::atomic::Ordering::SeqCst);
    let mut rx = ctl.dir.subscribe();
    let wait = q
        .get("wait")
        .and_then(|w| w.parse().ok())
        .unwrap_or(30u64)
        .min(30);
    let stale = |d: &Dir| {
        q.get("epoch") != Some(&d.epoch)
            || q.get("after")
                .and_then(|a| a.parse::<u64>().ok())
                .is_none_or(|a| d.rev > a)
    };
    if !stale(&rx.borrow_and_update()) {
        let _ = tokio::time::timeout(Duration::from_secs(wait), rx.changed()).await;
    }
    if ctl.stops.load(std::sync::atomic::Ordering::SeqCst) != stops {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let body = rx.borrow().json();
    let hold = ctl.hold.lock().expect("lock").take();
    if let Some(hold) = hold {
        hold.notified().await;
    }
    ([("content-type", "application/json")], body).into_response()
}

async fn tenant(
    State(ctl): State<Arc<CtlInner>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    ctl.tenant.lock().expect("lock").push(TenantRequest {
        method: method.to_string(),
        uri: uri.to_string(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
            .collect(),
        body: body.to_vec(),
    });
    let set = ctl.tenant_answer.lock().expect("lock").clone();
    if let Some(answer) = set {
        let mut response = answer.body.into_response();
        *response.status_mut() = StatusCode::from_u16(answer.status).expect("status");
        for (name, value) in answer.headers {
            response.headers_mut().append(
                axum::http::HeaderName::from_static(name),
                axum::http::HeaderValue::from_static(value),
            );
        }
        return response;
    }
    (
        StatusCode::OK,
        [
            ("content-type", "application/json"),
            ("set-cookie", "t=1"),
            ("access-control-allow-origin", "*"),
        ],
        r#"{"ok":true}"#,
    )
        .into_response()
}

impl Controller {
    pub(crate) fn start(run_dir: &Path, dir: Dir) -> Self {
        let ctl = Self {
            inner: Arc::new(CtlInner {
                dir: watch::Sender::new(dir),
                queries: Mutex::default(),
                tenant: Mutex::default(),
                stops: std::sync::atomic::AtomicU64::new(0),
                hold: Mutex::default(),
                tenant_answer: Mutex::default(),
            }),
            run_dir: run_dir.to_owned(),
            tasks: Arc::default(),
        };
        ctl.serve();
        ctl
    }

    /// (Re)binds both sockets.
    pub(crate) fn serve(&self) {
        for name in ["gate.sock", "tenant.sock"] {
            let _ = std::fs::remove_file(self.run_dir.join(name));
        }
        let gate = Router::new()
            .route("/internal/v1/directory", get(directory))
            .with_state(Arc::clone(&self.inner));
        let tenant_app = Router::new()
            .route("/{*rest}", any(tenant))
            .with_state(Arc::clone(&self.inner));
        let g = UnixListener::bind(self.run_dir.join("gate.sock")).expect("bind gate.sock");
        let t = UnixListener::bind(self.run_dir.join("tenant.sock")).expect("bind tenant.sock");
        let mut tasks = self.tasks.lock().expect("lock");
        tasks.push(tokio::spawn(async move {
            let _ = axum::serve(g, gate).await;
        }));
        tasks.push(tokio::spawn(async move {
            let _ = axum::serve(t, tenant_app).await;
        }));
    }

    /// Stops serving and removes both sockets.
    pub(crate) async fn stop(&self) {
        self.inner
            .stops
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        for task in self.tasks.lock().expect("lock").drain(..) {
            task.abort();
        }
        for name in ["gate.sock", "tenant.sock"] {
            let _ = std::fs::remove_file(self.run_dir.join(name));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    /// Changes the directory; parked polls are answered at once.
    pub(crate) fn update(&self, change: impl FnOnce(&mut Dir)) {
        self.inner.dir.send_modify(change);
    }

    /// Makes the next directory answer wait, once its body is decided,
    /// until `release` is notified.
    pub(crate) fn hold_next_answer(&self, release: Arc<Notify>) {
        *self.inner.hold.lock().expect("lock") = Some(release);
    }

    /// Makes `tenant.sock` answer with `answer` from now on (`None`: its
    /// usual 200).
    pub(crate) fn set_tenant_answer(&self, answer: Option<TenantAnswer>) {
        *self.inner.tenant_answer.lock().expect("lock") = answer;
    }

    pub(crate) fn queries(&self) -> Vec<HashMap<String, String>> {
        self.inner.queries.lock().expect("lock").clone()
    }

    pub(crate) fn tenant_requests(&self) -> Vec<TenantRequest> {
        self.inner.tenant.lock().expect("lock").clone()
    }

    /// Waits until a directory request satisfies `pred`, returning it.
    pub(crate) async fn wait_query(
        &self,
        within: Duration,
        pred: impl Fn(&HashMap<String, String>) -> bool,
    ) -> Option<HashMap<String, String>> {
        self.wait_query_since(0, within, pred).await
    }

    /// As [`wait_query`](Self::wait_query), among requests from index
    /// `since` on.
    pub(crate) async fn wait_query_since(
        &self,
        since: usize,
        within: Duration,
        pred: impl Fn(&HashMap<String, String>) -> bool,
    ) -> Option<HashMap<String, String>> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if let Some(q) = self
                .queries()
                .into_iter()
                .skip(since)
                .rev()
                .find(|q| pred(q))
            {
                return Some(q);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

// --------------------------------------------------------------------- log

/// A shared buffer the request log is written to.
#[derive(Debug, Clone, Default)]
pub(crate) struct LogCapture(pub Arc<Mutex<Vec<u8>>>);

impl Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogCapture {
    pub(crate) fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("lock").clone()).expect("log is utf-8")
    }
}

// ----------------------------------------------------------------- harness

/// A gate with a recording upstream and a stand-in controller.
pub(crate) struct Harness {
    pub(crate) gate: Option<GateHandle>,
    pub(crate) addr: SocketAddr,
    pub(crate) upstream: Upstream,
    pub(crate) controller: Controller,
    pub(crate) clock: ManualClock,
    pub(crate) log: LogCapture,
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) a: NostrSecretKey,
    pub(crate) b: NostrSecretKey,
    pub(crate) c: NostrSecretKey,
}

/// Options for [`Harness::start_with`].
pub(crate) fn options(
    upstream: &Upstream,
    run_dir: &Path,
    clock: &ManualClock,
    log: &LogCapture,
) -> GateOptions {
    GateOptions::new(upstream.addr.to_string(), run_dir)
        .with_listen("127.0.0.1:0".parse().expect("addr"))
        .with_clock(clock.clone())
        .with_log_writer(log.clone())
        .with_reconnect_backoff_max(Duration::from_millis(100))
}

impl Harness {
    /// A, B active; C not a member.
    pub(crate) async fn start() -> Self {
        Self::start_with(|o| o, |_| {}).await
    }

    pub(crate) async fn start_with(
        opts: impl FnOnce(GateOptions) -> GateOptions,
        dir_change: impl FnOnce(&mut Dir),
    ) -> Self {
        let (key_a, key_b, key_c) = (key(1), key(2), key(3));
        let tmp = tempfile::tempdir().expect("tempdir");
        let upstream = Upstream::start().await;
        let mut dir = Dir::new(vec![(pk(&key_a), "active"), (pk(&key_b), "active")]);
        dir_change(&mut dir);
        let controller = Controller::start(tmp.path(), dir);
        // The gate starts ten seconds before T0 and the clock is then set to
        // T0: a request signed at T0 is past the start guard, which holds
        // pod mutations dated within 5 s of the start (`decisions.rs`).
        let clock = ManualClock::new(T0 - 10);
        let log = LogCapture::default();
        let gate = stratum_gate::start(opts(options(&upstream, tmp.path(), &clock, &log)))
            .await
            .expect("gate starts");
        clock.set(T0);
        let addr = gate.local_addr();
        let h = Self {
            gate: Some(gate),
            addr,
            upstream,
            controller,
            clock,
            log,
            _dir: tmp,
            a: key_a,
            b: key_b,
            c: key_c,
        };
        h.wait_directory().await;
        h
    }

    /// Waits until the gate holds a directory (an unsigned pod read gets
    /// 401 rather than 503).
    pub(crate) async fn wait_directory(&self) {
        let target = format!("/pods/{}/", pk(&self.a));
        for _ in 0..250 {
            let r = send(self.addr, &get_req(&target, None)).await;
            if r.status != 503 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("gate never received a directory");
    }

    /// Waits until the gate has reserved a request body from its budget,
    /// that is until some request has passed every decision on its head and
    /// is reading its body.
    pub(crate) async fn wait_body_read(&self) {
        let gate = self.gate.as_ref().expect("gate running");
        for _ in 0..500 {
            if gate.body_bytes_reserved() > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the gate never began reading the body");
    }

    pub(crate) fn now(&self) -> u64 {
        use stratum_gate::Clock as _;
        self.clock.now().as_secs()
    }

    /// A signed GET by `key` of `target`, closing the connection.
    pub(crate) fn signed_get(&self, key: &NostrSecretKey, target: &str) -> Vec<u8> {
        get_req(target, Some(&sign(key, "GET", target, None, self.now())))
    }

    /// A signed PUT by `key` of `body` at `target`, closing the connection.
    pub(crate) fn signed_put(&self, key: &NostrSecretKey, target: &str, body: &[u8]) -> Vec<u8> {
        put_req(
            target,
            &sign(key, "PUT", target, Some(body), self.now()),
            body,
        )
    }
}

pub(crate) fn get_req(target: &str, auth: Option<&str>) -> Vec<u8> {
    let mut r = format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n");
    if let Some(auth) = auth {
        r.push_str("Authorization: ");
        r.push_str(auth);
        r.push_str("\r\n");
    }
    r.push_str("\r\n");
    r.into_bytes()
}

pub(crate) fn put_req(target: &str, auth: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!(
        "PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nAuthorization: {auth}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    r.extend_from_slice(body);
    r
}

// ------------------------------------------------------------------ client

/// A response read off the wire.
#[derive(Debug, Clone)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn error_code(&self) -> String {
        let v: serde_json::Value = serde_json::from_slice(&self.body).expect("error body is json");
        v["error"]["code"].as_str().expect("code").to_owned()
    }
}

/// Parses one response from `raw` (which holds the whole connection).
pub(crate) fn parse_reply(raw: &[u8]) -> Option<Reply> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.to_owned(), v.trim().to_owned()))
        .collect();
    let rest = &raw[end + 4..];
    let chunked = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("transfer-encoding") && v == "chunked");
    let body = if chunked {
        let mut out = Vec::new();
        let mut r = rest;
        loop {
            let pos = r.windows(2).position(|w| w == b"\r\n")?;
            let size = usize::from_str_radix(std::str::from_utf8(&r[..pos]).ok()?, 16).ok()?;
            r = &r[pos + 2..];
            if size == 0 {
                break;
            }
            out.extend_from_slice(&r[..size]);
            r = &r[size + 2..];
        }
        out
    } else if let Some(len) = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
    {
        if status == 204 || rest.len() < len {
            rest.to_vec()
        } else {
            rest[..len].to_vec()
        }
    } else {
        rest.to_vec()
    };
    Some(Reply {
        status,
        headers,
        body,
    })
}

/// Writes `bytes` on a new connection and reads until the gate closes it.
pub(crate) async fn send(addr: SocketAddr, bytes: &[u8]) -> Reply {
    let raw = send_raw(addr, bytes).await;
    parse_reply(&raw)
        .unwrap_or_else(|| panic!("no response to {:?}", String::from_utf8_lossy(bytes)))
}

/// Writes `bytes` on a new connection and reads until the gate closes it.
/// Fails the test if the gate neither closes within 10 s nor ends the
/// connection cleanly, so a test that expects "closed with no answer"
/// cannot pass against a gate that simply never answers.
pub(crate) async fn send_raw(addr: SocketAddr, bytes: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).await.expect("connect to gate");
    stream.write_all(bytes).await.expect("write");
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "the gate did not close within 10 s; read so far: {:?}",
                String::from_utf8_lossy(&raw)
            )
        })
        .unwrap_or_else(|err| panic!("reading the gate's answer failed: {err}"));
    raw
}

/// Writes `raw` in two parts with the directory or clock changed in
/// between: everything but the last `tail` bytes; then a wait until the
/// gate has reserved the body from its budget, which it does only after
/// every decision on the head and immediately before reading the body;
/// then `between` (which moves the clock or applies a revision, and may
/// send other requests); then the last `tail` bytes. Returns the reply
/// once the gate closes.
///
/// The wait matters: if `between` ran before the gate judged the head, the
/// head's own checks would see the change and a test could pass for the
/// wrong reason. Each caller also asserts something only the after-body
/// path produces (its log decision or its `bytes_in`).
pub(crate) async fn send_split(
    h: &Harness,
    raw: &[u8],
    tail: usize,
    between: impl std::future::Future<Output = ()>,
) -> Reply {
    let split = raw.len() - tail;
    let mut stream = TcpStream::connect(h.addr).await.expect("connect to gate");
    stream.write_all(&raw[..split]).await.expect("write head");
    h.wait_body_read().await;
    between.await;
    stream.write_all(&raw[split..]).await.expect("write tail");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut buf))
        .await
        .expect("the gate closes within 10 s")
        .expect("read the reply");
    parse_reply(&buf).expect("a reply")
}
