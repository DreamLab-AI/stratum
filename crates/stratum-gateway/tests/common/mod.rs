//! Shared by the integration tests: a stand-in upstream in the test process,
//! a client for a member's socket, a gateway in a scratch directory, and a
//! capture of everything the gateway logs.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "each test binary uses a different part of this module"
)]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::io::Write;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, UNIX_EPOCH};

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use stratum_gateway::{Clock, Config, Gateway, StartError};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::mpsc;

/// Two members.
pub const ALICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// See [`ALICE`].
pub const BOB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// Every key in these tests holds this, so one search finds a leak of any.
pub const KEY_MARK: &str = "KEYMARK";
/// Every request and answer body in these tests holds this.
pub const BODY_MARK: &str = "BODYMARK";
/// 2026-12-08T12:00:00Z.
pub const NOON: u64 = 1_796_731_200;

/// One request the stand-in upstream received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
    /// The body as the bytes that arrived, for what a parsed value hides
    /// (a repeated key).
    pub text: String,
}

/// What the stand-in answers.
#[derive(Debug, Clone)]
pub enum Canned {
    /// One body, after a delay.
    Whole {
        status: u16,
        content_type: &'static str,
        body: Vec<u8>,
        delay: Duration,
    },
    /// Server-sent events, one piece at a time with a gap between, then
    /// either the end or silence.
    Stream {
        pieces: Vec<Vec<u8>>,
        gap: Duration,
        then_hang: bool,
    },
    /// A 200 answer that says it is gzip-compressed, though none was asked
    /// for.
    Compressed(Vec<u8>),
    /// No answer at all.
    Hang,
}

impl Canned {
    pub fn json(status: u16, body: &Value) -> Self {
        Self::Whole {
            status,
            content_type: "application/json",
            body: serde_json::to_vec(body).expect("serialises"),
            delay: Duration::ZERO,
        }
    }

    pub fn stream(pieces: &[&str]) -> Self {
        Self::Stream {
            pieces: pieces.iter().map(|p| p.as_bytes().to_vec()).collect(),
            gap: Duration::from_millis(5),
            then_hang: false,
        }
    }
}

/// A body fed from a channel, so the stand-in can stream and stall.
struct Pieces(mpsc::Receiver<Bytes>);

impl Body for Pieces {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|piece| piece.map(|piece| Ok(Frame::data(piece))))
    }
}

type Handler = Arc<dyn Fn(&Seen) -> Canned + Send + Sync>;

/// A stand-in upstream on a loopback port.
pub struct Fake {
    pub addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    groups: Arc<Mutex<Vec<rustls::NamedGroup>>>,
}

impl Fake {
    /// Plain HTTP.
    pub async fn start(handler: impl Fn(&Seen) -> Canned + Send + Sync + 'static) -> Self {
        Self::start_with(handler, None).await
    }

    /// TLS with the given certificate chain and key.
    pub async fn start_tls(
        handler: impl Fn(&Seen) -> Canned + Send + Sync + 'static,
        acceptor: tokio_rustls::TlsAcceptor,
    ) -> Self {
        Self::start_with(handler, Some(acceptor)).await
    }

    async fn start_with(
        handler: impl Fn(&Seen) -> Canned + Send + Sync + 'static,
        tls: Option<tokio_rustls::TlsAcceptor>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler: Handler = Arc::new(handler);
        let record = Arc::clone(&seen);
        let groups = Arc::new(Mutex::new(Vec::new()));
        let negotiated = Arc::clone(&groups);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let handler = Arc::clone(&handler);
                let record = Arc::clone(&record);
                let negotiated = Arc::clone(&negotiated);
                let tls = tls.clone();
                tokio::spawn(async move {
                    match tls {
                        None => serve_one(stream, handler, record).await,
                        Some(acceptor) => {
                            if let Ok(secured) = acceptor.accept(stream).await {
                                let group = secured.get_ref().1.negotiated_key_exchange_group();
                                negotiated
                                    .lock()
                                    .expect("groups lock")
                                    .push(group.expect("a key exchange group").name());
                                serve_one(secured, handler, record).await;
                            }
                        }
                    }
                });
            }
        });
        Self { addr, seen, groups }
    }

    /// The key exchange group of every TLS handshake completed so far.
    pub fn groups(&self) -> Vec<rustls::NamedGroup> {
        self.groups.lock().expect("groups lock").clone()
    }

    /// Every request received so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("seen lock").clone()
    }

    pub fn count(&self) -> usize {
        self.seen.lock().expect("seen lock").len()
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

async fn serve_one<S>(stream: S, handler: Handler, record: Arc<Mutex<Vec<Seen>>>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request: Request<Incoming>| {
        let handler = Arc::clone(&handler);
        let record = Arc::clone(&record);
        async move {
            let (parts, body) = request.into_parts();
            let bytes = body
                .collect()
                .await
                .map(http_body_util::Collected::to_bytes)
                .unwrap_or_default();
            let seen = Seen {
                path: parts
                    .uri
                    .path_and_query()
                    .map(|p| p.as_str().to_owned())
                    .unwrap_or_default(),
                headers: parts
                    .headers
                    .iter()
                    .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                    .collect(),
                body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                text: String::from_utf8_lossy(&bytes).into_owned(),
            };
            record.lock().expect("seen lock").push(seen.clone());
            let (pieces, body) = mpsc::channel(64);
            let mut response = Response::new(Pieces(body));
            match handler(&seen) {
                Canned::Hang => std::future::pending::<()>().await,
                Canned::Compressed(body) => {
                    let headers = response.headers_mut();
                    headers.insert(
                        "content-type",
                        "application/json".parse().expect("a header"),
                    );
                    headers.insert("content-encoding", "gzip".parse().expect("a header"));
                    let _ = pieces.send(Bytes::from(body)).await;
                }
                Canned::Whole {
                    status,
                    content_type,
                    body,
                    delay,
                } => {
                    tokio::time::sleep(delay).await;
                    *response.status_mut() = status.try_into().expect("a status");
                    response
                        .headers_mut()
                        .insert("content-type", content_type.parse().expect("a header"));
                    let _ = pieces.send(Bytes::from(body)).await;
                }
                Canned::Stream {
                    pieces: parts,
                    gap,
                    then_hang,
                } => {
                    response.headers_mut().insert(
                        "content-type",
                        "text/event-stream".parse().expect("a header"),
                    );
                    tokio::spawn(async move {
                        for part in parts {
                            if pieces.send(Bytes::from(part)).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(gap).await;
                        }
                        if then_hang {
                            pieces.closed().await;
                        }
                    });
                }
            }
            Ok::<_, Infallible>(response)
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

/// What a member's client got back.
#[derive(Debug)]
pub struct Got {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// The body ended in an error instead of its end.
    pub cut: bool,
}

impl Got {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The gateway's refusal code.
    pub fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

/// One request on a member's socket.
pub async fn call(
    socket: &Path,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Got {
    let stream = UnixStream::connect(socket)
        .await
        .unwrap_or_else(|e| panic!("connect {}: {e}", socket.display()));
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake::<_, Full<Bytes>>(TokioIo::new(stream))
            .await
            .expect("handshake");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let bytes = body.map_or_else(Vec::new, |b| serde_json::to_vec(b).expect("serialises"));
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "gateway");
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request
        .body(Full::new(Bytes::from(bytes)))
        .expect("a request");
    let response = sender.send_request(request).await.expect("an answer");
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
        .collect();
    let mut incoming = response.into_body();
    let mut body = Vec::new();
    let mut cut = false;
    while let Some(frame) = incoming.frame().await {
        let Ok(frame) = frame else {
            cut = true;
            break;
        };
        if let Ok(data) = frame.into_data() {
            body.extend_from_slice(&data);
        }
    }
    Got {
        status,
        headers,
        body,
        cut,
    }
}

pub async fn post(socket: &Path, path: &str, body: &Value) -> Got {
    call(socket, "POST", path, &[], Some(body)).await
}

pub async fn get(socket: &Path, path: &str) -> Got {
    call(socket, "GET", path, &[], None).await
}

/// Writes `request` to the socket as it is and returns everything read back.
pub async fn raw(socket: &Path, request: &[u8]) -> String {
    let mut stream = UnixStream::connect(socket).await.expect("connect");
    // The gateway may answer and close before the whole request is written.
    let _ = stream.write_all(request).await;
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer)).await;
    String::from_utf8_lossy(&answer).into_owned()
}

/// Writes the head of a POST declaring `length` body bytes and sends none of
/// them, so the request stays half-sent for as long as the stream is kept.
pub async fn half_sent(socket: &Path, path: &str, length: usize) -> UnixStream {
    let mut stream = UnixStream::connect(socket).await.expect("connect");
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: gateway\r\ncontent-type: application/json\r\n\
         content-length: {length}\r\n\r\n"
    );
    stream
        .write_all(head.as_bytes())
        .await
        .expect("write the head");
    stream
}

/// Sends a whole POST and returns the open stream without reading the
/// answer, so the test can read part of it, or none, and go away.
pub async fn send_only(socket: &Path, path: &str, body: &Value) -> UnixStream {
    let bytes = serde_json::to_vec(body).expect("serialises");
    let mut stream = half_sent(socket, path, bytes.len()).await;
    stream.write_all(&bytes).await.expect("write the body");
    stream
}

/// A scratch directory with a short path: a member's socket path must fit
/// in 107 bytes, 78 of which are the member and the file name.
pub fn scratch() -> TempDir {
    tempfile::Builder::new()
        .prefix("g")
        .tempdir_in("/tmp")
        .expect("a scratch directory in /tmp")
}

/// A member's socket in a scratch directory.
pub fn socket(dir: &Path, member: &str) -> PathBuf {
    dir.join("s").join(member).join("gateway.sock")
}

/// Writes a key file, mode 0600, and returns its path.
pub fn key_file(dir: &Path, name: &str, key: &str) -> String {
    let path = dir.join(format!("{name}.key"));
    std::fs::write(&path, format!("{key}\n")).expect("write key");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    path.display().to_string()
}

/// Writes the consent file: `(member, route, data_class, upstream)` each.
pub fn write_consent(dir: &Path, records: &[(&str, &str, &str, &str)]) {
    let records: Vec<String> = records
        .iter()
        .map(|(member, route, class, upstream)| {
            format!(
                "\n[[consent]]\nmember = \"{member}\"\nroute = \"{route}\"\n\
                 data_class = \"{class}\"\nupstream = \"{upstream}\"\n"
            )
        })
        .collect();
    let text = format!(
        "schema = \"stratum-gateway-consent/1\"\n{}",
        records.concat()
    );
    // Written beside and renamed, so the gateway never reads half a file.
    let staged = dir.join("consent.toml.new");
    std::fs::write(&staged, text).expect("write consent");
    std::fs::rename(&staged, dir.join("consent.toml")).expect("rename consent");
}

/// The configuration text for a scratch directory: its directories, the
/// consent file if one was written, then `body`.
pub fn config_text(dir: &Path, body: &str) -> String {
    let at = dir.display();
    let optional = |file: &str, setting: &str| {
        if dir.join(file).exists() {
            format!("{setting} = \"{at}/{file}\"\n")
        } else {
            String::new()
        }
    };
    format!(
        "socket_dir = \"{at}/s\"\nstate_dir = \"{at}/state\"\n{}{}{body}",
        optional("ca.pem", "ca_file"),
        optional("consent.toml", "consent_file"),
    )
}

/// A clock the test moves.
#[derive(Clone)]
pub struct Now(Arc<AtomicU64>);

impl Now {
    pub fn noon() -> Self {
        Self(Arc::new(AtomicU64::new(NOON)))
    }

    pub fn advance(&self, secs: u64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }

    pub fn clock(&self) -> Clock {
        let now = Arc::clone(&self.0);
        Clock::from_fn(move || UNIX_EPOCH + Duration::from_secs(now.load(Ordering::SeqCst)))
    }
}

/// Starts a gateway under the tests' rules (a `remote` route may be a
/// stand-in on loopback).
pub fn try_start(dir: &Path, body: &str, now: &Now) -> Result<Gateway, StartError> {
    capture_logs();
    Gateway::start_with_clock(test_config(dir, body), now.clock())
}

/// The configuration for a scratch directory, under the tests' rules.
pub fn test_config(dir: &Path, body: &str) -> Config {
    match Config::parse_for_tests(&config_text(dir, body)) {
        Ok(config) => config,
        Err(error) => panic!("test configuration: {error}"),
    }
}

pub fn start(dir: &Path, body: &str, now: &Now) -> Gateway {
    try_start(dir, body, now).unwrap_or_else(|e| panic!("start: {e}"))
}

/// A route's TOML. `extra` is further lines of the table.
pub fn route(name: &str, api: &str, locality: &str, base_url: &str, extra: &str) -> String {
    format!(
        "\n[[route]]\nname = \"{name}\"\nbase_url = \"{base_url}\"\napi = \"{api}\"\n\
         locality = \"{locality}\"\ndata_class = \"internal\"\n{extra}\n"
    )
}

/// A member's TOML. `budgets` is the text of its `[[member.budget]]` tables.
pub fn member(id: &str, routes: &[&str], budgets: &str) -> String {
    let routes: Vec<String> = routes.iter().map(|r| format!("\"{r}\"")).collect();
    format!(
        "\n[[member]]\nid = \"{id}\"\nroutes = [{}]\n{budgets}\n",
        routes.join(", ")
    )
}

/// An `OpenAI`-style answer reporting `input` and `output` tokens.
pub fn openai_answer(input: u64, output: u64) -> Value {
    serde_json::json!({
        "id": "chatcmpl-1",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": BODY_MARK}}],
        "usage": {"prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output},
    })
}

/// A chat request for `model`.
pub fn chat(model: &str) -> Value {
    serde_json::json!({
        "model": model,
        "max_tokens": 100,
        "messages": [{"role": "user", "content": BODY_MARK}],
    })
}

/// The member's usage rows for today.
pub async fn usage_today(socket: &Path) -> Value {
    get(socket, "/stratum/usage").await.json()["day"]["usage"].clone()
}

/// Waits until `check` holds, for at most five seconds. Settlement happens
/// just after an answer is written, so a reader may be a moment early.
pub async fn eventually<F, Fut>(what: &str, check: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..250 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never happened: {what}");
}

#[derive(Clone)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static LOGS: OnceLock<LogBuffer> = OnceLock::new();

/// Sends everything the gateway logs in this test binary, at every level,
/// into one buffer.
pub fn capture_logs() {
    LOGS.get_or_init(|| {
        let buffer = LogBuffer(Arc::new(Mutex::new(Vec::new())));
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("one subscriber");
        buffer
    });
}

/// Everything logged so far by every test in this binary.
pub fn logs() -> String {
    let buffer = LOGS.get().expect("capture_logs was called");
    String::from_utf8_lossy(&buffer.0.lock().expect("log lock")).into_owned()
}
