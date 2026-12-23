//! Test harness for Step 2: a node with pods on its own runtime, a stand-in
//! pod server, a raw HTTP/1.1 client for TCP and Unix sockets, fixed keys,
//! a global tracing capture and the administrator and tenant flows.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_controller::{
    BootError, ManualClock, ManualFreeSpace, PodOptions, ServeOptions, ServerHandle,
    GATE_SOCKET_NAME, PINNED_POD_VERSION, TENANT_SOCKET_NAME,
};
use stratum_node_core::{
    admission_notice_v1_sha256, AdmissionClaim, AdmissionFields, DidNostr, ExpectedRequest,
    InvitationId, NostrSecretKey, Sha256Digest, UnixTime,
};
use stratum_store::Store;
use tempfile::TempDir;

/// The fixed start time of every test clock.
pub(crate) const T0: u64 = 1_764_720_000;

/// The canonical origin every test node is configured with.
pub(crate) const ORIGIN: &str = "https://stratum.example";

/// BIP-340 test vector secret key 1: the administrator.
const ADMIN_HEX: &str = "b7e151628aed2a6abf7158809cf4f3c762e7160f38b4da56a784d9045190cfef";

pub(crate) fn key(byte: u8) -> NostrSecretKey {
    NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32)).expect("fixed test key")
}

pub(crate) fn admin() -> NostrSecretKey {
    NostrSecretKey::from_hex(ADMIN_HEX).expect("test vector key")
}

/// Tenant A.
pub(crate) fn tenant_a() -> NostrSecretKey {
    key(0x11)
}

/// Tenant B.
pub(crate) fn tenant_b() -> NostrSecretKey {
    key(0x22)
}

/// C, never invited.
pub(crate) fn stranger() -> NostrSecretKey {
    key(0x33)
}

static AUX: AtomicU64 = AtomicU64::new(1);

/// Signs a request; every call uses fresh auxiliary bytes.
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
    pub(crate) host: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

impl Req {
    pub(crate) fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_owned(),
            path: path.to_owned(),
            host: "stratum.example".to_owned(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub(crate) fn get(path: &str) -> Self {
        Self::new("GET", path)
    }

    pub(crate) fn post(path: &str, body: &[u8]) -> Self {
        let mut req = Self::new("POST", path).header("Content-Type", "application/json");
        req.body = Some(body.to_vec());
        req
    }

    #[must_use]
    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    #[must_use]
    pub(crate) fn host(mut self, host: &str) -> Self {
        host.clone_into(&mut self.host);
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let mut head = format!("{} {} HTTP/1.1\r\n", self.method, self.path);
        let _ = write!(head, "Host: {}\r\n", self.host);
        head.push_str("Connection: close\r\n");
        for (name, value) in &self.headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        if let Some(body) = &self.body {
            let _ = write!(head, "Content-Length: {}\r\n", body.len());
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        if let Some(body) = &self.body {
            bytes.extend_from_slice(body);
        }
        bytes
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

    pub(crate) fn code(&self) -> String {
        self.json()["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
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

fn parse_response(raw: &[u8]) -> Resp {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("incomplete response: {}", String::from_utf8_lossy(raw)));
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
    Resp {
        status,
        headers,
        body: if chunked {
            dechunk(rest)
        } else {
            rest.to_vec()
        },
    }
}

/// Sends one request over TCP and reads the whole response.
pub(crate) fn send_tcp(addr: SocketAddr, req: &Req) -> Resp {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("timeout");
    let _ = stream.write_all(&req.bytes());
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    parse_response(&raw)
}

/// Sends one request over a Unix socket and reads the whole response.
pub(crate) fn send_unix(path: &Path, req: &Req) -> Resp {
    let mut stream = UnixStream::connect(path).expect("connect to unix socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("timeout");
    let _ = stream.write_all(&req.bytes());
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    parse_response(&raw)
}

// ---------------------------------------------------------------- pod stand-in

/// How the stand-in pod server behaves; shared with the test.
#[derive(Debug, Clone)]
pub(crate) struct PodBehaviour {
    /// Provisioning calls still to fail with 500.
    pub(crate) fail_next: u32,
    /// Answer every provisioning call with this pod URL instead of the
    /// right one.
    pub(crate) wrong_url: bool,
    /// `NodeInfo` `software.version`.
    pub(crate) version: String,
    /// `NodeInfo` `openRegistrations`.
    pub(crate) open_registrations: bool,
    /// How long each provisioning call takes.
    pub(crate) delay: Duration,
}

impl Default for PodBehaviour {
    fn default() -> Self {
        Self {
            fail_next: 0,
            wrong_url: false,
            version: PINNED_POD_VERSION.to_owned(),
            open_registrations: false,
            delay: Duration::ZERO,
        }
    }
}

/// One request the stand-in received.
#[derive(Debug, Clone)]
pub(crate) struct PodCall {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) admin_key: Option<String>,
}

/// A stand-in for the pod server's two routes. A successful provisioning
/// call creates `pods/<pk>/` and `pods/<pk>.acl` under `data_dir` when that
/// ACL is missing, as the real server does.
#[derive(Clone)]
pub(crate) struct PodStandIn {
    pub(crate) addr: SocketAddr,
    pub(crate) behaviour: Arc<Mutex<PodBehaviour>>,
    pub(crate) calls: Arc<Mutex<Vec<PodCall>>>,
}

impl PodStandIn {
    pub(crate) fn start(data_dir: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stand-in pod");
        let addr = listener.local_addr().expect("address");
        let behaviour = Arc::new(Mutex::new(PodBehaviour::default()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let server = Self {
            addr,
            behaviour,
            calls,
        };
        let shared = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = shared.clone();
                let data_dir = data_dir.clone();
                std::thread::spawn(move || shared.serve(stream, &data_dir));
            }
        });
        server
    }

    pub(crate) fn upstream(&self) -> String {
        self.addr.to_string()
    }

    pub(crate) fn set(&self, change: impl FnOnce(&mut PodBehaviour)) {
        change(&mut self.behaviour.lock().expect("behaviour"));
    }

    pub(crate) fn provision_calls(&self) -> Vec<PodCall> {
        self.calls
            .lock()
            .expect("calls")
            .iter()
            .filter(|c| c.path.starts_with("/_admin/provision/"))
            .cloned()
            .collect()
    }

    fn serve(&self, stream: TcpStream, data_dir: &Path) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            return;
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let path = parts.next().unwrap_or_default().to_owned();
        let mut admin_key = None;
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let value = value.trim().to_owned();
                if name.eq_ignore_ascii_case("x-pod-admin-key") {
                    admin_key = Some(value);
                } else if name.eq_ignore_ascii_case("content-length") {
                    length = value.parse().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0u8; length];
        let _ = reader.read_exact(&mut body);
        self.calls.lock().expect("calls").push(PodCall {
            method: method.clone(),
            path: path.clone(),
            admin_key,
        });
        let behaviour = self.behaviour.lock().expect("behaviour").clone();
        let (status, body) = if method == "GET" && path == "/.well-known/nodeinfo/2.1" {
            (
                200,
                json!({
                    "version": "2.1",
                    "software": {"name": "solid-pod-rs", "version": behaviour.version},
                    "openRegistrations": behaviour.open_registrations,
                })
                .to_string(),
            )
        } else if let (true, Some(pk)) = (method == "POST", path.strip_prefix("/_admin/provision/"))
        {
            std::thread::sleep(behaviour.delay);
            let fail = {
                let mut shared = self.behaviour.lock().expect("behaviour");
                if shared.fail_next > 0 {
                    shared.fail_next -= 1;
                    true
                } else {
                    false
                }
            };
            if fail {
                (500, json!({"error": "stand-in failure"}).to_string())
            } else {
                // The owner record, first, as the pinned server does.
                let owner = data_dir.join(".server").join("pod-owners").join(pk);
                let _ = std::fs::create_dir_all(&owner);
                let _ = std::fs::write(owner.join("admin"), format!("pods/{pk}\n"));
                let pods = data_dir.join("pods");
                let _ = std::fs::create_dir_all(pods.join(pk));
                let acl = pods.join(format!("{pk}.acl"));
                if !acl.exists() {
                    let _ = std::fs::write(&acl, format!("owner acl for {pk}\n"));
                }
                let url = if behaviour.wrong_url {
                    format!("{ORIGIN}/pods/{pk}/elsewhere/")
                } else {
                    format!("{ORIGIN}/pods/{pk}/")
                };
                (200, json!({"ok": true, "podUrl": url}).to_string())
            }
        } else {
            (404, "{}".to_owned())
        };
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = stream;
        let _ = stream.write_all(response.as_bytes());
    }
}

// ---------------------------------------------------------------- node

/// An in-process `stratum-signer` serving a v2 keystore on two Unix sockets.
pub(crate) struct TestSigner {
    pub(crate) admin_sock: PathBuf,
    server: Option<stratum_signer::server::Server>,
}

impl TestSigner {
    pub(crate) fn start(keys: &Path, admin_sock: PathBuf, app_sock: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        if !keys.exists() {
            std::fs::create_dir_all(keys).expect("create keys dir");
            std::fs::set_permissions(keys, std::fs::Permissions::from_mode(0o700))
                .expect("chmod keys dir");
        }
        let custody =
            std::sync::Arc::new(stratum_signer::Custody::open(keys).expect("open signer custody"));
        let admin = stratum_signer::server::bind_socket(&admin_sock).expect("bind admin sock");
        let app = stratum_signer::server::bind_socket(app_sock).expect("bind app sock");
        let server = stratum_signer::server::Server::start(&custody, admin, app)
            .expect("start signer server");
        Self {
            admin_sock,
            server: Some(server),
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
    }
}

impl Drop for TestSigner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The volumes of one node with pods.
///
/// `signer` is declared before `dir` so its sockets are shut down while the
/// temporary directory still exists.
pub(crate) struct Volume {
    pub(crate) signer: Option<TestSigner>,
    pub(crate) dir: TempDir,
    pub(crate) state: PathBuf,
    pub(crate) backups: PathBuf,
    pub(crate) run: PathBuf,
    pub(crate) control: PathBuf,
    pub(crate) pods: PathBuf,
    pub(crate) keys: PathBuf,
    pub(crate) signer_admin: PathBuf,
    pub(crate) signer_app: PathBuf,
}

impl Volume {
    pub(crate) fn new() -> Self {
        let mut volume = Self::new_empty();
        volume.start_signer();
        volume
    }

    /// A fresh empty volume with no signer started and no `keys/` directory
    /// yet (for restore targets).
    pub(crate) fn new_empty() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let make = |name: &str| dir.path().join(name);
        let volume = Self {
            state: make("state"),
            backups: make("backups"),
            run: make("run"),
            control: make("control"),
            pods: make("pod-data"),
            keys: make("keys"),
            signer_admin: make("signer-admin.sock"),
            signer_app: make("signer-app.sock"),
            signer: None,
            dir,
        };
        std::fs::create_dir(&volume.pods).expect("pod data directory");
        volume
    }

    pub(crate) fn start_signer(&mut self) {
        self.signer = Some(TestSigner::start(
            &self.keys,
            self.signer_admin.clone(),
            &self.signer_app,
        ));
    }

    pub(crate) fn stop_signer(&mut self) {
        if let Some(mut s) = self.signer.take() {
            s.stop();
        }
    }

    pub(crate) fn set_signer_recipients(&self, recipients: &[String]) {
        let parsed: Vec<stratum_signer::PqRecipient> = recipients
            .iter()
            .map(|r| r.parse().expect("valid pq recipient"))
            .collect();
        stratum_signer::set_recipients(&self.keys, &parsed).expect("set signer recipients");
    }

    /// The volume whose paths are under `root`, made by another process's
    /// [`Volume::new`]; for a child process of a test. Its own temporary
    /// directory is a fresh empty one, and nothing under `root` is removed
    /// when it is dropped.
    pub(crate) fn reopen(root: &Path) -> Self {
        Self {
            state: root.join("state"),
            backups: root.join("backups"),
            run: root.join("run"),
            control: root.join("control"),
            pods: root.join("pod-data"),
            keys: root.join("keys"),
            signer_admin: root.join("signer-admin.sock"),
            signer_app: root.join("signer-app.sock"),
            signer: None,
            dir: tempfile::tempdir().expect("temp dir"),
        }
    }

    pub(crate) fn tenant_sock(&self) -> PathBuf {
        self.run.join(TENANT_SOCKET_NAME)
    }

    pub(crate) fn gate_sock(&self) -> PathBuf {
        self.run.join(GATE_SOCKET_NAME)
    }
}

/// A running node with pods.
pub(crate) struct Node {
    rt: Option<tokio::runtime::Runtime>,
    handle: Option<ServerHandle>,
    pub(crate) addr: SocketAddr,
    pub(crate) clock: ManualClock,
    pub(crate) did: DidNostr,
    pub(crate) tenant: PathBuf,
    pub(crate) gate: PathBuf,
    pub(crate) state: PathBuf,
}

/// What to vary when starting a node.
pub(crate) struct Start<'v> {
    pub(crate) volume: &'v Volume,
    pub(crate) upstream: String,
    pub(crate) clock: ManualClock,
    pub(crate) free_space: ManualFreeSpace,
    pub(crate) tune: Box<dyn FnOnce(ServeOptions) -> ServeOptions + 'v>,
    /// The signer administration socket the node uses, when not the
    /// volume's own (a relay in front of it).
    pub(crate) signer_socket: Option<PathBuf>,
    /// Whether the node runs with pods (the default); `false` is a node
    /// with no tenant or gate sockets and no pod server.
    pub(crate) with_pods: bool,
}

impl<'v> Start<'v> {
    pub(crate) fn new(volume: &'v Volume, pod: &PodStandIn) -> Self {
        Self::with_upstream(volume, pod.upstream())
    }

    /// A node whose pod server is at `upstream` (`host:port`).
    pub(crate) fn with_upstream(volume: &'v Volume, upstream: String) -> Self {
        Self {
            volume,
            upstream,
            clock: ManualClock::new(T0),
            free_space: ManualFreeSpace::new(u64::MAX / 2),
            tune: Box::new(|options| options),
            signer_socket: None,
            with_pods: true,
        }
    }

    /// Talks to the signer through `socket` instead of the volume's own
    /// administration socket.
    #[must_use]
    pub(crate) fn via(mut self, socket: &Path) -> Self {
        self.signer_socket = Some(socket.to_path_buf());
        self
    }

    #[must_use]
    pub(crate) fn tune(mut self, tune: impl FnOnce(ServeOptions) -> ServeOptions + 'v) -> Self {
        self.tune = Box::new(tune);
        self
    }

    pub(crate) fn try_run(self) -> Result<Node, BootError> {
        init_capture();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let volume = self.volume;
        let socket = self
            .signer_socket
            .clone()
            .unwrap_or_else(|| volume.signer_admin.clone());
        let options = ServeOptions::new(&volume.state, &socket)
            .with_listen("127.0.0.1:0".parse().expect("address"))
            .with_clock(self.clock.clone())
            .with_free_space(self.free_space)
            .with_free_space_interval(Duration::from_millis(20))
            .with_provision_retry_base(Duration::from_millis(50));
        let options = if self.with_pods {
            options.with_pods(PodOptions::new(
                &volume.run,
                &volume.control,
                self.upstream.clone(),
                &volume.pods,
            ))
        } else {
            options
        };
        let options = (self.tune)(options);
        let handle = rt.block_on(stratum_controller::start(options))?;
        Ok(Node {
            addr: handle.local_addr(),
            did: handle.node_did(),
            handle: Some(handle),
            rt: Some(rt),
            clock: self.clock,
            tenant: volume.tenant_sock(),
            gate: volume.gate_sock(),
            state: volume.state.clone(),
        })
    }

    pub(crate) fn run(self) -> Node {
        self.try_run()
            .unwrap_or_else(|err| panic!("node start: {err:?}"))
    }
}

impl Node {
    /// Returns the underlying `ServerHandle`.
    pub(crate) fn handle(&self) -> &ServerHandle {
        self.handle.as_ref().expect("running node handle")
    }

    /// How many directory long polls are parked in the controller now.
    pub(crate) fn parked_polls(&self) -> usize {
        self.handle
            .as_ref()
            .map_or(0, stratum_controller::ServerHandle::parked_gate_polls)
    }

    pub(crate) fn now(&self) -> u64 {
        stratum_controller::Clock::now(&self.clock).as_secs()
    }

    pub(crate) fn admin_url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// A request on the loopback API, with a loopback `Host`.
    pub(crate) fn admin(&self, req: Req) -> Resp {
        send_tcp(self.addr, &req.host(&self.addr.to_string()))
    }

    pub(crate) fn admin_get(&self, key: &NostrSecretKey, path: &str) -> Resp {
        let auth = sign(key, "GET", &self.admin_url(path), None, self.now());
        self.admin(Req::get(path).header("Authorization", &auth))
    }

    pub(crate) fn admin_post(&self, key: &NostrSecretKey, path: &str, body: &[u8]) -> Resp {
        self.admin(self.admin_post_req(key, path, body))
    }

    pub(crate) fn admin_post_req(&self, key: &NostrSecretKey, path: &str, body: &[u8]) -> Req {
        let auth = sign(key, "POST", &self.admin_url(path), Some(body), self.now());
        Req::post(path, body).header("Authorization", &auth)
    }

    pub(crate) fn tenant(&self, req: &Req) -> Resp {
        send_unix(&self.tenant, req)
    }

    /// A signed tenant request over the canonical URL at the node's time.
    pub(crate) fn tenant_req(
        &self,
        key: &NostrSecretKey,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Req {
        tenant_req_at(key, method, path, body, self.now())
    }

    pub(crate) fn store(&self) -> Store {
        Store::open(self.state.join("stratum.db")).expect("open store")
    }

    pub(crate) fn audit_len(&self) -> u64 {
        self.store()
            .audit_checkpoint()
            .expect("checkpoint")
            .sequence()
            + 1
    }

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

impl Drop for Node {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A signed tenant request over the canonical URL at time `at`.
pub(crate) fn tenant_req_at(
    key: &NostrSecretKey,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    at: u64,
) -> Req {
    let auth = sign(key, method, &format!("{ORIGIN}{path}"), body, at);
    let req = match body {
        Some(body) => Req::post(path, body),
        None => Req::new(method, path),
    };
    req.header("Authorization", &auth)
}

// ---------------------------------------------------------------- flows

/// Binds the administrator with the canonical origin, a backup directory
/// and, optionally, more changes.
pub(crate) fn bind(node: &Node, volume: &Volume, extra: &[Value]) {
    let mut changes = vec![
        json!({"path": "storage.backup_dir", "value": volume.backups.to_str().expect("utf-8")}),
        json!({"path": "node.canonical_origin", "value": ORIGIN}),
    ];
    changes.extend_from_slice(extra);
    let token = std::fs::read_to_string(volume.state.join("bootstrap-token"))
        .expect("token")
        .trim_end()
        .to_owned();
    let body = json!({"did": admin().public().to_string(), "base_revision": 0, "changes": changes});
    let issued = node.admin(Req::post(
        "/api/v1/bootstrap/challenge",
        body.to_string().as_bytes(),
    ));
    assert_eq!(issued.status, 200, "challenge: {}", issued.text());
    let claim_body = issued.json()["claim_body"]
        .as_str()
        .expect("claim body")
        .as_bytes()
        .to_vec();
    let claimed = node.admin(
        node.admin_post_req(&admin(), "/api/v1/bootstrap/claim", &claim_body)
            .header("Stratum-Bootstrap-Token", &token),
    );
    assert_eq!(claimed.status, 200, "claim: {}", claimed.text());
}

/// A fresh volume, stand-in pod and bound node with pods.
pub(crate) fn fresh() -> (Volume, PodStandIn, Node) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    (volume, pod, node)
}

static OPERATIONS: AtomicU64 = AtomicU64::new(1);

/// A fresh operation ID.
pub(crate) fn op(prefix: &str) -> String {
    format!("{prefix}-{}", OPERATIONS.fetch_add(1, Ordering::SeqCst))
}

/// Issues an invitation for `subject`; returns the response.
pub(crate) fn invite(node: &Node, subject: &DidNostr, expires_in: Option<u64>) -> Resp {
    let mut body = json!({
        "node": node.did.to_string(),
        "operation_id": op("invite"),
        "subject": subject.to_string(),
    });
    if let Some(ttl) = expires_in {
        body["expires_in"] = json!(ttl);
    }
    node.admin_post(&admin(), "/api/v1/invitations", body.to_string().as_bytes())
}

/// Issues an invitation and returns its identifier.
pub(crate) fn invitation(node: &Node, subject: &DidNostr) -> InvitationId {
    let issued = invite(node, subject, None);
    assert_eq!(issued.status, 200, "invite: {}", issued.text());
    issued.json()["invitation"]
        .as_str()
        .expect("invitation")
        .parse()
        .expect("invitation id")
}

/// The admission claim bytes `key` signs for `invitation` on `node`.
pub(crate) fn claim(node: &DidNostr, key: &NostrSecretKey, invitation: InvitationId) -> Vec<u8> {
    claim_with(
        node,
        &key.public(),
        invitation,
        admission_notice_v1_sha256(),
    )
}

pub(crate) fn claim_with(
    node: &DidNostr,
    subject: &DidNostr,
    invitation: InvitationId,
    notice: Sha256Digest,
) -> Vec<u8> {
    AdmissionClaim::new(AdmissionFields {
        node: *node,
        subject: *subject,
        invitation,
        notice_sha256: notice,
    })
    .into_bytes()
}

pub(crate) const REDEEM: &str = "/api/v1/admission/redeem";
pub(crate) const CONFIRM: &str = "/api/v1/admission/confirm";
pub(crate) const OPERATION: &str = "/api/v1/admission/operation";

/// The signed redemption request.
pub(crate) fn redeem_req(node: &Node, key: &NostrSecretKey, invitation: InvitationId) -> Req {
    let body = claim(&node.did, key, invitation);
    node.tenant_req(key, "POST", REDEEM, Some(&body))
}

/// Invites and redeems `key`; asserts success and returns the response.
pub(crate) fn admit(node: &Node, key: &NostrSecretKey) -> Value {
    let id = invitation(node, &key.public());
    let redeemed = node.tenant(&redeem_req(node, key, id));
    assert_eq!(redeemed.status, 200, "redeem: {}", redeemed.text());
    redeemed.json()
}

/// Waits until `did` is in `state` in the store.
pub(crate) fn wait_for_state(node: &Node, did: &DidNostr, state: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let current = node
            .store()
            .member(*did)
            .expect("read member")
            .map(|m| m.state().to_string());
        if current.as_deref() == Some(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "member {did} never reached {state}; it is {current:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Confirms `key`'s membership; returns the response.
pub(crate) fn confirm(node: &Node, key: &NostrSecretKey, operation_id: &str) -> Resp {
    let body = json!({"node": node.did.to_string(), "operation_id": operation_id})
        .to_string()
        .into_bytes();
    node.tenant(&node.tenant_req(key, "POST", CONFIRM, Some(&body)))
}

/// Admits `key` and waits until it is provisioned; returns its operation.
pub(crate) fn provisioned(node: &Node, key: &NostrSecretKey) -> String {
    let admitted = admit(node, key);
    wait_for_state(node, &key.public(), "provisioned");
    admitted["operation_id"]
        .as_str()
        .expect("operation")
        .to_owned()
}

/// Admits, provisions and confirms `key`.
pub(crate) fn active(node: &Node, key: &NostrSecretKey) {
    let operation = provisioned(node, key);
    let confirmed = confirm(node, key, &operation);
    assert_eq!(confirmed.status, 200, "confirm: {}", confirmed.text());
}

/// The body of a mutating administrator request on a member or invitation.
pub(crate) fn operation_body(node: &Node, prefix: &str) -> Vec<u8> {
    json!({"node": node.did.to_string(), "operation_id": op(prefix)})
        .to_string()
        .into_bytes()
}

// ---------------------------------------------------------------- gate

/// One directory request from a stand-in gate.
pub(crate) struct Poll<'a> {
    pub(crate) gate: &'a str,
    pub(crate) applied: Option<(&'a str, u64)>,
    pub(crate) drained: bool,
    pub(crate) tainted: bool,
    pub(crate) wait: u64,
}

impl Poll<'_> {
    pub(crate) fn path(&self) -> String {
        let mut path = format!("/internal/v1/directory?gate={}", self.gate);
        if let Some((epoch, after)) = self.applied {
            let _ = write!(path, "&epoch={epoch}&after={after}");
        }
        let _ = write!(
            path,
            "&drained={}&tainted={}&wait={}",
            self.drained, self.tainted, self.wait
        );
        path
    }
}

/// Sends one directory request on `gate.sock`.
pub(crate) fn poll(socket: &Path, request: &Poll<'_>) -> Resp {
    send_unix(socket, &Req::get(&request.path()))
}

/// A gate boot identifier.
pub(crate) fn gate_id(byte: u8) -> String {
    format!("{byte:02x}").repeat(16)
}

/// How a stand-in gate answers a pause.
#[derive(Debug, Clone)]
pub(crate) enum GateMode {
    /// Reports drained once it has applied the pause, after `hold`.
    Drains { hold: Duration },
    /// Holds a write permit across the pause: reports itself not drained
    /// until the test sets `released`, as the real gate does while a
    /// write it admitted before the pause is still in progress.
    HeldWrite {
        released: Arc<std::sync::atomic::AtomicBool>,
    },
    /// Applies the pause but never reports drained.
    NeverDrains,
    /// Restarts (new boot identifier, no epoch) when it sees the pause.
    Restarts,
    /// Reports drained but tainted.
    Tainted,
}

/// A stand-in gate that long-polls `gate.sock` on its own thread, as the
/// real gate does: it re-sends at once when its `drained` changes.
pub(crate) struct GateSim {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Every answer's `pod_writes`, in order.
    pub(crate) seen: Arc<Mutex<Vec<String>>>,
}

impl GateSim {
    /// A stand-in gate with boot identifier `a1…a1` (gate A).
    pub(crate) fn start(socket: PathBuf, mode: GateMode) -> Self {
        Self::start_as(socket, mode, gate_id(0xa1))
    }

    /// A stand-in gate with boot identifier `boot`.
    pub(crate) fn start_as(socket: PathBuf, mode: GateMode, boot: String) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let flag = Arc::clone(&stop);
        let log = Arc::clone(&seen);
        let thread = std::thread::spawn(move || {
            let mut boot = boot;
            let mut applied: Option<(String, u64)> = None;
            let mut drained = false;
            let mut tainted = false;
            let mut paused_since: Option<Instant> = None;
            while !flag.load(Ordering::SeqCst) {
                let wait = u64::from(paused_since.is_none());
                let resp = poll(
                    &socket,
                    &Poll {
                        gate: &boot,
                        applied: applied.as_ref().map(|(e, r)| (e.as_str(), *r)),
                        drained,
                        tainted,
                        wait,
                    },
                );
                if resp.status != 200 {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let body = resp.json();
                let writes = body["pod_writes"].as_str().unwrap_or_default().to_owned();
                log.lock().expect("log").push(writes.clone());
                applied = Some((
                    body["epoch"].as_str().unwrap_or_default().to_owned(),
                    body["rev"].as_u64().unwrap_or(0),
                ));
                if writes == "paused" {
                    let since = *paused_since.get_or_insert_with(Instant::now);
                    match &mode {
                        GateMode::Drains { hold } => drained = since.elapsed() >= *hold,
                        GateMode::HeldWrite { released } => {
                            drained = released.load(Ordering::SeqCst);
                        }
                        GateMode::NeverDrains => drained = false,
                        GateMode::Tainted => {
                            drained = true;
                            tainted = true;
                        }
                        GateMode::Restarts => {
                            boot = gate_id(0xb2);
                            applied = None;
                            drained = false;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                } else {
                    paused_since = None;
                    drained = false;
                    tainted = false;
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
            seen,
        }
    }

    /// Waits until the gate has received at least one directory answer.
    pub(crate) fn wait_connected(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.seen.lock().expect("log").is_empty() {
            assert!(
                Instant::now() < deadline,
                "the stand-in gate never connected"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for GateSim {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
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

/// Names in a directory, sorted; empty when it does not exist.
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
