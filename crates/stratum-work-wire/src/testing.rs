//! Test doubles for the controller's tests (feature `testing`).
//!
//! - [`ScriptedRunner`] serves `runner.sock` on a Unix socket from an
//!   in-memory model of containers, with switches for refusals, delays,
//!   unverified limits, a hanging create and an unreachable runner. It
//!   records every call; a create is recorded with the SHA-256 of its lease
//!   secret, never the secret.
//! - [`ScriptedProxy`] polls the controller's `proxy.sock` as the proxy
//!   does and relays results; [`ProxyLoop`] keeps polling in the background
//!   so the controller sees a proxy that holds its leases.
//!
//! Both run on standard threads, so they work under any async runtime the
//! test uses and this crate stays free of tokio.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use stratum_node_core::{DidNostr, ErrorCode, ImageId, InstallationId, UnixTime};

use crate::http::server::{read_request, write_response, Request};
use crate::ids::BootId;
use crate::lease::{LeaseId, MonoNanos};
use crate::proxy::{
    AppliedRevision, LeaseView, LeaseViewQuery, ResultAck, ResultReport, LEASES_PATH, RESULTS_PATH,
};
use crate::runner::{
    call, codes, ClientError, ContainerEntry, ContainerList, ContainerState, CreateRequest,
    Created, DaemonInfo, ImageFacts, Info, OwnerStopped, RemainingContainer, Removed, RunLimits,
    RunnerClient, Stopped, WireError,
};

/// How a [`ScriptedRunner`] answers a create that passes its checks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CreateBehaviour {
    /// The container runs with its limits verified.
    Run,
    /// The runner could not verify the limits and killed the container: it
    /// is `exited` with 137 and the answer has `limits_verified: false`.
    LimitsNotVerified,
    /// Refuse with this status and code; nothing is created.
    Refuse {
        /// The HTTP status.
        status: u16,
        /// The `error.code`.
        code: String,
    },
    /// Create the container, then hold the answer for this long, so the
    /// caller's timeout makes the outcome unknown.
    Hang(Duration),
}

/// One call a [`ScriptedRunner`] received.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunnerCall {
    /// `GET /v1/info`.
    Info,
    /// `GET /v1/images/{image_id}`.
    Image(String),
    /// `POST /v1/containers`, parsed.
    Create(RecordedCreate),
    /// `POST /v1/containers` whose body did not parse.
    BadCreate,
    /// `POST /v1/containers/{lease}/stop`.
    Stop(LeaseId),
    /// `POST /v1/owners/{pk}/stop`.
    StopOwner(DidNostr),
    /// `GET /v1/containers`, with the owner if one was asked.
    List(Option<DidNostr>),
    /// `DELETE /v1/containers/{lease}`.
    Remove(LeaseId),
    /// Anything else, answered 404.
    Other {
        /// The method.
        method: String,
        /// The target.
        target: String,
    },
}

/// A create as recorded: everything but the secret, which is kept only as
/// its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCreate {
    /// The lease.
    pub lease: LeaseId,
    /// The owner.
    pub owner: DidNostr,
    /// The generation.
    pub generation: u64,
    /// The installation.
    pub installation: InstallationId,
    /// The image.
    pub image_id: ImageId,
    /// The limits.
    pub limits: RunLimits,
    /// The SHA-256 of the lease secret's bytes.
    pub secret_sha256: [u8; 32],
    /// The environment names, in order (values not kept).
    pub env_names: Vec<String>,
    /// `STRATUM_LEASE_DEADLINE`.
    pub lease_deadline: UnixTime,
    /// `STRATUM_PERIOD`.
    pub period: u64,
    /// Whether a workspace was asked for.
    pub workspace: bool,
    /// The `not_after` bound.
    pub not_after: MonoNanos,
}

/// A container in the double's model.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Model {
    entry: ContainerEntry,
    id: String,
    image_id: ImageId,
}

#[derive(Debug)]
struct RunnerState {
    info: Info,
    images: BTreeMap<String, ImageFacts>,
    containers: BTreeMap<LeaseId, Model>,
    create: CreateBehaviour,
    delay: Duration,
    unreachable: bool,
    refuse_next: Option<(u16, String)>,
    calls: Vec<RunnerCall>,
    next_id: u64,
}

/// A `runner.sock` server double.
///
/// # Examples
///
/// ```
/// use stratum_node_core::DidNostr;
/// use stratum_work_wire::testing::ScriptedRunner;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let dir = tempfile::tempdir()?;
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node)?;
/// let info = runner.client().info()?;
/// assert_eq!(info.node, node);
/// assert!(info.slots.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ScriptedRunner {
    socket: PathBuf,
    state: Arc<Mutex<RunnerState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn now_unix() -> UnixTime {
    UnixTime::from_secs(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
}

fn lock(state: &Mutex<RunnerState>) -> MutexGuard<'_, RunnerState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ScriptedRunner {
    /// Binds `socket` and serves it on a background thread, for the node
    /// `node`. The daemon facts pass the runner's start checks, and no
    /// image is present.
    ///
    /// # Errors
    ///
    /// The bind's error.
    pub fn start(socket: impl AsRef<Path>, node: DidNostr) -> io::Result<Self> {
        let socket = socket.as_ref().to_path_buf();
        let listener = UnixListener::bind(&socket)?;
        let info = Info {
            boot: BootId::generate().map_err(|e| io::Error::other(e.to_string()))?,
            node,
            daemon: DaemonInfo {
                version: "scripted".to_owned(),
                cgroup_version: 2,
                cgroup_driver: "systemd".to_owned(),
                live_restore: false,
                security_options: vec!["name=seccomp,profile=builtin".to_owned()],
            },
            images: Vec::new(),
            slots: Vec::new(),
        };
        let state = Arc::new(Mutex::new(RunnerState {
            info,
            images: BTreeMap::new(),
            containers: BTreeMap::new(),
            create: CreateBehaviour::Run,
            delay: Duration::ZERO,
            unreachable: false,
            refuse_next: None,
            calls: Vec::new(),
            next_id: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || accept_loop(&listener, &state, &stop))
        };
        Ok(Self {
            socket,
            state,
            stop,
            thread: Some(thread),
        })
    }

    /// Returns the socket path.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Returns a client of this double.
    pub fn client(&self) -> RunnerClient {
        RunnerClient::new(&self.socket)
    }

    /// Makes an image present, with its declared volumes.
    pub fn add_image(&self, image: ImageId, volumes: Vec<String>) {
        let mut state = lock(&self.state);
        if !state.info.images.contains(&image) {
            state.info.images.push(image.clone());
        }
        state.images.insert(
            image.as_str().to_owned(),
            ImageFacts {
                image_id: image,
                volumes,
            },
        );
    }

    /// Replaces the daemon facts `/v1/info` reports.
    pub fn set_daemon(&self, daemon: DaemonInfo) {
        lock(&self.state).info.daemon = daemon;
    }

    /// Replaces the node DID `/v1/info` reports, as a runner started for
    /// another node would.
    pub fn set_node(&self, node: DidNostr) {
        lock(&self.state).info.node = node;
    }

    /// Draws a new boot identifier, as a restarted runner would. Its
    /// containers are untouched.
    pub fn restart(&self) {
        if let Ok(boot) = BootId::generate() {
            lock(&self.state).info.boot = boot;
        }
    }

    /// Restarts as a tenant daemon restart does: a new boot identifier, and
    /// every running container `exited` with 137.
    pub fn restart_daemon(&self) {
        self.restart();
        let mut state = lock(&self.state);
        for model in state.containers.values_mut() {
            if model.entry.state.may_run() {
                model.entry.state = ContainerState::Exited;
                model.entry.exit_code = Some(137);
            }
        }
    }

    /// Sets how the next creates are answered.
    pub fn set_create(&self, behaviour: CreateBehaviour) {
        lock(&self.state).create = behaviour;
    }

    /// Delays every answer by `delay`.
    pub fn set_delay(&self, delay: Duration) {
        lock(&self.state).delay = delay;
    }

    /// Makes the runner unreachable: every connection is closed without an
    /// answer, so each call fails with [`ClientError::Io`].
    pub fn go_down(&self) {
        lock(&self.state).unreachable = true;
    }

    /// Makes the runner reachable again after [`ScriptedRunner::go_down`].
    pub fn come_up(&self) {
        lock(&self.state).unreachable = false;
    }

    /// Refuses the next call, whatever its route, with `status` and `code`.
    pub fn refuse_next(&self, status: u16, code: &str) {
        lock(&self.state).refuse_next = Some((status, code.to_owned()));
    }

    /// Makes the container of `lease` exit with `code`, as its process
    /// would. Returns `false` when there is none.
    pub fn exit(&self, lease: &LeaseId, code: i64) -> bool {
        let mut state = lock(&self.state);
        match state.containers.get_mut(lease) {
            Some(model) => {
                model.entry.state = ContainerState::Exited;
                model.entry.exit_code = Some(code);
                true
            }
            None => false,
        }
    }

    /// Puts a container in the model directly, as one left from before a
    /// controller restart.
    pub fn insert_container(&self, entry: ContainerEntry, image: ImageId) {
        let mut state = lock(&self.state);
        state.next_id += 1;
        let id = format!("{:064x}", state.next_id);
        state.containers.insert(
            entry.lease,
            Model {
                entry,
                id,
                image_id: image,
            },
        );
    }

    /// Removes a container from the model, as if it never existed.
    pub fn forget(&self, lease: &LeaseId) {
        lock(&self.state).containers.remove(lease);
    }

    /// Returns the model's containers.
    pub fn containers(&self) -> Vec<ContainerEntry> {
        lock(&self.state)
            .containers
            .values()
            .map(|m| m.entry.clone())
            .collect()
    }

    /// Returns every call received so far.
    pub fn calls(&self) -> Vec<RunnerCall> {
        lock(&self.state).calls.clone()
    }

    /// Returns the calls received so far and forgets them.
    pub fn take_calls(&self) -> Vec<RunnerCall> {
        std::mem::take(&mut lock(&self.state).calls)
    }
}

impl Drop for ScriptedRunner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop.
        drop(UnixStream::connect(&self.socket));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn accept_loop(listener: &UnixListener, state: &Arc<Mutex<RunnerState>>, stop: &AtomicBool) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let _ = stream.set_nonblocking(false);
                let state = Arc::clone(state);
                std::thread::spawn(move || serve_one(stream, &state));
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// An answer: status and JSON body.
type Answer = (u16, Vec<u8>);

fn ok<T: Serialize>(value: &T) -> Answer {
    (200, serde_json::to_vec(value).unwrap_or_default())
}

fn refuse(status: u16, code: &str, message: &str, field: Option<&str>) -> Answer {
    (
        status,
        serde_json::to_vec(&WireError::new(code, message, field)).unwrap_or_default(),
    )
}

fn serve_one(mut stream: UnixStream, state: &Mutex<RunnerState>) {
    let Some(request) = read_request(&mut stream, Duration::from_secs(5)) else {
        let (status, body) = refuse(400, codes::BAD_REQUEST, "malformed request", None);
        let _ = write_response(&mut stream, status, &body);
        return;
    };
    let (delay, unreachable) = {
        let s = lock(state);
        (s.delay, s.unreachable)
    };
    if unreachable {
        return;
    }
    std::thread::sleep(delay);
    let refused = lock(state).refuse_next.take();
    let (status, body, hang) = match refused {
        Some((status, code)) => {
            let (status, body) = refuse(status, &code, "scripted refusal", None);
            (status, body, Duration::ZERO)
        }
        None => route(&request, state),
    };
    std::thread::sleep(hang);
    let _ = write_response(&mut stream, status, &body);
}

fn record(state: &Mutex<RunnerState>, call: RunnerCall) {
    lock(state).calls.push(call);
}

fn route(request: &Request, state: &Mutex<RunnerState>) -> (u16, Vec<u8>, Duration) {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((request.target.as_str(), ""));
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let plain = |answer: Answer| (answer.0, answer.1, Duration::ZERO);
    match (request.method.as_str(), segments.as_slice()) {
        ("GET", ["v1", "info"]) => {
            record(state, RunnerCall::Info);
            plain(ok(&lock(state).info))
        }
        ("GET", ["v1", "images", image]) => {
            record(state, RunnerCall::Image((*image).to_owned()));
            plain(match lock(state).images.get(*image) {
                Some(facts) => ok(facts),
                None => refuse(404, ErrorCode::IMAGE_ABSENT.as_str(), "image absent", None),
            })
        }
        ("POST", ["v1", "containers"]) => create(&request.body, state),
        ("POST", ["v1", "containers", lease, "stop"]) => plain(stop(lease, state)),
        ("POST", ["v1", "owners", pk, "stop"]) => plain(stop_owner(pk, state)),
        ("GET", ["v1", "containers"]) => plain(list(query, state)),
        ("DELETE", ["v1", "containers", lease]) => plain(remove(lease, state)),
        _ => {
            record(
                state,
                RunnerCall::Other {
                    method: request.method.clone(),
                    target: request.target.clone(),
                },
            );
            plain(refuse(404, codes::NOT_FOUND, "no such route", None))
        }
    }
}

fn image_absent() -> Answer {
    refuse(
        ErrorCode::IMAGE_ABSENT.status(),
        ErrorCode::IMAGE_ABSENT.as_str(),
        "image absent",
        None,
    )
}

fn create(body: &[u8], state: &Mutex<RunnerState>) -> (u16, Vec<u8>, Duration) {
    let plain = |answer: Answer| (answer.0, answer.1, Duration::ZERO);
    let Ok(request) = serde_json::from_slice::<CreateRequest>(body) else {
        record(state, RunnerCall::BadCreate);
        return plain(refuse(
            400,
            codes::BAD_REQUEST,
            "malformed create",
            Some("body"),
        ));
    };
    record_create(&request, state);
    if request.workspace.is_some() {
        return plain(refuse(
            400,
            codes::BAD_REQUEST,
            "no slot",
            Some("workspace"),
        ));
    }
    if request.not_after.has_passed(MonoNanos::now()) {
        let code = ErrorCode::CREATE_EXPIRED;
        return plain(refuse(code.status(), code.as_str(), "create expired", None));
    }
    let mut s = lock(state);
    let Some(facts) = s.images.get(request.image_id.as_str()).cloned() else {
        drop(s);
        return plain(image_absent());
    };
    if !facts.volumes.is_empty() {
        let code = ErrorCode::IMAGE_HAS_VOLUMES;
        return plain(refuse(
            code.status(),
            code.as_str(),
            "image has volumes",
            None,
        ));
    }
    let name = crate::runner::container_name(&s.info.node, &request.lease);
    if let Some(existing) = s.containers.get(&request.lease) {
        let same = existing.entry.owner == request.owner
            && existing.entry.generation == request.generation
            && existing.entry.installation == request.installation
            && existing.image_id == request.image_id;
        if !same {
            let code = ErrorCode::CONTAINER_IDENTITY_CONFLICT;
            return plain(refuse(
                code.status(),
                code.as_str(),
                "identity conflict",
                None,
            ));
        }
        return plain(ok(&Created {
            name,
            id: existing.id.clone(),
            state: existing.entry.state,
            limits_verified: true,
        }));
    }
    let (verified, hang) = match s.create.clone() {
        CreateBehaviour::Run => (true, Duration::ZERO),
        CreateBehaviour::LimitsNotVerified => (false, Duration::ZERO),
        CreateBehaviour::Hang(hang) => (true, hang),
        CreateBehaviour::Refuse { status, code } => {
            return plain(refuse(status, &code, "scripted refusal", None));
        }
    };
    s.next_id += 1;
    let id = format!("{:064x}", s.next_id);
    let entry = ContainerEntry {
        lease: request.lease,
        owner: request.owner,
        generation: request.generation,
        installation: request.installation,
        state: if verified {
            ContainerState::Running
        } else {
            ContainerState::Exited
        },
        started_at: Some(now_unix()),
        exit_code: (!verified).then_some(137),
        slot: None,
    };
    let answer = Created {
        name,
        id: id.clone(),
        state: entry.state,
        limits_verified: verified,
    };
    s.containers.insert(
        request.lease,
        Model {
            entry,
            id,
            image_id: request.image_id,
        },
    );
    let (status, body) = ok(&answer);
    (status, body, hang)
}

fn record_create(request: &CreateRequest, state: &Mutex<RunnerState>) {
    let env_names = request
        .env
        .to_env()
        .iter()
        .filter_map(|var| var.split_once('=').map(|(name, _)| name.to_owned()))
        .collect();
    record(
        state,
        RunnerCall::Create(RecordedCreate {
            lease: request.lease,
            owner: request.owner,
            generation: request.generation,
            installation: request.installation,
            image_id: request.image_id.clone(),
            limits: request.limits,
            secret_sha256: request.env.lease_secret.sha256(),
            env_names,
            lease_deadline: request.env.lease_deadline,
            period: request.env.period,
            workspace: request.workspace.is_some(),
            not_after: request.not_after,
        }),
    );
}

fn stop(lease: &str, state: &Mutex<RunnerState>) -> Answer {
    let Ok(lease) = lease.parse::<LeaseId>() else {
        return refuse(400, codes::BAD_REQUEST, "malformed lease", Some("lease"));
    };
    record(state, RunnerCall::Stop(lease));
    let mut s = lock(state);
    match s.containers.get_mut(&lease) {
        Some(model) => {
            if model.entry.state.may_run() {
                model.entry.state = ContainerState::Exited;
                model.entry.exit_code = Some(143);
            }
            ok(&Stopped {
                state: model.entry.state,
                exit_code: model.entry.exit_code,
            })
        }
        None => refuse(404, codes::NOT_FOUND, "no container for that lease", None),
    }
}

fn stop_owner(pk: &str, state: &Mutex<RunnerState>) -> Answer {
    let Ok(owner) = DidNostr::from_hex(pk) else {
        return refuse(400, codes::BAD_REQUEST, "malformed owner", Some("pk"));
    };
    record(state, RunnerCall::StopOwner(owner));
    let mut s = lock(state);
    let mut remaining = Vec::new();
    for model in s.containers.values_mut() {
        if model.entry.owner == owner {
            if model.entry.state.may_run() {
                model.entry.state = ContainerState::Exited;
                model.entry.exit_code = Some(143);
            }
            remaining.push(RemainingContainer {
                lease: model.entry.lease,
                state: model.entry.state,
            });
        }
    }
    ok(&OwnerStopped { remaining })
}

fn list(query: &str, state: &Mutex<RunnerState>) -> Answer {
    let owner = match query.strip_prefix("owner=") {
        Some(pk) => match DidNostr::from_hex(pk) {
            Ok(owner) => Some(owner),
            Err(_) => return refuse(400, codes::BAD_REQUEST, "malformed owner", Some("owner")),
        },
        None if query.is_empty() => None,
        None => return refuse(400, codes::BAD_REQUEST, "unknown query", Some("query")),
    };
    record(state, RunnerCall::List(owner));
    let containers = lock(state)
        .containers
        .values()
        .filter(|m| owner.is_none_or(|o| m.entry.owner == o))
        .map(|m| m.entry.clone())
        .collect();
    ok(&ContainerList { containers })
}

fn remove(lease: &str, state: &Mutex<RunnerState>) -> Answer {
    let Ok(lease) = lease.parse::<LeaseId>() else {
        return refuse(400, codes::BAD_REQUEST, "malformed lease", Some("lease"));
    };
    record(state, RunnerCall::Remove(lease));
    let mut s = lock(state);
    if s.containers
        .get(&lease)
        .is_some_and(|m| m.entry.state.may_run())
    {
        return refuse(409, codes::CONFLICT, "the container is running", None);
    }
    s.containers.remove(&lease);
    ok(&Removed {})
}

/// A `proxy.sock` poller double: polls the controller's lease view as the
/// proxy does and relays results.
///
/// After each answer it remembers the epoch and revision, and sends them as
/// `epoch` and `after` on the next poll, which tells the controller that it
/// holds every lease the answer listed.
///
/// # Examples
///
/// ```no_run
/// use stratum_work_wire::BootId;
/// use stratum_work_wire::testing::ScriptedProxy;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut proxy = ScriptedProxy::new("/tmp/run/proxy.sock", BootId::generate()?);
/// let first = proxy.poll(0)?;
/// let second = proxy.poll(0)?; // carries epoch and after = first.rev
/// assert_eq!(first.epoch, second.epoch);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ScriptedProxy {
    socket: PathBuf,
    boot: BootId,
    applied: Option<AppliedRevision>,
    pod_auth_refused: u64,
    last: Option<LeaseView>,
}

impl ScriptedProxy {
    /// A poller of the socket at `socket`, with boot identifier `boot`.
    pub fn new(socket: impl AsRef<Path>, boot: BootId) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            boot,
            applied: None,
            pod_auth_refused: 0,
            last: None,
        }
    }

    /// Returns the boot identifier it polls with.
    pub fn boot(&self) -> BootId {
        self.boot
    }

    /// Replaces the boot identifier, as a restarted proxy would, and
    /// forgets the applied revision.
    pub fn restart(&mut self, boot: BootId) {
        self.boot = boot;
        self.applied = None;
        self.last = None;
    }

    /// Replaces the applied revision the next poll sends.
    pub fn set_applied(&mut self, applied: Option<AppliedRevision>) {
        self.applied = applied;
    }

    /// Sets the cumulative `pod_auth_refused` count the next polls report.
    pub fn set_pod_auth_refused(&mut self, count: u64) {
        self.pod_auth_refused = count;
    }

    /// Returns the query the next poll sends with `wait`.
    pub fn query(&self, wait: u64) -> LeaseViewQuery {
        LeaseViewQuery {
            proxy: self.boot,
            applied: self.applied,
            wait,
            pod_auth_refused: self.pod_auth_refused,
        }
    }

    /// Polls once, parking at most `wait` seconds, and on an answer
    /// remembers its epoch and revision.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] when the controller refuses (a replaced
    /// boot identifier, a malformed query); [`ClientError::Io`] and
    /// [`ClientError::Protocol`].
    pub fn poll(&mut self, wait: u64) -> Result<LeaseView, ClientError> {
        let target = format!("{LEASES_PATH}?{}", self.query(wait).to_query());
        let view: LeaseView = call(
            &self.socket,
            Duration::from_secs(wait + 15),
            "GET",
            &target,
            None,
        )?;
        self.applied = Some(AppliedRevision {
            epoch: view.epoch,
            rev: view.rev,
        });
        self.last = Some(view.clone());
        Ok(view)
    }

    /// Returns the last answer.
    pub fn last_view(&self) -> Option<&LeaseView> {
        self.last.as_ref()
    }

    /// Relays a result, as the proxy does for `POST /_lease/v1/result`.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with the controller's 409;
    /// [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn report(&self, report: &ResultReport) -> Result<ResultAck, ClientError> {
        let body = serde_json::to_vec(report).map_err(|_| ClientError::Protocol)?;
        call(
            &self.socket,
            Duration::from_secs(10),
            "POST",
            RESULTS_PATH,
            Some(&body),
        )
    }

    /// Keeps polling in the background with `wait`, so the controller sees
    /// a live proxy that holds its leases. Stops when the handle drops.
    pub fn spawn(self, wait: u64) -> ProxyLoop {
        let shared = Arc::new(Mutex::new(LoopState {
            last: None,
            last_error: None,
        }));
        let polls = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let polls = Arc::clone(&polls);
            let stop = Arc::clone(&stop);
            let mut proxy = self;
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let result = proxy.poll(wait);
                    let mut state = shared
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match result {
                        Ok(view) => {
                            state.last = Some(view);
                            state.last_error = None;
                            polls.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(err) => {
                            state.last_error = Some(err.to_string());
                            drop(state);
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            })
        };
        ProxyLoop {
            shared,
            polls,
            stop,
            thread: Some(thread),
        }
    }
}

#[derive(Debug)]
struct LoopState {
    last: Option<LeaseView>,
    last_error: Option<String>,
}

/// A [`ScriptedProxy`] polling in the background.
#[derive(Debug)]
pub struct ProxyLoop {
    shared: Arc<Mutex<LoopState>>,
    polls: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ProxyLoop {
    /// Returns the latest answer.
    pub fn latest(&self) -> Option<LeaseView> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last
            .clone()
    }

    /// Returns the last poll's error, if the last poll failed.
    pub fn last_error(&self) -> Option<String> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_error
            .clone()
    }

    /// Returns how many polls have been answered.
    pub fn polls(&self) -> u64 {
        self.polls.load(Ordering::SeqCst)
    }

    /// Stops polling. A poll parked at the controller ends at its wait.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ProxyLoop {
    fn drop(&mut self) {
        self.halt();
    }
}
