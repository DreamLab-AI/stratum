//! Test harness: an in-process server on its own runtime and an ephemeral
//! loopback port, a raw HTTP/1.1 client (so `Host` and `Origin` are fully
//! controllable), fixed signing keys, a global tracing capture and the
//! bootstrap flow.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use stratum_controller::{BootError, ManualClock, ServeOptions, ServerHandle};
use stratum_node_core::{DidNostr, ExpectedRequest, NostrSecretKey, UnixTime};
use stratum_store::Store;
use tempfile::TempDir;

/// The fixed start time of every test clock.
pub(crate) const T0: u64 = 1_764_720_000;

/// BIP-340 test vector secret key 1, used as the administrator.
pub(crate) const ADMIN_HEX: &str =
    "b7e151628aed2a6abf7158809cf4f3c762e7160f38b4da56a784d9045190cfef";
/// BIP-340 test vector secret key 2, used as an unrelated second key.
pub(crate) const OTHER_HEX: &str =
    "c90fdaa22168c234c4c6628b80dc1cd129024e088a67cc74020bbea63b14e5c9";
/// BIP-340 test vector secret key 3, used as a third key.
pub(crate) const THIRD_HEX: &str =
    "0b432b2677937381aef05bb02a66ecd012773062cf3fa2549e44f58ed2401710";

pub(crate) fn key(hex: &str) -> NostrSecretKey {
    NostrSecretKey::from_hex(hex).expect("test vector key parses")
}

pub(crate) fn admin() -> NostrSecretKey {
    key(ADMIN_HEX)
}

pub(crate) fn other() -> NostrSecretKey {
    key(OTHER_HEX)
}

static AUX: AtomicU64 = AtomicU64::new(1);

/// Signs a request; every call uses fresh auxiliary bytes, so two calls give
/// two distinct events.
pub(crate) fn sign(
    key: &NostrSecretKey,
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    at: u64,
) -> String {
    let mut aux = [0u8; 32];
    aux[..8].copy_from_slice(&AUX.fetch_add(1, Ordering::SeqCst).to_be_bytes());
    key.sign_request(
        &ExpectedRequest::new(method, url, body),
        UnixTime::from_secs(at),
        &aux,
    )
    .expect("signing succeeds")
}

// ---------------------------------------------------------------- capture

static CAPTURE: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();
static INIT: Once = Once::new();

struct CaptureWriter;

impl std::io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        CAPTURE
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .expect("capture lock")
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Installs one global subscriber at TRACE level writing into a buffer.
pub(crate) fn init_capture() {
    INIT.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_writer(|| CaptureWriter)
            .with_max_level(tracing::Level::TRACE)
            .try_init();
    });
}

/// Everything every test has logged so far.
pub(crate) fn captured() -> Vec<u8> {
    CAPTURE
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("capture lock")
        .clone()
}

// ---------------------------------------------------------------- http

/// A raw request.
#[derive(Debug, Clone)]
pub(crate) struct Req {
    pub(crate) method: String,
    pub(crate) path: String,
    /// `None` sends the server's own address; `Some("")` omits the header.
    pub(crate) host: Option<String>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

impl Req {
    pub(crate) fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_owned(),
            path: path.to_owned(),
            host: None,
            headers: Vec::new(),
            body: None,
        }
    }

    pub(crate) fn get(path: &str) -> Self {
        Self::new("GET", path)
    }

    /// A POST with a JSON content type.
    pub(crate) fn post(path: &str, body: &[u8]) -> Self {
        Self::new("POST", path)
            .header("Content-Type", "application/json")
            .body(body)
    }

    #[must_use]
    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub(crate) fn host(mut self, host: &str) -> Self {
        self.host = Some(host.to_owned());
        self
    }

    #[must_use]
    pub(crate) fn body(mut self, body: &[u8]) -> Self {
        self.body = Some(body.to_vec());
        self
    }
}

/// A parsed response.
#[derive(Debug, Clone)]
pub(crate) struct Resp {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Resp {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| {
            panic!(
                "response is not JSON: {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `error.code` of an error response.
    pub(crate) fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size_text = String::from_utf8_lossy(&data[..pos]).into_owned();
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("0").trim(), 16)
            .expect("chunk size");
        data = &data[pos + 2..];
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// Sends one request on a fresh connection and reads the whole response.
pub(crate) fn send(addr: SocketAddr, req: &Req) -> Resp {
    let mut stream = TcpStream::connect(addr).expect("connect to server");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set timeout");
    let mut head = format!("{} {} HTTP/1.1\r\n", req.method, req.path);
    match req.host.as_deref() {
        None => {
            let _ = write!(head, "Host: {addr}\r\n");
        }
        Some("") => {}
        Some(host) => {
            let _ = write!(head, "Host: {host}\r\n");
        }
    }
    head.push_str("Connection: close\r\n");
    for (name, value) in &req.headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if let Some(body) = &req.body {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    if let Some(body) = &req.body {
        bytes.extend_from_slice(body);
    }
    // The server may answer and close before reading an oversized body.
    let _ = stream.write_all(&bytes);
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("incomplete response: {}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .expect("status line");
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let rest = &raw[split + 4..];
    let chunked = headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case("transfer-encoding") && v.contains("chunked"));
    let body = if chunked {
        dechunk(rest)
    } else {
        rest.to_vec()
    };
    Resp {
        status,
        headers,
        body,
    }
}

// ---------------------------------------------------------------- server

/// An in-process `stratum-signer` serving a v2 keystore on two Unix sockets.
pub(crate) struct TestSigner {
    pub(crate) keys: PathBuf,
    pub(crate) admin_sock: PathBuf,
    pub(crate) app_sock: PathBuf,
    pub(crate) node_did: DidNostr,
    server: Option<stratum_signer::server::Server>,
}

impl TestSigner {
    pub(crate) fn start(keys: PathBuf, admin_sock: PathBuf, app_sock: PathBuf) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        if !keys.exists() {
            std::fs::create_dir_all(&keys).expect("create keys dir");
            std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700))
                .expect("chmod keys dir");
        }
        let custody =
            std::sync::Arc::new(stratum_signer::Custody::open(&keys).expect("open signer custody"));
        let node_did = custody.node_did();
        let admin = stratum_signer::server::bind_socket(&admin_sock).expect("bind admin sock");
        let app = stratum_signer::server::bind_socket(&app_sock).expect("bind app sock");
        let server = stratum_signer::server::Server::start(&custody, admin, app)
            .expect("start signer server");
        Self {
            keys,
            admin_sock,
            app_sock,
            node_did,
            server: Some(server),
        }
    }

    pub(crate) fn set_recipients(&self, recipients: &[String]) {
        let parsed: Vec<stratum_signer::PqRecipient> = recipients
            .iter()
            .map(|r| r.parse().expect("valid pq recipient"))
            .collect();
        stratum_signer::set_recipients(&self.keys, &parsed).expect("set signer recipients");
    }

    pub(crate) fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let custody = std::sync::Arc::new(
            stratum_signer::Custody::open(&self.keys).expect("reopen signer custody"),
        );
        self.node_did = custody.node_did();
        let admin =
            stratum_signer::server::bind_socket(&self.admin_sock).expect("rebind admin sock");
        let app = stratum_signer::server::bind_socket(&self.app_sock).expect("rebind app sock");
        self.server = Some(
            stratum_signer::server::Server::start(&custody, admin, app)
                .expect("restart signer server"),
        );
    }
}

impl Drop for TestSigner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A temporary node volume: `state/`, `backups/`, `keys/` and a running
/// `stratum-signer` side by side.
///
/// `signer` is declared before `dir` so its sockets are shut down while the
/// temporary directory still exists.
pub(crate) struct Volume {
    pub(crate) signer: TestSigner,
    pub(crate) dir: TempDir,
    pub(crate) state: PathBuf,
    pub(crate) backups: PathBuf,
}

impl Volume {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        let backups = dir.path().join("backups");
        let keys = dir.path().join("keys");
        let admin_sock = dir.path().join("signer-admin.sock");
        let app_sock = dir.path().join("signer-app.sock");
        let signer = TestSigner::start(keys, admin_sock, app_sock);
        Self {
            signer,
            dir,
            state,
            backups,
        }
    }

    pub(crate) fn signer_admin(&self) -> &Path {
        &self.signer.admin_sock
    }

    pub(crate) fn set_signer_recipients(&self, recipients: &[String]) {
        self.signer.set_recipients(recipients);
    }
}

/// A running in-process server.
pub(crate) struct Server {
    rt: Option<tokio::runtime::Runtime>,
    handle: Option<ServerHandle>,
    pub(crate) addr: SocketAddr,
    pub(crate) clock: ManualClock,
    pub(crate) state: PathBuf,
    pub(crate) node_did: DidNostr,
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

pub(crate) fn loopback0() -> SocketAddr {
    "127.0.0.1:0".parse().expect("address")
}

impl Server {
    /// Starts a server with `options`, on `127.0.0.1:0` unless the options
    /// say otherwise.
    pub(crate) fn try_start_with(
        options: ServeOptions,
        clock: &ManualClock,
    ) -> Result<Self, BootError> {
        init_capture();
        let rt = runtime();
        let state = options.state_dir().to_path_buf();
        let handle = rt.block_on(stratum_controller::start(options.with_clock(clock.clone())))?;
        Ok(Self {
            addr: handle.local_addr(),
            node_did: handle.node_did(),
            handle: Some(handle),
            rt: Some(rt),
            clock: clock.clone(),
            state,
        })
    }

    /// Starts a server on the system clock, for clients that sign with the
    /// wall clock.
    pub(crate) fn try_start_system_clock(options: ServeOptions) -> Result<Self, BootError> {
        init_capture();
        let rt = runtime();
        let state = options.state_dir().to_path_buf();
        let handle = rt.block_on(stratum_controller::start(options))?;
        Ok(Self {
            addr: handle.local_addr(),
            node_did: handle.node_did(),
            handle: Some(handle),
            rt: Some(rt),
            clock: ManualClock::new(T0),
            state,
        })
    }

    pub(crate) fn try_start(
        state: &Path,
        signer_admin: &Path,
        clock: &ManualClock,
    ) -> Result<Self, BootError> {
        Self::try_start_with(
            ServeOptions::new(state, signer_admin).with_listen(loopback0()),
            clock,
        )
    }

    pub(crate) fn start(state: &Path, signer_admin: &Path, clock: &ManualClock) -> Self {
        Self::try_start(state, signer_admin, clock)
            .unwrap_or_else(|err| panic!("server start: {err:?}"))
    }

    /// A fresh volume and server at [`T0`].
    pub(crate) fn fresh() -> (Volume, Self) {
        let volume = Volume::new();
        let server = Self::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
        (volume, server)
    }

    pub(crate) fn now(&self) -> u64 {
        stratum_controller::Clock::now(&self.clock).as_secs()
    }

    pub(crate) fn host(&self) -> String {
        self.addr.to_string()
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    pub(crate) fn send(&self, req: &Req) -> Resp {
        send(self.addr, req)
    }

    pub(crate) fn get(&self, path: &str) -> Resp {
        self.send(&Req::get(path))
    }

    pub(crate) fn post(&self, path: &str, body: &[u8]) -> Resp {
        self.send(&Req::post(path, body))
    }

    /// A signed GET request at the server's current time.
    pub(crate) fn signed_get(&self, key: &NostrSecretKey, path: &str) -> Req {
        let auth = sign(key, "GET", &self.url(path), None, self.now());
        Req::get(path).header("Authorization", &auth)
    }

    /// A signed JSON POST request at the server's current time.
    pub(crate) fn signed_post(&self, key: &NostrSecretKey, path: &str, body: &[u8]) -> Req {
        let auth = sign(key, "POST", &self.url(path), Some(body), self.now());
        Req::post(path, body).header("Authorization", &auth)
    }

    /// The `Debug` text of the running server's handle.
    pub(crate) fn handle_debug(&self) -> String {
        format!("{:?}", self.handle)
    }

    /// Stops the server and its runtime.
    pub(crate) fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let (Some(rt), Some(handle)) = (self.rt.as_ref(), self.handle.take()) {
            let _ = rt.block_on(handle.shutdown());
        }
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(5));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------- flows

pub(crate) fn read_token(state: &Path) -> String {
    let text = std::fs::read_to_string(state.join("bootstrap-token")).expect("token file");
    text.trim_end().to_owned()
}

/// The initial changes most tests claim with: a backup directory inside the
/// test volume and a node name.
pub(crate) fn initial_changes(volume: &Volume) -> Value {
    json!([
        {"path": "storage.backup_dir", "value": volume.backups.to_str().expect("utf-8 path")},
        {"path": "node.name", "value": "test-node"}
    ])
}

pub(crate) fn challenge(server: &Server, claimant: &DidNostr, base: u64, changes: &Value) -> Resp {
    let body = json!({"did": claimant.to_string(), "base_revision": base, "changes": changes});
    server.post("/api/v1/bootstrap/challenge", body.to_string().as_bytes())
}

/// A signed claim request for the issued challenge `issued`.
pub(crate) fn claim_request(
    server: &Server,
    key: &NostrSecretKey,
    issued: &Value,
    token: Option<&str>,
) -> Req {
    let body = issued["claim_body"]
        .as_str()
        .expect("claim body")
        .as_bytes();
    let mut req = server.signed_post(key, "/api/v1/bootstrap/claim", body);
    if let Some(token) = token {
        req = req.header("Stratum-Bootstrap-Token", token);
    }
    req
}

/// Challenges and claims as `key` with `changes`; asserts success.
pub(crate) fn bind_with(server: &Server, key: &NostrSecretKey, changes: &Value) -> Value {
    let token = read_token(&server.state);
    let issued = challenge(server, &key.public(), 0, changes);
    assert_eq!(issued.status, 200, "challenge: {}", issued.text());
    let claimed = server.send(&claim_request(server, key, &issued.json(), Some(&token)));
    assert_eq!(claimed.status, 200, "claim: {}", claimed.text());
    claimed.json()
}

/// Binds the administrator with [`initial_changes`].
pub(crate) fn bind(server: &Server, volume: &Volume) -> Value {
    bind_with(server, &admin(), &initial_changes(volume))
}

pub(crate) fn apply_body(server: &Server, base: u64, op: &str, changes: &Value) -> Vec<u8> {
    json!({"node": server.node_did.to_string(), "operation_id": op, "base_revision": base, "changes": changes})
        .to_string()
        .into_bytes()
}

pub(crate) fn apply(
    server: &Server,
    key: &NostrSecretKey,
    base: u64,
    op: &str,
    changes: &Value,
) -> Resp {
    let body = apply_body(server, base, op, changes);
    server.send(&server.signed_post(key, "/api/v1/config/apply", &body))
}

pub(crate) fn backup_body(server: &Server, op: &str) -> Vec<u8> {
    json!({"node": server.node_did.to_string(), "operation_id": op})
        .to_string()
        .into_bytes()
}

/// Number of audit records, read straight from the store.
pub(crate) fn audit_len(state: &Path) -> u64 {
    let store = Store::open(state.join("stratum.db")).expect("open store");
    store.audit_checkpoint().expect("checkpoint").sequence() + 1
}

pub(crate) fn head_revision(state: &Path) -> u64 {
    let store = Store::open(state.join("stratum.db")).expect("open store");
    store.head_revision().expect("head").get()
}

/// A post-quantum identity generated for one test, and its recipient.
pub(crate) fn pq_identity() -> (String, String) {
    use age::secrecy::ExposeSecret as _;
    let identity = age::pq::Identity::generate();
    let secret = identity.to_string().expose_secret().to_owned();
    let recipient = identity.to_public().to_string();
    (secret, recipient)
}

/// Decrypts a format 3 backup file (`stratum.db.age`, `stratum.toml.age`)
/// with the backup identity `secret`.
pub(crate) fn unseal(path: &Path, secret: &str) -> Vec<u8> {
    use std::io::Read as _;
    let identity: stratum_signer::PqIdentity = secret.parse().expect("pq identity");
    let file = std::fs::File::open(path).expect("open sealed file");
    let mut reader = stratum_signer::ArchiveReader::new(file, &identity).expect("decrypt");
    let mut out = Vec::new();
    reader.read_to_end(&mut out).expect("read plaintext");
    out
}

/// Decrypts a format 3 backup file into the new `0600` file `dest` (the
/// store refuses a database readable by others).
pub(crate) fn unseal_into(path: &Path, secret: &str, dest: &Path) {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)
        .expect("create plaintext copy");
    file.write_all(&unseal(path, secret))
        .expect("write plaintext copy");
}

/// Writes `content` to a new `0600` file.
pub(crate) fn write_0600(path: &Path, content: &str) {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .expect("create 0600 file");
    file.write_all(content.as_bytes()).expect("write file");
}

/// Runs the `stratumd` binary.
pub(crate) fn stratumd<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(args)
        .output()
        .expect("run stratumd")
}

pub(crate) fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Names in a directory, sorted.
pub(crate) fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    names
}
