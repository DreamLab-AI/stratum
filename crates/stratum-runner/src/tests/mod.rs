//! Unit tests of the runner against the in-process fake daemon.
//!
//! Every test that logs writes into one process-wide capture, so the
//! secret canary test can search what every test in this binary logged.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, ImageId, InstallationId, JobLimits, PodPath, UnixTime};
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret};
use stratum_work_wire::runner::{CreateRequest, JobEnv, RunLimits, RunnerClient};
use tokio::sync::oneshot;

use crate::fake::{FakeBackend, FakeCgroup};
use crate::server::{bind_socket, serve};
use crate::service::{Runner, RunnerConfig};
use crate::validate::Ceilings;

mod profile;
mod projects;
mod secret;
mod server;
mod service;
mod slots;
mod validate;

/// The secret every test request carries, so the canary test can search
/// for it everywhere.
pub(super) const CANARY: &str = "5ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2e75ec2";

/// The lease bridge as the tenant daemon sees it.
pub(super) const BRIDGE: &str = "/srv/stratum/lease-bridge";

static LOGS: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static LOG_INIT: OnceLock<()> = OnceLock::new();

struct Capture;

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        LOGS.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Installs the process-wide log capture at `trace` level, once.
pub(super) fn capture_logs() {
    LOG_INIT.get_or_init(|| {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(|| Capture)
            .with_ansi(false)
            .try_init();
    });
}

/// Everything logged so far by any test in this binary.
pub(super) fn logs() -> String {
    String::from_utf8_lossy(&LOGS.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
}

/// A key with a known point: `x` of `k·G` for small `k`.
pub(super) fn did(k: u8) -> DidNostr {
    let hex = match k {
        1 => "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        2 => "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5",
        3 => "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
        _ => "e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13",
    };
    DidNostr::from_hex(hex).expect("a valid key")
}

/// The node of most tests.
pub(super) fn node() -> DidNostr {
    did(1)
}

/// An image ID made of one repeated byte.
pub(super) fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

/// A lease ID made of one repeated byte.
pub(super) fn lease(byte: u8) -> LeaseId {
    LeaseId::from_bytes([byte; 16])
}

/// A valid create for `owner` and `lease`, with the canary secret, image
/// `image(1)` and the default limits.
pub(super) fn request(owner: DidNostr, lease: LeaseId) -> CreateRequest {
    let installation = InstallationId::from_bytes([7; 16]);
    CreateRequest {
        lease,
        owner,
        generation: 1,
        installation,
        image_id: image(1),
        limits: RunLimits::from(JobLimits::DEFAULT),
        env: JobEnv {
            lease_secret: LeaseSecret::from_hex(CANARY).expect("the canary is a secret"),
            lease_deadline: UnixTime::from_secs(1_800_000_000),
            pod: PodPath::pod_root(&owner),
            installation,
            period: 3,
            period_start: None,
            period_end: None,
        },
        workspace: None,
        egress: false,
        not_after: not_after(),
    }
}

/// The request as JSON, for tests that change one member.
pub(super) fn request_json(owner: DidNostr, lease: LeaseId) -> serde_json::Value {
    serde_json::to_value(request(owner, lease)).expect("serialises")
}

/// A runner for `node` on `backend`, with the default ceilings.
pub(super) async fn runner_on(
    node: DidNostr,
    backend: &FakeBackend,
) -> Arc<Runner<FakeBackend, FakeCgroup>> {
    capture_logs();
    let config = RunnerConfig {
        node,
        lease_bridge: BRIDGE.to_owned(),
        ceilings: Ceilings::DEFAULT,
    };
    Arc::new(
        Runner::start(config, backend.clone(), FakeCgroup::new(backend))
            .await
            .expect("the fake daemon passes the start checks"),
    )
}

/// A fake daemon with `image(1)` (no volume) and `image(2)` (a volume).
pub(super) fn daemon() -> FakeBackend {
    let backend = FakeBackend::new();
    backend.add_image(&image(1), &[]);
    backend.add_image(&image(2), &["/data"]);
    backend
}

/// A runner served on a socket in a temporary directory.
pub(super) struct Served {
    _dir: tempfile::TempDir,
    pub(super) socket: PathBuf,
    pub(super) backend: FakeBackend,
    stop: Option<oneshot::Sender<()>>,
}

impl Served {
    /// A blocking client of the socket.
    pub(super) fn client(&self) -> RunnerClient {
        RunnerClient::new(&self.socket).with_timeout(Duration::from_secs(10))
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Serves a runner for `node` on `backend`.
pub(super) async fn serve_on(node: DidNostr, backend: FakeBackend) -> Served {
    let runner = runner_on(node, &backend).await;
    let dir = tempfile::tempdir().expect("a temporary directory");
    let socket = dir.path().join("runner.sock");
    let listener = bind_socket(&socket).expect("binds");
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, runner, async {
            let _ = stopped.await;
        })
        .await;
    });
    Served {
        _dir: dir,
        socket,
        backend,
        stop: Some(stop),
    }
}

/// One raw request on the socket: the status and the body as text.
pub(super) fn raw(socket: &Path, method: &str, target: &str, body: Option<&[u8]>) -> (u16, String) {
    let mut stream = UnixStream::connect(socket).expect("connects");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("sets a timeout");
    let mut head =
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(body) = body {
        let _ = write!(
            head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).expect("writes the head");
    if let Some(body) = body {
        stream.write_all(body).expect("writes the body");
    }
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).expect("reads the answer");
    let text = String::from_utf8_lossy(&answer).into_owned();
    let status = text
        .get(9..12)
        .and_then(|code| code.parse().ok())
        .expect("a status line");
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// Runs a blocking call off the async runtime.
pub(super) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("the blocking call ran")
}
