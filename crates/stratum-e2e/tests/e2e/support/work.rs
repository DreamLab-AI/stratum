//! The isolated-work stack: the node ([`Stack`]) plus `stratum-pod-proxy`,
//! `stratum-runner` and `stratum-fake-docker`, with `stratum-report` and
//! `stratum-probe` as the job images the fake engine runs as host
//! processes.
//!
//! Every process is started, killed and restarted here by name ([`Part`]),
//! optionally once a named point is reached ([`Point`]), and every log any
//! of them wrote, killed instances included, can be read back for the
//! secret searches. The fake engine is also usable alone ([`FakeDocker`]).
//!
//! What this proves and what it does not: routing, authorisation, recovery
//! and enforcement with real binaries. Not isolation: jobs run as host
//! processes of the test user, with no namespaces (plan §5.3).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::process::{kill_process_group, Pid, Signal};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use stratum_store::Store;
use stratum_work_wire::runner::RunnerClient;
use tempfile::TempDir;

use super::binaries::work_binaries;
use super::process::{Proc, Stream};
use super::stack::{Run, Stack, Tenant};
use super::{eventually, path_str, random_hex16, write_file};

/// How long a process may take to start and answer.
const START: Duration = Duration::from_secs(30);

/// The longest path a Unix socket address can hold, less its terminator.
const SUN_PATH_MAX: usize = 107;

/// A process of the work stack, by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// `stratum-signer` (the node's).
    Signer,
    /// `stratumd` (the node's).
    Controller,
    /// The pod server through `stratum-pod-launch` (the node's).
    Pod,
    /// `stratum-gate` (the node's).
    Gate,
    /// `stratum-pod-proxy`.
    Proxy,
    /// `stratum-runner serve`.
    Runner,
    /// `stratum-fake-docker`, the tenant daemon's stand-in.
    Fake,
}

/// A point in a job's life at which a test acts, observed from outside the
/// processes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Point<'a> {
    /// The fake engine has recorded a request with this method whose
    /// route (path without the `/vN.M` prefix) ends with `route_suffix`,
    /// such as `("POST", "/containers/create")` or `("POST", "/start")`.
    FakeRequest {
        method: &'a str,
        route_suffix: &'a str,
    },
    /// A request is held at this fake hold point (`create_before`,
    /// `create_after`, `start_before`, `start_after`); set the hold first
    /// with [`FakeDocker::behaviour`].
    Held(&'a str),
    /// A lease socket exists: the proxy holds a lease. `Some(lease)` waits
    /// for that lease's.
    LeaseSocket(Option<&'a str>),
    /// Some log of `part` (any instance) contains `text`.
    Log { part: Part, text: &'a str },
}

/// The binary a job image runs.
#[derive(Debug, Clone)]
pub(crate) enum JobBinary {
    /// `stratum-report`.
    Report,
    /// `stratum-probe`.
    Probe,
    /// Any other executable (a stand-in).
    Path(PathBuf),
}

/// An image the fake engine holds.
#[derive(Debug, Clone)]
pub(crate) struct JobImage {
    /// The name its ID is derived from ([`image_id`]).
    pub(crate) name: String,
    pub(crate) binary: JobBinary,
    /// Default arguments, such as a probe's subcommand.
    pub(crate) args: Vec<String>,
    /// Volumes its configuration declares (E3b.28a).
    pub(crate) volumes: Vec<String>,
}

impl JobImage {
    /// The report application, named `report`.
    pub(crate) fn report() -> Self {
        Self {
            name: "report".to_owned(),
            binary: JobBinary::Report,
            args: Vec::new(),
            volumes: Vec::new(),
        }
    }

    /// The probe named `name`, running `args` (a subcommand and its flags;
    /// none runs the probe plan).
    pub(crate) fn probe(name: &str, args: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            binary: JobBinary::Probe,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            volumes: Vec::new(),
        }
    }

    /// A stand-in executable named `name`.
    pub(crate) fn stand_in(name: &str, path: &Path) -> Self {
        Self {
            name: name.to_owned(),
            binary: JobBinary::Path(path.to_owned()),
            args: Vec::new(),
            volumes: Vec::new(),
        }
    }

    /// The same image declaring `volume`.
    pub(crate) fn with_volume(mut self, volume: &str) -> Self {
        self.volumes.push(volume.to_owned());
        self
    }

    /// The `--image` value for the fake engine.
    fn spec(&self) -> String {
        let binary = match &self.binary {
            JobBinary::Report => work_binaries().report().clone(),
            JobBinary::Probe => work_binaries().probe().clone(),
            JobBinary::Path(path) => path.clone(),
        };
        let mut spec = format!("{}={}", image_id(&self.name), binary.display());
        for volume in &self.volumes {
            spec.push_str(",volume=");
            spec.push_str(volume);
        }
        for arg in &self.args {
            assert!(
                !arg.contains(','),
                "an image argument holds no comma: {arg}"
            );
            spec.push_str(",arg=");
            spec.push_str(arg);
        }
        spec
    }
}

/// The image ID of the image named `name`: `sha256:` and the SHA-256 of
/// `stratum-e2e image <name>`, so every test agrees on it.
pub(crate) fn image_id(name: &str) -> String {
    let digest = Sha256::digest(format!("stratum-e2e image {name}").as_bytes());
    format!("sha256:{}", hex::encode(digest))
}

/// One HTTP/1.1 exchange over a Unix socket, `Connection: close`; the
/// status and the body as JSON (a string if it is not JSON, `null` if
/// empty). `None` if the socket does not answer.
pub(crate) fn unix_call(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&Value>,
) -> Option<(u16, Value)> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(START)).ok()?;
    let body = body.map(Value::to_string).unwrap_or_default();
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).ok()?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let mut payload = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        payload = dechunk(&payload)?;
    }
    let value = if payload.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&payload)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&payload).into_owned()))
    };
    Some((status, value))
}

fn dechunk(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = raw.windows(2).position(|w| w == b"\r\n")?;
        let size =
            usize::from_str_radix(String::from_utf8_lossy(&raw[..line_end]).trim(), 16).ok()?;
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(raw.get(line_end + 2..line_end + 2 + size)?);
        raw = raw.get(line_end + 4 + size..)?;
    }
}

/// Kills the process group recorded in a fake engine's `pgid` file if it
/// can still be the job's (its leader is gone, or its leader's command line
/// names the recorded binary), so no job outlives a test whose fake engine
/// was killed.
fn kill_recorded_group(pgid_file: &Path) {
    let Ok(text) = std::fs::read_to_string(pgid_file) else {
        return;
    };
    let mut lines = text.lines();
    let Some(pgid) = lines
        .next()
        .and_then(|line| line.trim().parse::<i32>().ok())
    else {
        return;
    };
    let binary = lines.next().unwrap_or_default();
    let ours = std::fs::read(format!("/proc/{pgid}/cmdline")).map_or(true, |cmdline| {
        cmdline
            .split(|byte| *byte == 0)
            .any(|arg| !binary.is_empty() && arg == binary.as_bytes())
    });
    if let (true, Some(pid)) = (ours, Pid::from_raw(pgid)) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
}

/// A long-running process of the work stack, restartable, keeping the logs
/// of every instance in one directory.
#[derive(Debug)]
pub(crate) struct Service {
    name: String,
    logs: PathBuf,
    proc: Option<Proc>,
}

impl Service {
    /// A service named `name` whose instances log into `logs`.
    pub(crate) fn new(name: &str, logs: &Path) -> Self {
        Self {
            name: name.to_owned(),
            logs: logs.to_owned(),
            proc: None,
        }
    }

    /// Starts an instance from `command`.
    pub(crate) fn start(&mut self, command: Command) {
        assert!(self.proc.is_none(), "{} already running", self.name);
        self.proc = Some(Proc::spawn(&self.name, command, &self.logs));
    }

    /// Whether an instance is running.
    pub(crate) fn running(&mut self) -> bool {
        self.proc
            .as_mut()
            .is_some_and(|proc| proc.exited().is_none())
    }

    /// The running instance's process ID.
    pub(crate) fn pid(&self) -> u32 {
        self.proc
            .as_ref()
            .map_or_else(|| panic!("{} not running", self.name), Proc::pid)
    }

    /// Kills the instance at once (SIGKILL).
    pub(crate) fn kill(&mut self) {
        let mut proc = self
            .proc
            .take()
            .unwrap_or_else(|| panic!("{} not running", self.name));
        proc.kill();
    }

    /// Stops the instance with SIGTERM (then SIGKILL after 10 s).
    pub(crate) fn stop(&mut self) {
        let mut proc = self
            .proc
            .take()
            .unwrap_or_else(|| panic!("{} not running", self.name));
        proc.terminate();
    }

    /// Waits for a line of the running instance's `stream` that `pick`
    /// accepts; panics with its output if it exits first.
    pub(crate) fn wait_line<T>(&mut self, stream: Stream, pick: impl Fn(&str) -> Option<T>) -> T {
        self.proc
            .as_mut()
            .unwrap_or_else(|| panic!("{} not running", self.name))
            .wait_line(stream, START, pick)
    }

    /// Every instance's output so far, oldest first.
    pub(crate) fn log(&self) -> String {
        let prefix = format!("{}-", self.name);
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.logs)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix))
            })
            .collect();
        files.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
        files
            .iter()
            .map(|path| {
                format!(
                    "--- {}\n{}",
                    path.display(),
                    std::fs::read_to_string(path).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A fake Docker engine in a directory of its own.
#[derive(Debug)]
pub(crate) struct FakeDocker {
    service: Service,
    pub(crate) socket: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) cgroup: PathBuf,
    images: Vec<JobImage>,
}

impl FakeDocker {
    /// Starts `stratum-fake-docker` on `<dir>/docker.sock` with `images`,
    /// writing limit files under `cgroup`, and waits until it answers.
    pub(crate) fn start(dir: &Path, cgroup: &Path, images: Vec<JobImage>) -> Self {
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("fake log directory");
        let mut fake = Self {
            service: Service::new("fake-docker", &logs),
            socket: dir.join("docker.sock"),
            state: dir.join("state"),
            cgroup: cgroup.to_owned(),
            images,
        };
        assert!(
            fake.socket.as_os_str().len() <= SUN_PATH_MAX,
            "socket path {} is too long; set TMPDIR to a shorter directory",
            fake.socket.display()
        );
        fake.restart();
        fake
    }

    /// Starts a new instance over the same state directory (the previous
    /// one killed or stopped): it kills every job group a killed instance
    /// left, as a daemon restart ends every container, and starts empty.
    pub(crate) fn restart(&mut self) {
        let mut command = Command::new(work_binaries().fake_docker());
        command
            .arg("--socket")
            .arg(&self.socket)
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--cgroup-root")
            .arg(&self.cgroup);
        for image in &self.images {
            command.arg("--image").arg(image.spec());
        }
        self.service.start(command);
        self.service.wait_line(Stream::Stderr, |line| {
            line.contains("stratum-fake-docker listening").then_some(())
        });
        eventually("the fake engine to answer", START, || {
            self.call("GET", "/_fake/v1/behaviour", None)
                .and_then(|(status, _)| (status == 200).then_some(()))
        });
    }

    /// Kills the engine at once; its jobs keep running until the next
    /// instance (or the test's end) kills them.
    pub(crate) fn kill(&mut self) {
        self.service.kill();
    }

    /// Stops the engine with SIGTERM: it kills every job first.
    pub(crate) fn stop(&mut self) {
        self.service.stop();
    }

    /// One request to the engine.
    pub(crate) fn call(
        &self,
        method: &str,
        target: &str,
        body: Option<&Value>,
    ) -> Option<(u16, Value)> {
        unix_call(&self.socket, method, target, body)
    }

    /// One control request, asserting 200.
    fn control(&self, method: &str, route: &str, body: Option<&Value>) -> Value {
        let (status, value) = self
            .call(method, &format!("/_fake/v1/{route}"), body)
            .unwrap_or_else(|| panic!("the fake engine answers {method} {route}"));
        assert_eq!(status, 200, "{method} {route}: {value}");
        value
    }

    /// Every Docker API request recorded since the last clear:
    /// `{seq, method, path, route, query, body, status}`, secrets redacted.
    pub(crate) fn requests(&self) -> Vec<Value> {
        self.control("GET", "requests", None)["requests"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// The recorded create bodies, in order.
    pub(crate) fn creates(&self) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|r| r["method"] == "POST" && r["route"] == "/containers/create")
            .map(|r| r["body"].clone())
            .collect()
    }

    /// Clears the request record.
    pub(crate) fn clear_requests(&self) {
        self.control("DELETE", "requests", None);
    }

    /// Replaces the behaviour switches (see the `stratum_fake_docker`
    /// crate documentation), such as
    /// `{"holds": ["create_after"], "limits": "withheld"}`.
    pub(crate) fn behaviour(&self, behaviour: &Value) {
        self.control("PUT", "behaviour", Some(behaviour));
    }

    /// The requests waiting at a hold point.
    pub(crate) fn held(&self) -> Vec<Value> {
        self.control("GET", "held", None)["held"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// Lets the held requests at `point` (all if `None`) go on.
    pub(crate) fn release(&self, point: Option<&str>) -> u64 {
        let body = point.map_or_else(|| json!({}), |point| json!({ "point": point }));
        self.control("POST", "release", Some(&body))["released"]
            .as_u64()
            .unwrap_or_default()
    }

    /// A daemon restart: every running job killed and left `exited` 137.
    /// Returns the container IDs it ended.
    pub(crate) fn daemon_restart(&self) -> Vec<String> {
        self.control("POST", "daemon-restart", None)["ended"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect()
    }

    /// The engine's view of its containers:
    /// `{id, name, image, state, pid, exit_code, labels, lease_dir, ...}`.
    pub(crate) fn containers(&self) -> Vec<Value> {
        self.control("GET", "containers", None)["containers"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// Every job's standard output and error, removed containers included.
    pub(crate) fn job_output(&self) -> String {
        let mut out = String::new();
        for entry in std::fs::read_dir(self.state.join("containers"))
            .into_iter()
            .flatten()
            .flatten()
        {
            for stream in ["stdout", "stderr"] {
                let path = entry.path().join(stream);
                if let Ok(text) = std::fs::read_to_string(&path) {
                    let _ = write!(out, "--- {}\n{text}\n", path.display());
                }
            }
        }
        out
    }

    /// The engine's own log, every instance.
    pub(crate) fn log(&self) -> String {
        self.service.log()
    }
}

impl Drop for FakeDocker {
    fn drop(&mut self) {
        if self.service.running() {
            self.service.stop();
        }
        for entry in std::fs::read_dir(self.state.join("containers"))
            .into_iter()
            .flatten()
            .flatten()
        {
            kill_recorded_group(&entry.path().join("pgid"));
        }
    }
}

/// The work stack's own directories, under one short temporary root.
#[derive(Debug)]
pub(crate) struct WorkDirs {
    /// The lease bridge: the proxy's `--lease-dir` and the runner's
    /// `--lease-bridge` (one host path, as the fake engine sees it).
    pub(crate) leases: PathBuf,
    /// Holds `runner.sock`.
    pub(crate) runner: PathBuf,
    /// The controller's `--proxy-socket-dir`, holding `proxy.sock`.
    pub(crate) proxy: PathBuf,
    /// The cgroup slice stand-in: the fake's and the runner's
    /// `--cgroup-root`.
    pub(crate) cgroup: PathBuf,
    /// The fake engine's directory.
    pub(crate) docker: PathBuf,
    /// The proxy's and runner's logs.
    pub(crate) logs: PathBuf,
    root: TempDir,
}

impl WorkDirs {
    /// The temporary root holding every directory of the work stack.
    pub(crate) fn root(&self) -> &Path {
        self.root.path()
    }

    /// Fresh, empty directories.
    pub(crate) fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("w")
            .tempdir()
            .expect("temp dir");
        let at = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).expect("create dir");
            dir
        };
        let dirs = Self {
            leases: at("leases"),
            runner: at("runner"),
            proxy: at("proxy"),
            cgroup: at("cgroup"),
            docker: at("docker"),
            logs: at("logs"),
            root,
        };
        let lease_socket = dirs.leases.join("0".repeat(32)).join("pod.sock");
        for socket in [
            lease_socket,
            dirs.runner_socket(),
            dirs.proxy_socket(),
            dirs.docker.join("docker.sock"),
        ] {
            assert!(
                socket.as_os_str().len() <= SUN_PATH_MAX,
                "socket path {} is longer than a Unix socket address allows; set TMPDIR to a shorter directory",
                socket.display()
            );
        }
        dirs
    }

    /// `runner.sock`.
    pub(crate) fn runner_socket(&self) -> PathBuf {
        self.runner.join("runner.sock")
    }

    /// `proxy.sock`, which the controller binds.
    pub(crate) fn proxy_socket(&self) -> PathBuf {
        self.proxy.join("proxy.sock")
    }

    /// The test clock file for debug `stratumd serve --test-clock-file`.
    pub(crate) fn clock_file(&self) -> PathBuf {
        self.root.path().join("clock.txt")
    }

    /// The flags `stratumd serve` needs to run work against this stack.
    pub(crate) fn controller_args(&self) -> Vec<OsString> {
        vec![
            "--runner-socket".into(),
            self.runner_socket().into_os_string(),
            "--proxy-socket-dir".into(),
            self.proxy.clone().into_os_string(),
        ]
    }

    /// As [`WorkDirs::controller_args`], also wiring `--test-clock-file`.
    pub(crate) fn controller_args_with_clock(&self) -> Vec<OsString> {
        let mut args = self.controller_args();
        args.push("--test-clock-file".into());
        args.push(self.clock_file().into_os_string());
        args
    }

    /// The lease socket of `lease`.
    pub(crate) fn lease_socket(&self, lease: &str) -> PathBuf {
        self.leases.join(lease).join("pod.sock")
    }

    /// The leases whose socket exists now.
    pub(crate) fn lease_sockets(&self) -> Vec<String> {
        std::fs::read_dir(&self.leases)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join("pod.sock").exists())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .collect()
    }
}

/// A manifest for the report application on `image`, granting `Read` on
/// `reports-input/` and `Read`, `Write` on `reports/`.
pub(crate) fn report_manifest(image: &str) -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image,
        "profile": "job",
        "containers": [
            { "path": "reports-input/", "modes": ["Read"], "operations": ["GET", "HEAD"] },
            { "path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"] },
        ],
        "workspace": "none",
        "max_body_bytes": 65536,
        "limits": { "timeout_secs": 300 },
    })
}

/// A manifest for the probe on `image` (plan Q23): `Read` on
/// `reports-input/`, `Read`, `Write` on `probe/`.
pub(crate) fn probe_manifest(name: &str, image: &str) -> Value {
    json!({
        "name": name,
        "version": "1.0.0",
        "image_id": image,
        "profile": "job",
        "containers": [
            { "path": "reports-input/", "modes": ["Read"], "operations": ["GET", "HEAD"] },
            { "path": "probe/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"] },
        ],
        "workspace": "none",
        "max_body_bytes": 65536,
        "limits": { "timeout_secs": 300 },
    })
}

/// The node plus the proxy, the runner and the fake engine.
#[derive(Debug)]
pub(crate) struct WorkStack {
    /// The fake engine.
    pub(crate) fake: FakeDocker,
    runner: Service,
    proxy: Service,
    /// The gate proxy-listener address the running proxy was given.
    proxy_gate: Option<SocketAddr>,
    /// Every client run the scenario helpers made, as printed (status,
    /// standard output and error): the error bodies the secret search
    /// covers.
    transcript: std::cell::RefCell<Vec<String>>,
    /// The node: signer, controller, pod server and gate.
    pub(crate) node: Stack,
    // Last, so every process above is gone before the directories.
    pub(crate) dirs: WorkDirs,
}

impl WorkStack {
    /// A claimed node with `sets`, the fake engine holding the report
    /// image (`report`) and the probe running its plan (`probe`), and the
    /// runner and proxy started.
    pub(crate) fn fresh(sets: &[&str]) -> Self {
        Self::fresh_with(
            vec![JobImage::report(), JobImage::probe("probe", &[])],
            sets,
        )
    }

    /// As [`WorkStack::fresh`], with the fake engine holding `images`. The
    /// controller is started with [`WorkDirs::controller_args`].
    pub(crate) fn fresh_with(images: Vec<JobImage>, sets: &[&str]) -> Self {
        let mut stack = Self::unclaimed_with(images);
        stack.node.claim_fresh(sets);
        stack
    }

    /// As [`WorkStack::fresh_with`], with `stratumd` driven by a file-backed
    /// test clock initialised to `initial_clock` (see `stratum_controller::FileClock`).
    pub(crate) fn fresh_with_clock(
        images: Vec<JobImage>,
        sets: &[&str],
        initial_clock: &str,
    ) -> Self {
        let dirs = WorkDirs::new();
        write_clock_atomic(&dirs.clock_file(), initial_clock);
        let fake = FakeDocker::start(&dirs.docker, &dirs.cgroup, images);
        let node = Stack::start_unclaimed_with_controller_args(dirs.controller_args_with_clock());
        let mut stack = Self {
            fake,
            runner: Service::new("runner", &dirs.logs),
            proxy: Service::new("proxy", &dirs.logs),
            proxy_gate: None,
            transcript: std::cell::RefCell::default(),
            node,
            dirs,
        };
        stack.start(Part::Runner);
        stack.start(Part::Proxy);
        stack.node.claim_fresh(sets);
        stack
    }

    /// Starts a complete work stack over restored node directories (`dirs`,
    /// `admin_key`), with `images` on a fresh fake engine and an optional
    /// file-backed test clock.
    pub(crate) fn on_restored(
        node_dirs: super::stack::Dirs,
        admin_key: PathBuf,
        images: Vec<JobImage>,
        initial_clock: Option<&str>,
    ) -> Self {
        let dirs = WorkDirs::new();
        let args = if let Some(clock) = initial_clock {
            write_clock_atomic(&dirs.clock_file(), clock);
            dirs.controller_args_with_clock()
        } else {
            dirs.controller_args()
        };
        let fake = FakeDocker::start(&dirs.docker, &dirs.cgroup, images);
        let mut node = Stack::on_with_controller_args(node_dirs, admin_key, args);
        node.start_all();
        let mut stack = Self {
            fake,
            runner: Service::new("runner", &dirs.logs),
            proxy: Service::new("proxy", &dirs.logs),
            proxy_gate: None,
            transcript: std::cell::RefCell::default(),
            node,
            dirs,
        };
        stack.start(Part::Runner);
        stack.start(Part::Proxy);
        stack
    }

    /// Atomically updates the file-backed test clock (`--test-clock-file`).
    pub(crate) fn set_clock(&self, value: &str) {
        write_clock_atomic(&self.dirs.clock_file(), value);
    }

    /// Stops every process of the work stack cleanly.
    pub(crate) fn stop_all(&mut self) {
        if self.proxy.running() {
            self.proxy.stop();
        }
        if self.runner.running() {
            self.runner.stop();
        }
        self.fake.stop();
        self.node.stop_all();
    }

    /// Every part started, the controller with [`WorkDirs::controller_args`]
    /// and the fake engine holding `images`, the node not yet claimed. The
    /// runner and the proxy start before the claim: `stratum setup` claims
    /// only an `unconfigured` node, and an unreachable runner degrades one.
    pub(crate) fn unclaimed_with(images: Vec<JobImage>) -> Self {
        let dirs = WorkDirs::new();
        let fake = FakeDocker::start(&dirs.docker, &dirs.cgroup, images);
        let node = Stack::start_unclaimed_with_controller_args(dirs.controller_args());
        let mut stack = Self {
            fake,
            runner: Service::new("runner", &dirs.logs),
            proxy: Service::new("proxy", &dirs.logs),
            proxy_gate: None,
            transcript: std::cell::RefCell::default(),
            node,
            dirs,
        };
        stack.start(Part::Runner);
        stack.start(Part::Proxy);
        stack
    }

    /// Starts `part` (after it was killed or stopped) and waits until it
    /// answers: the runner's `/v1/info`, the fake's control route, the
    /// node's processes as [`Stack`] waits for them.
    pub(crate) fn start(&mut self, part: Part) {
        match part {
            Part::Signer => self.node.start_signer(),
            Part::Controller => self.node.start_controller(),
            Part::Pod => {
                self.node.start_pod();
                self.node.wait_ready();
            }
            Part::Gate => {
                self.node.start_gate();
                self.node.wait_gate_ready();
                // The proxy keeps the --gate address it was started with,
                // and Stack gives a restarted gate a new proxy-listener
                // port: a running proxy would forward to a dead port.
                if let (true, Some(was)) = (self.proxy.running(), self.proxy_gate) {
                    assert_eq!(
                        was,
                        self.node.proxy_gate(),
                        "the restarted gate's proxy listener moved; the running proxy still \
                         targets the old port (Stack must keep the port, see the wave-1 report)"
                    );
                }
            }
            Part::Fake => self.fake.restart(),
            Part::Runner => {
                let command = runner_command(&self.dirs, &self.fake.socket, &self.node.node_did);
                self.runner.start(command);
                let client = self.runner_client();
                eventually("the runner to answer /v1/info", START, || {
                    assert!(
                        self.runner.running(),
                        "the runner exited:\n{}",
                        self.runner.log()
                    );
                    client.info().ok()
                });
            }
            Part::Proxy => {
                let mut command = Command::new(work_binaries().proxy());
                command
                    .arg("--controller-socket")
                    .arg(self.dirs.proxy_socket())
                    .arg("--signer-socket")
                    .arg(self.node.dirs.signer_app_sock())
                    .arg("--gate")
                    .arg(self.node.proxy_gate().to_string())
                    .arg("--lease-dir")
                    .arg(&self.dirs.leases);
                self.proxy.start(command);
                self.proxy_gate = Some(self.node.proxy_gate());
                std::thread::sleep(Duration::from_millis(200));
                assert!(
                    self.proxy.running(),
                    "the proxy exited:\n{}",
                    self.proxy.log()
                );
            }
        }
    }

    /// Kills `part` at once (SIGKILL). The pod server is stopped through
    /// its launcher. Jobs outlive a killed runner or proxy.
    pub(crate) fn kill(&mut self, part: Part) {
        match part {
            Part::Proxy => self.proxy.kill(),
            Part::Runner => self.runner.kill(),
            Part::Fake => self.fake.kill(),
            Part::Pod => self.node.stop_pod(),
            Part::Signer => self.node.kill_signer(),
            Part::Controller => self.node.kill_controller(),
            Part::Gate => self.node.kill_gate(),
        }
    }

    /// Stops `part` with SIGTERM; the signer and the controller must exit
    /// cleanly.
    pub(crate) fn stop(&mut self, part: Part) {
        match part {
            Part::Signer => self.node.stop_signer(),
            Part::Controller => self.node.stop_controller(),
            Part::Pod => self.node.stop_pod(),
            Part::Gate => self.node.stop_gate(),
            Part::Proxy => self.proxy.stop(),
            Part::Runner => self.runner.stop(),
            Part::Fake => self.fake.stop(),
        }
    }

    /// Kills `part` and starts it again.
    pub(crate) fn restart(&mut self, part: Part) {
        self.kill(part);
        self.start(part);
    }

    /// Whether `point` has been reached.
    pub(crate) fn reached(&self, point: Point<'_>) -> bool {
        match point {
            Point::FakeRequest {
                method,
                route_suffix,
            } => self.fake.requests().iter().any(|r| {
                r["method"] == method
                    && r["route"]
                        .as_str()
                        .is_some_and(|route| route.ends_with(route_suffix))
            }),
            Point::Held(at) => self.fake.held().iter().any(|held| held["point"] == at),
            Point::LeaseSocket(None) => !self.dirs.lease_sockets().is_empty(),
            Point::LeaseSocket(Some(lease)) => self.dirs.lease_socket(lease).exists(),
            Point::Log { part, text } => self.log(part).contains(text),
        }
    }

    /// Waits up to `timeout` until `point` is reached; panics with every
    /// log otherwise.
    pub(crate) fn wait_for(&self, point: Point<'_>, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.reached(point) {
            assert!(
                Instant::now() < deadline,
                "{point:?} not reached within {timeout:?}:\n{}",
                self.all_logs()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for `point`, then kills `part` ([`WorkStack::kill`]).
    pub(crate) fn kill_at(&mut self, part: Part, point: Point<'_>, timeout: Duration) {
        self.wait_for(point, timeout);
        self.kill(part);
    }

    /// Approves `manifest` with the real client
    /// (`stratum --json application add <file> --yes`) and returns the
    /// application ID.
    pub(crate) fn approve(&self, manifest: &Value) -> String {
        let file = self
            .node
            .dirs
            .work
            .join(format!("manifest-{}.json", random_hex16()));
        write_file(&file, manifest.to_string().as_bytes());
        let run = self
            .node
            .admin(&["--json", "application", "add", path_str(&file), "--yes"])
            .ok();
        let json = result_of(&run.json());
        assert_eq!(json["state"], "approved", "{run}");
        json["application"]
            .as_str()
            .unwrap_or_else(|| panic!("an application ID: {run}"))
            .to_owned()
    }

    /// A client of the runner's socket.
    pub(crate) fn runner_client(&self) -> RunnerClient {
        RunnerClient::new(self.dirs.runner_socket())
    }

    /// Every log `part` has written, every instance, oldest first.
    pub(crate) fn log(&self, part: Part) -> String {
        match part {
            Part::Proxy => self.proxy.log(),
            Part::Runner => self.runner.log(),
            Part::Fake => self.fake.log(),
            Part::Signer | Part::Controller | Part::Pod | Part::Gate => {
                let prefix = match part {
                    Part::Signer => "signer-",
                    Part::Controller => "stratumd-",
                    Part::Pod => "pod-",
                    _ => "gate-",
                };
                read_logs(&self.node.dirs.logs, prefix)
            }
        }
    }

    /// Everything any process or job of this stack has written: every
    /// instance of every part, and every job's output. For the secret
    /// searches (E3b.30) and failure messages.
    pub(crate) fn all_logs(&self) -> String {
        [
            Part::Signer,
            Part::Controller,
            Part::Pod,
            Part::Gate,
            Part::Proxy,
            Part::Runner,
            Part::Fake,
        ]
        .into_iter()
        .map(|part| self.log(part))
        .chain(std::iter::once(self.fake.job_output()))
        .collect::<Vec<_>>()
        .join("\n")
    }
}

/// The member-facing and job-facing steps of a scenario, through the real
/// client (`stratum app …`) and the store. Every client run is kept for the
/// secret search ([`WorkStack::assert_no_secret_anywhere`]).
impl WorkStack {
    /// Runs `stratum` as `tenant` through the gate, keeping its output.
    pub(crate) fn as_member(&self, tenant: &Tenant, args: &[&str]) -> Run {
        let run = self.node.tenant(tenant, args);
        self.transcript.borrow_mut().push(run.to_string());
        run
    }

    /// Runs `stratum` signed with the administrator's key through the
    /// gate, as a member would (`--origin`, `--connect`), keeping its
    /// output: the administrator's key on a tenant route (E3b.6).
    pub(crate) fn as_admin_member(&self, args: &[&str]) -> Run {
        let connect = self.node.gate().to_string();
        let mut all = vec!["--key-file", path_str(&self.node.admin_key)];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--origin", super::ORIGIN, "--connect", &connect]);
        let run = super::stack::stratum(&all);
        self.transcript.borrow_mut().push(run.to_string());
        run
    }

    /// Runs `stratum` as the administrator, keeping its output.
    pub(crate) fn as_admin(&self, args: &[&str]) -> Run {
        let run = self.node.admin(args);
        self.transcript.borrow_mut().push(run.to_string());
        run
    }

    /// A new member named `name`, admitted (`active`), with
    /// `reports-input/` holding one file, `input`: the listing the report
    /// application reads.
    pub(crate) fn member(&self, name: &str, input: &[u8]) -> Tenant {
        let tenant = self.node.new_tenant(name);
        self.node.admit(&tenant);
        self.node.put(&tenant, "reports-input/in.txt", input).ok();
        tenant
    }

    /// `stratum app install <application> --yes` as `tenant` with `extra`
    /// flags: the client previews, writes and reads back each granted
    /// container's ACL, then consents. Returns the client's report; the
    /// installation is `active`.
    pub(crate) fn install(&self, tenant: &Tenant, application: &str, extra: &[&str]) -> Value {
        let mut args = vec!["--json", "app", "install", application, "--yes"];
        args.extend_from_slice(extra);
        let run = self.as_member(tenant, &args).ok();
        let report = run.json();
        assert_eq!(report["consented"], true, "{run}");
        let installation = report["installation"]
            .as_str()
            .unwrap_or_else(|| panic!("an installation ID: {run}"));
        let shown = self.show_installation(tenant, installation);
        assert_eq!(shown["state"], "active", "{shown}");
        report
    }

    /// `stratum app show <installation>` as `tenant`.
    pub(crate) fn show_installation(&self, tenant: &Tenant, installation: &str) -> Value {
        self.as_member(tenant, &["--json", "app", "show", installation])
            .ok()
            .json()
    }

    /// `stratum app run <installation> --period <period> --yes` as
    /// `tenant`; the node's answer (`job`, `state`).
    pub(crate) fn run_period(&self, tenant: &Tenant, installation: &str, period: u64) -> Value {
        let period = period.to_string();
        let run = self
            .as_member(
                tenant,
                &[
                    "--json",
                    "app",
                    "run",
                    installation,
                    "--period",
                    &period,
                    "--yes",
                ],
            )
            .ok();
        result_of(&run.json())
    }

    /// The jobs of `installation` as `stratum app jobs` shows them to
    /// `tenant`.
    pub(crate) fn jobs(&self, tenant: &Tenant, installation: &str) -> Vec<Value> {
        let run = self
            .as_member(tenant, &["--json", "app", "jobs", installation])
            .ok();
        run.json()["jobs"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| panic!("a job list: {run}"))
    }

    /// Waits up to `timeout` until the job of `installation` for `period`
    /// satisfies `done`, and returns it; panics with every log otherwise.
    pub(crate) fn wait_job(
        &self,
        tenant: &Tenant,
        installation: &str,
        period: u64,
        timeout: Duration,
        done: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let job = self
                .jobs(tenant, installation)
                .into_iter()
                .find(|job| job["period"] == period);
            if let Some(job) = job.filter(|job| done(job)) {
                return job;
            }
            assert!(
                Instant::now() < deadline,
                "the job of {installation} for period {period} did not settle within \
                 {timeout:?}: {:?}\n{}",
                self.jobs(tenant, installation),
                self.all_logs()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Waits up to `timeout` until the job of `installation` for `period`
    /// satisfies `done` in the live store (read-only), and returns it. Useful
    /// after advancing the file-backed test clock past real time where CLI
    /// NIP-98 signatures would be outside the window.
    pub(crate) fn wait_store_job(
        &self,
        installation: &str,
        period: u64,
        timeout: Duration,
        done: impl Fn(&stratum_store::Job) -> bool,
    ) -> stratum_store::Job {
        let deadline = Instant::now() + timeout;
        loop {
            let store = Store::open_read_only(self.node.dirs.state.join("stratum.db"))
                .expect("open store read-only");
            let jobs = store.jobs_of(installation).expect("jobs_of");
            if let Some(job) = jobs
                .into_iter()
                .find(|job| job.period() == period && done(job))
            {
                return job;
            }
            assert!(
                Instant::now() < deadline,
                "store job of {installation} period {period} did not settle within {timeout:?}:\n{}",
                self.all_logs()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Sends one signed tenant request directly over `tenant.sock` with NIP-98
    /// `created_at` set to `at`, returning `(status, parsed_json)`.
    pub(crate) fn tenant_signed_at(
        &self,
        tenant: &Tenant,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        at: u64,
    ) -> (u16, Value) {
        let auth = super::http::sign(
            &tenant.secret,
            method,
            &format!("{}{path}", super::ORIGIN),
            body,
            at,
        );
        let socket = self.node.dirs.run.join("tenant.sock");
        let mut stream = UnixStream::connect(&socket).expect("connect tenant.sock");
        stream.set_read_timeout(Some(START)).expect("timeout");
        let payload = body.unwrap_or_default();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: {auth}\r\nConnection: close\r\n"
        );
        if body.is_some() {
            let _ = write!(
                head,
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            );
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).expect("write head");
        if !payload.is_empty() {
            stream.write_all(payload).expect("write body");
        }
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or_else(|| panic!("incomplete response: {}", String::from_utf8_lossy(&raw)));
        let resp_head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let status = resp_head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("status");
        let mut resp_body = raw[split + 4..].to_vec();
        if resp_head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            resp_body = dechunk(&resp_body).expect("dechunk");
        }
        let value = if resp_body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&resp_body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&resp_body).into_owned()))
        };
        (status, value)
    }

    /// Reads an application key's secret from the signer's keystore for
    /// direct-signing negative tests (E3b.22 three-place refusal).
    pub(crate) fn signer_app_key_secret(&self, app_did: &str) -> stratum_node_core::NostrSecretKey {
        let hex_pk = app_did
            .strip_prefix("did:nostr:")
            .unwrap_or(app_did)
            .to_ascii_lowercase();
        for (name, raw) in signer_keys(&self.node.dirs.keys) {
            if let Ok(sk) = stratum_node_core::NostrSecretKey::from_hex(&hex::encode(&raw)) {
                if sk.public().to_hex() == hex_pk {
                    return sk;
                }
            }
            let _ = name;
        }
        panic!("application key {app_did} not found in signer keystore");
    }

    /// Every audit record so far, as (action, detail), read from the live
    /// store.
    pub(crate) fn audit(&self) -> Vec<(String, BTreeMap<String, String>)> {
        let store = Store::open_read_only(self.node.dirs.state.join("stratum.db"))
            .expect("open the store read-only");
        store
            .audit_entries(0, 100_000)
            .expect("audit entries")
            .iter()
            .map(|entry| {
                let record = entry.record();
                (
                    record.action().to_owned(),
                    record
                        .detail()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                )
            })
            .collect()
    }

    /// The audit records of `action` whose details mention `needle` (an
    /// installation, job or lease ID).
    pub(crate) fn audited(&self, action: &str, needle: &str) -> usize {
        self.audit()
            .iter()
            .filter(|(name, detail)| name == action && detail.values().any(|v| v.contains(needle)))
            .count()
    }

    /// Makes the next container start wait at the fake's `start_after`
    /// hold, so its lease secret can be read ([`WorkStack::held_secret`]).
    pub(crate) fn hold_starts(&self) {
        self.fake.behaviour(&json!({ "holds": ["start_after"] }));
    }

    /// Waits for a start held by [`WorkStack::hold_starts`], reads the held
    /// container's lease secret from the engine's inspect answer (the
    /// daemon shows `Config.Env`, as the contract's trust boundary says),
    /// lifts the hold and lets the start go on. Returns the secret's hex.
    pub(crate) fn held_secret(&self) -> String {
        self.wait_for(Point::Held("start_after"), START);
        let held = self.fake.held();
        let name = held
            .iter()
            .find(|h| h["point"] == "start_after")
            .and_then(|h| h["name"].as_str())
            .unwrap_or_else(|| panic!("a held start names its container: {held:?}"))
            .to_owned();
        let secret = self.secret_of(&name);
        self.fake.behaviour(&json!({}));
        self.fake.release(None);
        secret
    }

    /// As [`WorkStack::held_secret`], without a hold: waits until exactly
    /// `n` containers are running at once and every one of them has written
    /// `marker` to its standard error (a report paused by its pause file
    /// writes `"paused"`), then reads each one's lease secret from the
    /// engine's inspect answer. The jobs are still running when it returns.
    ///
    /// Holding several starts at once across owners is not possible: the
    /// controller's unscoped container list takes the runner's all-owners
    /// lock, which queues behind a held create and holds every later create
    /// back (see the wave-2 report).
    pub(crate) fn running_secrets(&self, n: usize, marker: &str) -> Vec<String> {
        let deadline = Instant::now() + START;
        let names = loop {
            let running: Vec<Value> = self
                .fake
                .containers()
                .into_iter()
                .filter(|c| c["state"] == "running")
                .collect();
            let all_marked = running.iter().all(|c| {
                c["stderr"]
                    .as_str()
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .is_some_and(|text| text.contains(marker))
            });
            if running.len() == n && all_marked {
                break running
                    .iter()
                    .filter_map(|c| c["name"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>();
            }
            assert!(
                Instant::now() < deadline,
                "{n} containers were not running together with {marker:?} within {START:?}: \
                 {running:?}\n{}",
                self.all_logs()
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        names.iter().map(|name| self.secret_of(name)).collect()
    }

    /// The lease secret of container `name`, from the engine's inspect
    /// answer.
    fn secret_of(&self, name: &str) -> String {
        let (status, inspect) = self
            .fake
            .call("GET", &format!("/v1.47/containers/{name}/json"), None)
            .expect("the engine answers inspect");
        assert_eq!(status, 200, "inspect {name}: {inspect}");
        let secret = inspect["Config"]["Env"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(|var| var.strip_prefix("STRATUM_LEASE_SECRET="))
            .unwrap_or_else(|| panic!("container {name} carries its lease secret"))
            .to_owned();
        assert_eq!(secret.len(), 64, "a lease secret is 64 hex characters");
        secret
    }

    /// E3b.30: no report body outside the pods. Searches every log, job
    /// output aside, the fake engine's record, every client run of the
    /// helpers and every audit record for each of `bodies` (the result
    /// resources the jobs wrote, which live in the pod data alone), and
    /// panics naming each hit.
    pub(crate) fn assert_no_report_body_outside_pods(&self, bodies: &[&[u8]]) {
        let logs = [
            Part::Signer,
            Part::Controller,
            Part::Pod,
            Part::Gate,
            Part::Proxy,
            Part::Runner,
            Part::Fake,
        ]
        .into_iter()
        .map(|part| self.log(part))
        .collect::<Vec<_>>()
        .join("\n");
        let mut haystacks: Vec<(String, Vec<u8>)> = vec![
            ("logs".to_owned(), logs.into_bytes()),
            (
                "fake engine record".to_owned(),
                serde_json::to_vec(&self.fake.requests()).expect("json"),
            ),
            (
                "client runs".to_owned(),
                self.transcript.borrow().join("\n").into_bytes(),
            ),
        ];
        for (action, detail) in self.audit() {
            haystacks.push((
                format!("audit {action}"),
                format!("{action} {detail:?}").into_bytes(),
            ));
        }
        let mut hits = Vec::new();
        for (n, body) in bodies.iter().enumerate() {
            assert!(!body.is_empty(), "a report body to search for");
            for (what, haystack) in &haystacks {
                if contains_bytes(haystack, body) {
                    hits.push(format!("report body #{n} in {what}"));
                }
            }
        }
        assert!(hits.is_empty(), "report bodies found: {hits:#?}");
    }

    /// E3b.30: searches everything this stack has written for each lease
    /// secret in `secrets`, for every signing key the signer holds (the
    /// node key and every application key, read from its keystore), for the
    /// controller's pod admin key, and for every client key the tests made
    /// (members' and the administrator's), in every encoding a log could
    /// carry them, and panics naming each hit.
    ///
    /// Searched: every log of every part and instance; every job's output;
    /// the fake engine's request record; every client run of the scenario
    /// helpers (their answers and error bodies); every file under the
    /// node's directories (store and its WAL, run, control, pod data,
    /// backups, logs; the signer's keystore alone excepted, which must
    /// hold the keys) and under the work stack's (lease bridge, fake
    /// engine state, cgroup files, logs); and every audit record. The
    /// files that legitimately hold a key are skipped: the keystore, the
    /// pod admin key file and the clients' own key files (`*.nsec`).
    pub(crate) fn assert_no_secret_anywhere(&self, secrets: &[&str]) {
        let mut needles: Vec<(String, Vec<u8>)> = Vec::new();
        for (n, secret) in secrets.iter().enumerate() {
            let raw = hex::decode(secret).expect("a lease secret is hex");
            for (i, needle) in secret_encodings(&raw).into_iter().enumerate() {
                needles.push((format!("lease secret #{n} encoding {i}"), needle));
            }
        }
        for (name, raw) in signer_keys(&self.node.dirs.keys) {
            for (i, needle) in secret_encodings(&raw).into_iter().enumerate() {
                needles.push((format!("signer key {name} encoding {i}"), needle));
            }
        }
        let pod_admin_key = self.node.dirs.control.join("admin-key");
        if let Some(raw) = std::fs::read_to_string(&pod_admin_key)
            .ok()
            .and_then(|text| hex::decode(text.trim()).ok())
        {
            for (i, needle) in secret_encodings(&raw).into_iter().enumerate() {
                needles.push((format!("pod admin key encoding {i}"), needle));
            }
        }
        for (name, nsec, raw) in client_keys(&self.node.dirs.work) {
            needles.push((format!("client key {name} as nsec"), nsec.into_bytes()));
            for (i, needle) in secret_encodings(&raw).into_iter().enumerate() {
                needles.push((format!("client key {name} encoding {i}"), needle));
            }
        }
        assert!(
            needles.len() > 6,
            "the signer holds at least the node key, so there is something to search for"
        );

        let mut haystacks: Vec<(String, Vec<u8>)> = vec![
            ("logs".to_owned(), self.all_logs().into_bytes()),
            (
                "fake engine record".to_owned(),
                serde_json::to_vec(&self.fake.requests()).expect("json"),
            ),
            (
                "client runs".to_owned(),
                self.transcript.borrow().join("\n").into_bytes(),
            ),
        ];
        for (action, detail) in self.audit() {
            haystacks.push((
                format!("audit {action}"),
                format!("{action} {detail:?}").into_bytes(),
            ));
        }
        let skip = [self.node.dirs.keys.clone(), pod_admin_key];
        for root in [self.node.dirs.root(), self.dirs.root()] {
            collect_files(root, &skip, &mut haystacks);
        }

        let mut hits = Vec::new();
        for (what, haystack) in &haystacks {
            for (name, needle) in &needles {
                if contains_bytes(haystack, needle) {
                    hits.push(format!("{name} in {what}"));
                }
            }
        }
        assert!(hits.is_empty(), "secrets found: {hits:#?}");
    }
}

/// Every encoding of 32 secret bytes a log or a file could carry.
fn secret_encodings(raw: &[u8]) -> Vec<Vec<u8>> {
    use base64::Engine as _;
    let hex_lower = hex::encode(raw);
    vec![
        raw.to_vec(),
        hex_lower.clone().into_bytes(),
        hex_lower.to_uppercase().into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(raw)
            .into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(&hex_lower)
            .into_bytes(),
    ]
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// The secret bytes of every key in the signer's keystore (version 2: one
/// file per key, its second line the secret's hex), by file name.
fn signer_keys(keys: &Path) -> Vec<(String, Vec<u8>)> {
    std::fs::read_dir(keys)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path()).ok()?;
            let line = text.lines().nth(1)?.trim();
            let raw = hex::decode(line).ok().filter(|raw| raw.len() == 32)?;
            Some((entry.file_name().to_string_lossy().into_owned(), raw))
        })
        .collect()
}

/// Every client key file (`*.nsec`) in `dir`: its name, its `nsec` text
/// and the 32 secret bytes that text encodes.
fn client_keys(dir: &Path) -> Vec<(String, String, Vec<u8>)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "nsec"))
        .filter_map(|entry| {
            let nsec = std::fs::read_to_string(entry.path())
                .ok()?
                .trim()
                .to_owned();
            let raw = nsec_bytes(&nsec)?;
            Some((entry.file_name().to_string_lossy().into_owned(), nsec, raw))
        })
        .collect()
}

/// The 32 bytes a bech32 `nsec1…` string carries (NIP-19). Only the data
/// is read; the checksum is not verified, because the client wrote the
/// file and the search only needs the bytes to look for.
fn nsec_bytes(nsec: &str) -> Option<Vec<u8>> {
    const CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let data = nsec.strip_prefix("nsec1")?;
    let data = data.get(..data.len().checked_sub(6)?)?;
    let mut out = Vec::with_capacity(32);
    let (mut acc, mut bits) = (0_u32, 0_u32);
    for c in data.bytes() {
        let value = CHARSET.iter().position(|&x| x == c)?;
        acc = (acc << 5) | u32::try_from(value).ok()?;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((acc >> bits) & 0xff).ok()?);
        }
    }
    (out.len() == 32).then_some(out)
}

/// Every regular file under `dir`, except under any of `skip` and client
/// key files (`*.nsec`), with its bytes. Sockets and unreadable files are
/// passed over.
fn collect_files(dir: &Path, skip: &[PathBuf], out: &mut Vec<(String, Vec<u8>)>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if skip.contains(&path) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_files(&path, skip, out);
        } else if kind.is_file() && path.extension().is_none_or(|ext| ext != "nsec") {
            if let Ok(bytes) = std::fs::read(&path) {
                out.push((path.display().to_string(), bytes));
            }
        }
    }
}

/// Atomically replaces `path` with `value` (write sibling temp file, then
/// rename), so `stratumd`'s `FileClock` never observes a partial write.
fn write_clock_atomic(path: &Path, value: &str) {
    let tmp = path.with_extension(format!("tmp-{}", random_hex16()));
    write_file(&tmp, format!("{value}\n").as_bytes());
    std::fs::rename(&tmp, path).expect("rename test clock file");
}

/// The node's answer inside a client `--json` report: a mutation prints
/// `{"operation_id", "result"}`, a read prints the answer itself.
pub(crate) fn result_of(json: &Value) -> Value {
    if json.get("operation_id").is_some() {
        if let Some(result) = json.get("result") {
            return result.clone();
        }
    }
    json.clone()
}

/// `stratum-runner serve` for node `node` against the fake engine on
/// `docker_socket`, with the work directories' socket, lease bridge and
/// cgroup root, and the default ceilings.
pub(crate) fn runner_command(dirs: &WorkDirs, docker_socket: &Path, node: &str) -> Command {
    let mut command = Command::new(work_binaries().runner());
    command
        .arg("serve")
        .arg("--socket")
        .arg(dirs.runner_socket())
        .arg("--docker-socket")
        .arg(docker_socket)
        .arg("--node")
        .arg(node)
        .arg("--lease-bridge")
        .arg(&dirs.leases)
        .arg("--cgroup-root")
        .arg(&dirs.cgroup);
    command
}

/// Every log file in `dir` whose name starts with `prefix`, oldest first.
fn read_logs(dir: &Path, prefix: &str) -> String {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    files.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
    files
        .iter()
        .map(|path| {
            format!(
                "--- {}\n{}",
                path.display(),
                std::fs::read_to_string(path).unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{DidNostr, InstallationId, NostrSecretKey, PodPath, UnixTime};
    use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret};
    use stratum_work_wire::runner::{CreateRequest, JobEnv, RunLimits};

    use super::*;

    /// A stand-in job: records its arguments beside its lease directory
    /// (`$RECORD`, or the `--lease-dir` value when the environment has no
    /// `RECORD`, as from the runner, which passes only the `STRATUM_*`
    /// names), then runs until killed, with a child in its group. It carries
    /// its own `PATH`.
    fn stand_in(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("stand-in.sh");
        let script = format!(
            "#!/bin/sh\nexport PATH='{}'\nRECORD=\"${{RECORD:-$2}}\"\n\
             printf '%s\\n' \"$@\" > \"$RECORD.args\"\n\
             echo stand-in started\nsleep 1000 &\nwhile :; do sleep 0.05; done\n",
            std::env::var("PATH").unwrap_or_default()
        );
        write_file(&path, script.as_bytes());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    fn alive(pid: u64) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(") ")
                    .map(|(_, rest)| !rest.starts_with('Z'))
            })
            .unwrap_or(false)
    }

    /// Creates and starts container `name` of image `stand-in` with a lease
    /// mount, as the runner would; returns its process ID.
    fn run_stand_in(fake: &FakeDocker, dirs: &WorkDirs, name: &str) -> u64 {
        let lease = dirs.leases.join(name);
        std::fs::create_dir_all(&lease).expect("lease dir");
        let body = json!({
            "Image": image_id("stand-in"),
            "Env": [
                format!("PATH={}", std::env::var("PATH").unwrap_or_default()),
                format!("RECORD={}", lease.display()),
                "STRATUM_LEASE_SECRET=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            ],
            "Labels": { "org.stratum.lease": name },
            "HostConfig": { "Mounts": [{ "Type": "bind", "Source": lease, "Target": "/run/stratum", "ReadOnly": true }] },
        });
        let (status, created) = fake
            .call(
                "POST",
                &format!("/v1.47/containers/create?name={name}&platform="),
                Some(&body),
            )
            .expect("create answered");
        assert_eq!(status, 201, "created: {created}");
        let id = created["Id"].as_str().expect("id").to_owned();
        let (status, _) = fake
            .call("POST", &format!("/v1.47/containers/{id}/start"), None)
            .expect("start answered");
        assert_eq!(status, 204, "started");
        fake.containers()
            .iter()
            .find(|c| c["id"] == id.as_str())
            .and_then(|c| c["pid"].as_u64())
            .expect("a running process")
    }

    #[test]
    fn e3b_18_the_fake_engine_runs_a_stand_in_job_and_acts_at_named_points() {
        let dirs = WorkDirs::new();
        let job = stand_in(&dirs.logs);
        let mut fake = FakeDocker::start(
            &dirs.docker,
            &dirs.cgroup,
            vec![
                JobImage::stand_in("stand-in", &job),
                JobImage::stand_in("volumed", &job).with_volume("/data"),
            ],
        );
        let pid = run_stand_in(&fake, &dirs, "job1");
        let args = eventually("the job's arguments", START, || {
            std::fs::read_to_string(dirs.leases.join("job1.args")).ok()
        });
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            vec!["--lease-dir", path_str(&dirs.leases.join("job1"))],
            "the job is given its lease directory"
        );
        assert_eq!(fake.creates().len(), 1, "one create recorded");
        let recorded = serde_json::to_string(&fake.requests()).expect("json");
        assert!(
            !recorded.contains("00112233445566778899aabbccddeeff"),
            "the secret is never recorded"
        );
        eventually("the job's output", START, || {
            fake.job_output().contains("stand-in started").then_some(())
        });

        fake.behaviour(&json!({ "holds": ["start_after"] }));
        let lease = dirs.leases.join("job2");
        std::fs::create_dir_all(&lease).expect("lease dir");
        let socket = fake.socket.clone();
        let holder = std::thread::spawn(move || {
            let body = json!({
                "Image": image_id("stand-in"),
                "Env": [format!("PATH={}", std::env::var("PATH").unwrap_or_default()), format!("RECORD={}", lease.display())],
                "HostConfig": { "Mounts": [{ "Type": "bind", "Source": lease, "Target": "/run/stratum", "ReadOnly": true }] },
            });
            unix_call(
                &socket,
                "POST",
                "/v1.47/containers/create?name=job2&platform=",
                Some(&body),
            );
            unix_call(&socket, "POST", "/v1.47/containers/job2/start", None)
        });
        eventually("the start to be held", START, || {
            fake.held()
                .iter()
                .any(|h| h["point"] == "start_after")
                .then_some(())
        });
        assert_eq!(fake.release(Some("start_after")), 1, "released");
        let (status, _) = holder.join().expect("thread").expect("answered");
        assert_eq!(status, 204, "the held start answers once released");
        fake.behaviour(&json!({}));

        let ended = fake.daemon_restart();
        assert_eq!(ended.len(), 2, "both jobs ended");
        assert!(!alive(pid), "the first job is gone");
        assert!(
            fake.containers()
                .iter()
                .all(|c| c["state"] == "exited" && c["exit_code"] == 137),
            "every container exited 137"
        );

        let pid = run_stand_in(&fake, &dirs, "job3");
        fake.kill();
        std::thread::sleep(Duration::from_millis(100));
        assert!(alive(pid), "a job outlives a killed engine");
        fake.restart();
        eventually("the restarted engine to end the left job", START, || {
            (!alive(pid)).then_some(())
        });
        assert!(
            fake.log().contains("POST /v1.47/containers/create -> 201"),
            "the engine logs requests"
        );

        let pid = run_stand_in(&fake, &dirs, "job4");
        drop(fake);
        eventually("dropping the engine to end its jobs", START, || {
            (!alive(pid)).then_some(())
        });
    }

    #[test]
    fn work_service_kills_and_restarts_a_stand_in_child_keeping_every_log() {
        let dirs = WorkDirs::new();
        let mut service = Service::new("stand-in", &dirs.logs);
        let command = || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "echo instance $$; exec sleep 1000"]);
            command
        };
        service.start(command());
        let first = service.pid();
        service.wait_line(Stream::Stdout, |line| {
            line.starts_with("instance").then_some(())
        });
        service.kill();
        assert!(!alive(u64::from(first)), "killed at once");
        assert!(!service.running(), "not running after kill");
        service.start(command());
        let second = service.pid();
        assert_ne!(first, second, "a new instance");
        service.wait_line(Stream::Stdout, |line| {
            line.starts_with("instance").then_some(())
        });
        service.stop();
        assert!(!alive(u64::from(second)), "stopped");
        let log = service.log();
        assert!(
            log.contains(&format!("instance {first}"))
                && log.contains(&format!("instance {second}")),
            "both instances' logs kept: {log}"
        );
    }

    #[test]
    fn work_image_ids_are_stable_and_well_formed() {
        let id = image_id("report");
        assert_eq!(id, image_id("report"), "stable");
        assert_ne!(id, image_id("probe"), "distinct");
        let hex = id.strip_prefix("sha256:").expect("prefix");
        assert!(
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "{id}"
        );
        let dirs = WorkDirs::new();
        let args: Vec<String> = dirs
            .controller_args()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "--runner-socket", "flag");
        assert_eq!(args[2], "--proxy-socket-dir", "flag");
        assert!(dirs.lease_sockets().is_empty(), "no lease yet");
    }

    /// A create the runner's request names, with a fresh secret; returns
    /// the request and the secret's hex.
    fn create_request(owner: &DidNostr, lease: LeaseId) -> (CreateRequest, String) {
        let secret = LeaseSecret::generate().expect("random");
        let hex = secret.expose_hex().to_string();
        let request = CreateRequest {
            lease,
            owner: *owner,
            generation: 1,
            installation: InstallationId::from_bytes([1; 16]),
            image_id: image_id("stand-in").parse().expect("image ID"),
            limits: RunLimits {
                cpus_milli: 1500,
                memory_bytes: 536_870_912,
                pids: 128,
                tmp_bytes: 67_108_864,
            },
            env: JobEnv {
                lease_secret: secret,
                lease_deadline: UnixTime::from_secs(super::super::now_secs() + 600),
                pod: PodPath::pod_root(owner),
                installation: InstallationId::from_bytes([1; 16]),
                period: 3,
                period_start: None,
                period_end: None,
            },
            workspace: None,
            not_after: not_after(),
        };
        (request, hex)
    }

    /// The runner's real `DockerBackend` (bollard) against the fake: every
    /// call it makes decodes, what it sends is the fixed profile (bind
    /// `Mounts` only, no `Binds`, no `StorageOpt`, logging and network
    /// `none`), limits read back from the fake's cgroup files are verified,
    /// and withheld ones make the runner kill the container.
    #[test]
    fn e3b_13_the_runners_bollard_backend_drives_the_fake_engine() {
        let dirs = WorkDirs::new();
        let job = stand_in(&dirs.logs);
        let fake = FakeDocker::start(
            &dirs.docker,
            &dirs.cgroup,
            vec![JobImage::stand_in("stand-in", &job)],
        );
        let node = NostrSecretKey::from_bytes(&[7; 32]).expect("key").public();
        let owner = NostrSecretKey::from_bytes(&[9; 32]).expect("key").public();
        let mut runner = Service::new("runner", &dirs.logs);
        runner.start(runner_command(&dirs, &fake.socket, &node.to_string()));
        let client = RunnerClient::new(dirs.runner_socket());
        let info = eventually("the runner to answer", START, || {
            assert!(runner.running(), "the runner exited:\n{}", runner.log());
            client.info().ok()
        });
        assert_eq!(info.node, node, "the runner's node");
        assert_eq!(
            info.images
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec![image_id("stand-in")],
            "images read through bollard"
        );

        let lease = LeaseId::from_bytes([0xab; 16]);
        std::fs::create_dir_all(dirs.leases.join(lease.to_hex())).expect("lease directory");
        let (request, secret) = create_request(&owner, lease);
        let created = client
            .create(&request)
            .unwrap_or_else(|err| panic!("created: {err:?}\n{}", runner.log()));
        assert!(
            created.limits_verified,
            "limits read back and verified:\n{}",
            runner.log()
        );
        let body = fake.creates().pop().expect("one create recorded");
        let host = &body["HostConfig"];
        assert!(host.get("Binds").is_none(), "no Binds: {host}");
        assert!(host.get("StorageOpt").is_none(), "no StorageOpt: {host}");
        assert_eq!(
            host["Mounts"],
            json!([{ "Target": "/run/stratum", "Source": dirs.leases.join(lease.to_hex()),
                     "Type": "bind", "ReadOnly": true }]),
            "the lease directory alone, read-only"
        );
        assert_eq!(host["LogConfig"]["Type"], "none", "logging off");
        assert_eq!(host["NetworkMode"], "none", "no network");
        let args = eventually("the job to start", START, || {
            std::fs::read_to_string(dirs.leases.join(lease.to_hex()).with_extension("args"))
                .ok()
                .filter(|args| args.contains("--lease-dir"))
        });
        assert!(
            args.contains("--lease-dir"),
            "the job got its lease directory: {args}"
        );

        let again = client.create(&request).expect("the same create again");
        assert_eq!(
            again.id, created.id,
            "the same container, its identity matched through inspect"
        );
        let listed = client.containers(None).expect("list");
        assert_eq!(listed.containers.len(), 1, "one container");
        assert_eq!(listed.containers[0].lease, lease, "listed by lease");
        let stopped = client.stop(&lease).expect("stop");
        assert_eq!(stopped.exit_code, Some(143), "SIGTERM ended it");
        client.remove(&lease).expect("remove");
        assert!(
            client.containers(None).expect("list").containers.is_empty(),
            "removed"
        );

        fake.behaviour(&json!({ "limits": "withheld" }));
        let lease = LeaseId::from_bytes([0xcd; 16]);
        std::fs::create_dir_all(dirs.leases.join(lease.to_hex())).expect("lease directory");
        let (request, _) = create_request(&owner, lease);
        let created = client.create(&request).expect("created");
        assert!(
            !created.limits_verified,
            "missing limit files are not verified"
        );
        assert!(
            fake.requests().iter().any(|r| r["method"] == "POST"
                && r["route"]
                    .as_str()
                    .is_some_and(|route| route.ends_with("/kill"))),
            "the runner killed the unverified container"
        );

        let everything = format!(
            "{}\n{}\n{}",
            runner.log(),
            fake.log(),
            serde_json::to_string(&fake.requests()).expect("json")
        );
        assert!(
            !everything.contains(&secret),
            "no lease secret in the runner's or the fake's logs or record"
        );
    }

    /// The secret search can fail: a lease secret planted in the lease
    /// bridge, then a signer key planted in a log, are each found and
    /// named; the clean stack passes.
    #[test]
    fn e3b_30_the_secret_search_finds_a_planted_lease_secret_and_a_signer_key() {
        let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
        let secret = hex::encode([0x5a_u8; 32]);
        stack.assert_no_secret_anywhere(&[&secret]);

        write_file(&stack.dirs.leases.join("planted"), secret.as_bytes());
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            stack.assert_no_secret_anywhere(&[&secret]);
        }));
        assert!(found.is_err(), "a planted lease secret is found");
        std::fs::remove_file(stack.dirs.leases.join("planted")).expect("unplant");

        let (name, raw) = signer_keys(&stack.node.dirs.keys)
            .into_iter()
            .next()
            .expect("the signer holds the node key");
        let encoded = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(&raw)
        };
        write_file(
            &stack.dirs.logs.join("runner-planted.err"),
            format!("leaked {encoded}").as_bytes(),
        );
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            stack.assert_no_secret_anywhere(&[]);
        }));
        assert!(
            found.is_err(),
            "signer key {name} planted in a log is found"
        );
        std::fs::remove_file(stack.dirs.logs.join("runner-planted.err")).expect("unplant");

        let clients = client_keys(&stack.node.dirs.work);
        let (_, _, admin) = clients
            .iter()
            .find(|(name, _, _)| name == "admin.nsec")
            .expect("the administrator's key is read");
        let bytes: [u8; 32] = admin.as_slice().try_into().expect("32 bytes");
        assert_eq!(
            stratum_node_core::NostrSecretKey::from_bytes(&bytes)
                .expect("a key")
                .public()
                .to_string(),
            stack.node.admin_did(),
            "the nsec is decoded to the administrator's own key"
        );
        write_file(
            &stack.node.dirs.state.join("planted"),
            hex::encode(admin).as_bytes(),
        );
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            stack.assert_no_secret_anywhere(&[]);
        }));
        assert!(found.is_err(), "a client key planted in the state is found");
    }

    /// The whole stack with the real proxy, runner and report: every part
    /// starts, two applications are approved through the real client, and
    /// each part is restarted at a named point.
    #[test]
    fn work_stack_starts_every_part_and_restarts_each_at_a_named_point() {
        let mut stack = WorkStack::fresh(&[]);
        let info = stack.runner_client().info().expect("runner info");
        assert_eq!(
            info.node.to_string(),
            stack.node.node_did,
            "the runner serves this node"
        );
        stack.wait_for(
            Point::FakeRequest {
                method: "GET",
                route_suffix: "/info",
            },
            START,
        );
        let report = image_id("report");
        let application = stack.approve(&report_manifest(&report));
        assert_eq!(application.len(), 32, "an application ID");
        let probe = stack.approve(&probe_manifest("probe", &image_id("probe")));
        assert_ne!(probe, application, "two applications");
        for part in [Part::Runner, Part::Proxy, Part::Fake, Part::Pod, Part::Gate] {
            stack.restart(part);
        }
        stack.kill_at(
            Part::Runner,
            Point::Log {
                part: Part::Fake,
                text: "listening",
            },
            START,
        );
        stack.start(Part::Runner);
        assert!(
            !stack.reached(Point::LeaseSocket(None)),
            "no lease without a job"
        );
        assert!(!stack.reached(Point::Held("create_before")), "nothing held");
        stack.fake.clear_requests();
        assert!(stack.fake.creates().is_empty(), "no create");
        let logs = stack.all_logs();
        assert!(logs.contains("runner"), "the runner's log is read: {logs}");
        stack.stop(Part::Controller);
        stack.start(Part::Controller);
        assert!(
            !stack.reached(Point::LeaseSocket(Some(&"0".repeat(32)))),
            "no such lease"
        );
    }
}
