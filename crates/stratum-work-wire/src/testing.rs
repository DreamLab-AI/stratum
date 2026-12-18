//! Test doubles for the controller's tests (feature `testing`).
//!
//! - [`ScriptedRunner`] serves `runner.sock` on a Unix socket from an
//!   in-memory model of containers and workspace slots, with switches for
//!   refusals, delays, unverified limits, a hanging create and an
//!   unreachable runner. It records every call; a create is recorded with
//!   the SHA-256 of its lease secret, never the secret.
//! - [`ScriptedProxy`] polls the controller's `proxy.sock` as the proxy
//!   does and relays results; [`ProxyLoop`] keeps polling in the background
//!   so the controller sees a proxy that holds its leases.
//!
//! Both run on standard threads, so they work under any async runtime the
//! test uses and this crate stays free of tokio.

use std::collections::BTreeMap;
use std::io::{self, Read as _, Write as _};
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
    call, codes, pty_frame, BlockedEntry, ClientError, ContainerEntry, ContainerList,
    ContainerState, CreateRequest, Created, DaemonInfo, EgressPrepared, ImageFacts, Info,
    OwnerStopped, Released, RemainingContainer, Removed, ReserveRequest, Reserved, RunLimits,
    RunnerClient, SlotInfo, SlotMarker, Stopped, WipeRequest, Wiped, WireError, WorkspaceEntry,
    WorkspaceMount,
};

/// How a [`ScriptedRunner`] answers `POST /v1/slots/{slot}/reserve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReserveBehaviour {
    /// Behave as the runner does on a healthy node. A slot not in the list
    /// is 404 `not_found`. A slot already marked for the request's owner
    /// and generation answers its sizes again. A slot with a problem, a
    /// wipe begun or another marker is 409 `workspace_mismatch` (the
    /// `field` is the problem's name, or `marker`). A slot whose usable
    /// size is below `min_usable_bytes` is 409 `slot_too_small`. Otherwise
    /// the marker is written into the slot list and the sizes answered.
    Ok,
    /// Refuse a listed slot 409 `workspace_mismatch` with this `field`
    /// (`not_empty`, `daemon_view_differs`, `marker` or a problem's name).
    /// Nothing changes.
    Mismatch(&'static str),
    /// Refuse a listed slot 409 `slot_too_small`. No marker is written.
    TooSmall,
    /// Refuse a listed slot 409 `mount_source_missing` with this `field`
    /// (`workspace_auth_root`, `workspace_cache_root` or
    /// `workspace_member_skills_root`), as a runner whose per-slot host
    /// directory was never made does. Nothing changes.
    MountMissing(&'static str),
    /// Close the connection without an answer, as an unreachable runner
    /// does, for reserves only. Nothing changes.
    Down,
}

/// How a [`ScriptedRunner`] answers `POST /v1/slots/{slot}/wipe`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WipeBehaviour {
    /// Behave as the runner does when the wipe empties the slot, removing
    /// this many entries. A slot not in the list is 404 `not_found`.
    /// Without `quarantined`, a marker that names anyone but `expect` is
    /// 409 `workspace_mismatch` with `field` `marker`, and nothing
    /// changes. Otherwise the slot's marker and wipe flag are cleared.
    Ok(u64),
    /// Refuse 409 `workspace_in_use`. Nothing changes.
    InUse,
    /// Refuse 409 `workspace_mismatch` with `field` `marker`. Nothing
    /// changes.
    Mismatch,
    /// Refuse 409 `workspace_wipe_incomplete` naming these entries. The
    /// slot keeps its marker and reports `wiping`.
    Incomplete(Vec<BlockedEntry>),
    /// Refuse 409 `wipe_running`: the wait ran out. The slot keeps its
    /// marker and reports `wiping`.
    Running,
}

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
    /// The start gate holds the job: the container is `running`, the limits
    /// are verified and the answer has `held: true`. The runner waits for
    /// `POST /v1/containers/{lease}/release`.
    Held,
    /// The container was released and has already exited: the answer has
    /// `released: true`, `limits_verified: true` and state `exited`.
    ReleasedExited,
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
    /// `POST /v1/containers/{lease}/release`.
    Release(LeaseId),
    /// `POST /v1/owners/{pk}/stop`.
    StopOwner(DidNostr),
    /// `GET /v1/containers`, with the owner if one was asked.
    List(Option<DidNostr>),
    /// `DELETE /v1/containers/{lease}`.
    Remove(LeaseId),
    /// `POST /v1/egress/{lease}`.
    PrepareEgress(LeaseId),
    /// `POST /v1/slots/{slot}/reserve`, parsed.
    Reserve {
        /// The slot in the path.
        slot: String,
        /// The body.
        request: ReserveRequest,
    },
    /// `POST /v1/slots/{slot}/wipe`, parsed.
    Wipe {
        /// The slot in the path.
        slot: String,
        /// The body.
        request: WipeRequest,
    },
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
    /// `STRATUM_PERIOD_START`, when the request carried one.
    pub period_start: Option<UnixTime>,
    /// `STRATUM_PERIOD_END`, when the request carried one.
    pub period_end: Option<UnixTime>,
    /// Whether a workspace was asked for.
    pub workspace: bool,
    /// The workspace mount asked for: the slot and the mode.
    pub mount: Option<WorkspaceMount>,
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

/// Whether an attach stream reads the controller's input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PtyInput {
    Read,
    Stalled,
}

/// Whether a release takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReleaseBehaviour {
    /// It answers the container's state.
    Allow,
    /// It fails with 503: the outcome is unknown to the caller.
    Fail,
    /// It fails with 503 this many times, then answers as `Allow`.
    FailFirst(u32),
    /// It is refused with 409 `conflict`: a definite refusal.
    Refuse,
}

/// A hook a test sets to look at the world when a release arrives.
#[derive(Clone)]
struct ReleaseHook(Arc<dyn Fn(LeaseId) + Send + Sync>);

impl std::fmt::Debug for ReleaseHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReleaseHook")
    }
}

#[derive(Debug)]
struct RunnerState {
    info: Info,
    images: BTreeMap<String, ImageFacts>,
    containers: BTreeMap<LeaseId, Model>,
    create: CreateBehaviour,
    reserve: ReserveBehaviour,
    /// Markers that appear on a slot when a reserve for it arrives.
    marks_on_reserve: BTreeMap<String, SlotMarker>,
    wipe: WipeBehaviour,
    delay: Duration,
    unreachable: bool,
    stops_fail: bool,
    release: ReleaseBehaviour,
    /// Called with the lease when a release arrives, before it is answered.
    on_release: Option<ReleaseHook>,
    owner_stops_fail: bool,
    owner_stops_keeping_workspaces: u32,
    workspaces: Vec<WorkspaceEntry>,
    /// The `(owner, generation, slot)` each ensure has answered for since
    /// the worker was last replaced: the next ensure for one of them
    /// answers `reused: true`.
    ensured: Vec<(DidNostr, u64, String)>,
    pty_flood: usize,
    pty_eofs: usize,
    pty_input: PtyInput,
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
            reserve: ReserveBehaviour::Ok,
            marks_on_reserve: BTreeMap::new(),
            wipe: WipeBehaviour::Ok(0),
            delay: Duration::ZERO,
            unreachable: false,
            stops_fail: false,
            release: ReleaseBehaviour::Allow,
            on_release: None,
            owner_stops_fail: false,
            owner_stops_keeping_workspaces: 0,
            workspaces: Vec::new(),
            ensured: Vec::new(),
            pty_flood: 0,
            pty_eofs: 0,
            pty_input: PtyInput::Read,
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
                entrypoint: Vec::new(),
                cmd: Vec::new(),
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
        // Every worker exited with the daemon: the next ensure starts one.
        state.ensured.clear();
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

    /// Replaces the workspace slots `/v1/info` reports and the slot routes
    /// act on. Without a call the runner has no slot, as a runner started
    /// without `--slots`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::DidNostr;
    /// use stratum_work_wire::runner::{ReserveRequest, SlotInfo, SlotMarker};
    /// use stratum_work_wire::testing::ScriptedRunner;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let dir = tempfile::tempdir()?;
    /// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
    /// let owner = DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")?;
    /// let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node)?;
    /// runner.set_slots(vec![SlotInfo {
    ///     slot: "slot0".to_owned(),
    ///     total_bytes: 1_182_793_728,
    ///     usable_bytes: Some(1_077_936_128),
    ///     marker: None,
    ///     wiping: false,
    ///     problem: None,
    /// }]);
    /// let request = ReserveRequest { owner, generation: 1, min_usable_bytes: 1 << 30 };
    /// let reserved = runner.client().reserve("slot0", &request)?;
    /// assert_eq!(reserved.usable_bytes, 1_077_936_128);
    /// assert_eq!(runner.slots()[0].marker, Some(SlotMarker { owner, generation: 1 }));
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_slots(&self, slots: Vec<SlotInfo>) {
        lock(&self.state).info.slots = slots;
    }

    /// Returns the slots as `/v1/info` reports them now.
    pub fn slots(&self) -> Vec<SlotInfo> {
        lock(&self.state).info.slots.clone()
    }

    /// Changes one slot in place, as the host or a restore would (a marker
    /// that appears, a slot unmounted). Returns `false` when the slot is
    /// not in the list.
    pub fn update_slot(&self, slot: &str, change: impl FnOnce(&mut SlotInfo)) -> bool {
        let mut state = lock(&self.state);
        match state.info.slots.iter_mut().find(|s| s.slot == slot) {
            Some(found) => {
                change(found);
                true
            }
            None => false,
        }
    }

    /// Has `marker` appear on the slot `slot` when the next reserve for it
    /// arrives, once, as a marker the host wrote after the controller last
    /// read the runner would.
    ///
    /// Until then `/v1/info` shows the slot unmarked, so a controller's
    /// own reads of the runner never see the marker early: a test that
    /// writes the marker with [`ScriptedRunner::update_slot`] instead
    /// races every background read. The reserve is then answered as the
    /// [`ReserveBehaviour`] in force answers it for a slot with that
    /// marker (`Ok` refuses it 409 `workspace_mismatch` with the field
    /// `marker` when it names another owner or generation). A reserve for
    /// a slot the runner does not list leaves the marker waiting.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::DidNostr;
    /// use stratum_work_wire::runner::{ReserveRequest, SlotInfo, SlotMarker};
    /// use stratum_work_wire::testing::ScriptedRunner;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let dir = tempfile::tempdir()?;
    /// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
    /// let owner = DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")?;
    /// let other = DidNostr::from_hex("f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9")?;
    /// let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node)?;
    /// runner.set_slots(vec![SlotInfo {
    ///     slot: "slot0".to_owned(),
    ///     total_bytes: 1_182_793_728,
    ///     usable_bytes: Some(1_077_936_128),
    ///     marker: None,
    ///     wiping: false,
    ///     problem: None,
    /// }]);
    /// let foreign = SlotMarker { owner: other, generation: 9 };
    /// runner.mark_on_reserve("slot0", foreign);
    /// assert_eq!(runner.slots()[0].marker, None, "not yet");
    /// let request = ReserveRequest { owner, generation: 1, min_usable_bytes: 1 << 30 };
    /// assert!(runner.client().reserve("slot0", &request).is_err(), "refused");
    /// assert_eq!(runner.slots()[0].marker, Some(foreign), "now it shows");
    /// # Ok(())
    /// # }
    /// ```
    pub fn mark_on_reserve(&self, slot: &str, marker: SlotMarker) {
        lock(&self.state)
            .marks_on_reserve
            .insert(slot.to_owned(), marker);
    }

    /// Sets how the next reserves are answered ([`ReserveBehaviour::Ok`]
    /// at start).
    pub fn set_reserve(&self, behaviour: ReserveBehaviour) {
        lock(&self.state).reserve = behaviour;
    }

    /// Sets how the next wipes are answered ([`WipeBehaviour::Ok`] with no
    /// entry removed at start).
    pub fn set_wipe(&self, behaviour: WipeBehaviour) {
        lock(&self.state).wipe = behaviour;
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

    /// Makes every stop of one lease's container fail with 503
    /// `daemon_unavailable`, leaving the container as it was: a container
    /// that goes on running after its lease has ended, as one does while
    /// the daemon cannot be reached or the stop has not yet taken effect.
    /// The call is still recorded.
    pub fn fail_stops(&self) {
        lock(&self.state).stops_fail = true;
    }

    /// Makes every release fail with 503 `daemon_unavailable`, leaving the
    /// container held. The call is still recorded.
    pub fn fail_releases(&self) {
        lock(&self.state).release = ReleaseBehaviour::Fail;
    }

    /// Makes releases take effect again after [`Self::fail_releases`] or
    /// [`Self::refuse_releases`].
    pub fn allow_releases(&self) {
        lock(&self.state).release = ReleaseBehaviour::Allow;
    }

    /// Makes every release fail with 503 for the first `count` calls, then
    /// answer normally. The calls are recorded.
    pub fn fail_first_releases(&self, count: u32) {
        lock(&self.state).release = ReleaseBehaviour::FailFirst(count);
    }

    /// Makes every release answer 409 `conflict`: a definite refusal, after
    /// which the container is still held. The call is recorded.
    pub fn refuse_releases(&self) {
        lock(&self.state).release = ReleaseBehaviour::Refuse;
    }

    /// Calls `hook` with the lease whenever a release arrives, before the
    /// release is answered, on the double's own thread. A test uses it to
    /// read what else had happened by then, such as whether a signing
    /// window was open.
    pub fn on_release(&self, hook: impl Fn(LeaseId) + Send + Sync + 'static) {
        lock(&self.state).on_release = Some(ReleaseHook(Arc::new(hook)));
    }

    /// Makes stops work again after [`ScriptedRunner::fail_stops`].
    pub fn allow_stops(&self) {
        lock(&self.state).stops_fail = false;
    }

    /// Makes every `POST /v1/owners/{pk}/stop` fail with 503
    /// `daemon_unavailable`, stopping nothing: the daemon cannot be reached
    /// for the owner stop. The call is still recorded.
    pub fn fail_owner_stops(&self) {
        lock(&self.state).owner_stops_fail = true;
    }

    /// Makes owner stops work again after [`ScriptedRunner::fail_owner_stops`].
    pub fn allow_owner_stops(&self) {
        lock(&self.state).owner_stops_fail = false;
    }

    /// Makes the next owner stop succeed but leave the owner's workspace
    /// workers running, as a stop that returned before the daemon had
    /// stopped them would. Later owner stops stop them as usual.
    pub fn keep_workspaces_through_next_owner_stop(&self) {
        lock(&self.state).owner_stops_keeping_workspaces = 1;
    }

    /// Makes each later `GET /v1/workspaces/attach` stream send about
    /// `bytes` of PTY output as soon as it is upgraded, as fast as the
    /// controller takes it.
    pub fn flood_pty(&self, bytes: usize) {
        lock(&self.state).pty_flood = bytes;
    }

    /// Makes each later `GET /v1/workspaces/attach` stream stop reading its
    /// input as soon as it is upgraded, as a runner whose PTY takes no input
    /// would: the controller's writes to it fill the socket and block, and no
    /// end-of-stream frame is ever read.
    pub fn stall_pty_input(&self) {
        lock(&self.state).pty_input = PtyInput::Stalled;
    }

    /// How many end-of-stream frames the controller has sent on attach
    /// streams.
    pub fn pty_eofs(&self) -> usize {
        lock(&self.state).pty_eofs
    }

    /// Adds a running workspace worker of `owner` in `generation`, listed
    /// in `workspaces` by `GET /v1/containers` and removed by a working
    /// owner stop, as the real runner does.
    pub fn insert_workspace(&self, owner: DidNostr, generation: u64, slot: &str) {
        lock(&self.state).workspaces.push(WorkspaceEntry {
            owner,
            generation,
            state: ContainerState::Running,
            slot: Some(slot.to_owned()),
        });
    }

    /// Makes the next `POST /v1/workspaces/ensure` of each member answer
    /// `reused: false`, as the real runner does when it finds the worker's
    /// identity, mounts, image or limits changed and replaces it. A second
    /// ensure after that answers `reused: true` again.
    pub fn replace_workspace_workers(&self) {
        lock(&self.state).ensured.clear();
    }

    /// The workspace workers the double holds.
    pub fn workspaces(&self) -> Vec<WorkspaceEntry> {
        lock(&self.state).workspaces.clone()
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
    if request.method == "GET" && request.target.starts_with("/v1/workspaces/attach") {
        record(
            state,
            RunnerCall::Other {
                method: request.method.clone(),
                target: request.target,
            },
        );
        hold_pty_stream(&mut stream, state);
        return;
    }
    let refused = lock(state).refuse_next.take();
    let (status, body, hang) = match refused {
        Some((status, code)) => {
            let (status, body) = refuse(status, &code, "scripted refusal", None);
            (status, body, Duration::ZERO)
        }
        None => match route(&request, state) {
            Some(answer) => answer,
            // Closed without an answer: the caller sees an I/O error.
            None => return,
        },
    };
    std::thread::sleep(hang);
    let _ = write_response(&mut stream, status, &body);
}

/// Answers a `GET /v1/workspaces/attach` with `101 Switching Protocols`
/// and then keeps the stream open until the controller closes it: a runner
/// whose PTY session never ends. It first sends the flood of PTY output the
/// test asked for ([`ScriptedRunner::flood_pty`]), from a thread of its own
/// so that a client that does not read cannot keep it from reading, and it
/// counts each end-of-stream frame the controller sends
/// ([`ScriptedRunner::pty_eofs`]).
fn hold_pty_stream(stream: &mut UnixStream, state: &Mutex<RunnerState>) {
    let head =
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: stratum-pty\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let flood = lock(state).pty_flood;
    if flood > 0 {
        if let Ok(mut writer) = stream.try_clone() {
            std::thread::spawn(move || {
                let mut frame = vec![0u8; 5 + 8 * 1024];
                frame[0] = pty_frame::DATA;
                frame[1..5].copy_from_slice(&(8u32 * 1024).to_be_bytes());
                let mut sent = 0;
                while sent < flood && writer.write_all(&frame).is_ok() {
                    sent += frame.len();
                }
            });
        }
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut sink = [0u8; 1024];
    if lock(state).pty_input == PtyInput::Stalled {
        // Never read: hold the socket open until the controller drops it.
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        return;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while std::time::Instant::now() < deadline {
        match stream.read(&mut sink) {
            Ok(0) => return,
            Ok(n) => {
                if sink[..n]
                    .windows(5)
                    .any(|w| w == [pty_frame::EOF, 0, 0, 0, 0])
                {
                    lock(state).pty_eofs += 1;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

fn record(state: &Mutex<RunnerState>, call: RunnerCall) {
    lock(state).calls.push(call);
}

/// Routes one request. `None` closes the connection without an answer.
fn route(request: &Request, state: &Mutex<RunnerState>) -> Option<(u16, Vec<u8>, Duration)> {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((request.target.as_str(), ""));
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let plain = |answer: Answer| (answer.0, answer.1, Duration::ZERO);
    Some(match (request.method.as_str(), segments.as_slice()) {
        ("POST", ["v1", "slots", slot, "reserve"]) => plain(reserve(slot, &request.body, state)?),
        ("POST", ["v1", "slots", slot, "wipe"]) => plain(wipe(slot, &request.body, state)),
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
        ("POST", ["v1", "containers", lease, "release"]) => plain(release(lease, state)),
        ("POST", ["v1", "owners", pk, "stop"]) => plain(stop_owner(pk, state)),
        ("POST", ["v1", "workspaces", "ensure"]) => plain(ensure_workspace(request, state)),
        ("GET", ["v1", "containers"]) => plain(list(query, state)),
        ("DELETE", ["v1", "containers", lease]) => plain(remove(lease, state)),
        ("POST", ["v1", "egress", lease]) => plain(prepare_egress(lease, state)),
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
    })
}

/// `POST /v1/workspaces/ensure`: starts a workspace worker for the owner
/// and slot named, which the double does not model beyond the answer.
fn ensure_workspace(request: &Request, state: &Mutex<RunnerState>) -> Answer {
    record(
        state,
        RunnerCall::Other {
            method: request.method.clone(),
            target: request.target.clone(),
        },
    );
    match serde_json::from_slice::<crate::runner::WorkspaceEnsureRequest>(&request.body) {
        Ok(ensure) => {
            // The double models only the answer: the first ensure for an
            // owner, generation and slot starts a worker, the next one
            // finds it running.
            let key = (ensure.owner, ensure.generation, ensure.slot.clone());
            let mut s = lock(state);
            let reused = s.ensured.contains(&key);
            if !reused {
                s.ensured.push(key);
            }
            drop(s);
            ok(&crate::runner::WorkspaceEnsured {
                container_id: "0".repeat(64),
                slot: ensure.slot,
                reused,
            })
        }
        Err(_) => refuse(400, codes::BAD_REQUEST, "malformed ensure request", None),
    }
}

fn mismatch(field: &str) -> Answer {
    let code = ErrorCode::WORKSPACE_MISMATCH;
    refuse(
        code.status(),
        code.as_str(),
        "the slot's marker or filesystem disagrees with the request",
        Some(field),
    )
}

fn no_slot() -> Answer {
    refuse(404, codes::NOT_FOUND, "no such slot", None)
}

/// Why a slot cannot be used for `marker` as it stands: the `field` of the
/// `workspace_mismatch` the runner would answer.
fn slot_refusal(slot: &SlotInfo) -> Option<&'static str> {
    if let Some(problem) = slot.problem {
        return Some(problem.as_str());
    }
    slot.wiping.then_some("marker")
}

/// `None` closes the connection without an answer.
fn reserve(slot: &str, body: &[u8], state: &Mutex<RunnerState>) -> Option<Answer> {
    let Ok(request) = serde_json::from_slice::<ReserveRequest>(body) else {
        return Some(refuse(
            400,
            codes::BAD_REQUEST,
            "malformed reserve",
            Some("body"),
        ));
    };
    record(
        state,
        RunnerCall::Reserve {
            slot: slot.to_owned(),
            request,
        },
    );
    let mut s = lock(state);
    let behaviour = s.reserve;
    if behaviour == ReserveBehaviour::Down {
        return None;
    }
    if s.info.slots.iter().all(|i| i.slot != slot) {
        return Some(no_slot());
    }
    let mark = s.marks_on_reserve.remove(slot);
    let Some(found) = s.info.slots.iter_mut().find(|i| i.slot == slot) else {
        return Some(no_slot());
    };
    if mark.is_some() {
        found.marker = mark;
    }
    Some(match behaviour {
        ReserveBehaviour::Mismatch(field) => mismatch(field),
        ReserveBehaviour::TooSmall => refuse(
            409,
            codes::SLOT_TOO_SMALL,
            "the slot's usable size is below the minimum",
            None,
        ),
        ReserveBehaviour::MountMissing(field) => refuse(
            409,
            codes::MOUNT_SOURCE_MISSING,
            "a per-slot host directory does not exist",
            Some(field),
        ),
        ReserveBehaviour::Ok | ReserveBehaviour::Down => {
            let wanted = SlotMarker {
                owner: request.owner,
                generation: request.generation,
            };
            if let Some(field) = slot_refusal(found) {
                return Some(mismatch(field));
            }
            if found.marker.is_some_and(|marker| marker != wanted) {
                return Some(mismatch("marker"));
            }
            let usable = found.usable_bytes.unwrap_or(found.total_bytes);
            if found.marker.is_none() {
                if usable < request.min_usable_bytes {
                    return Some(refuse(
                        409,
                        codes::SLOT_TOO_SMALL,
                        "the slot's usable size is below the minimum",
                        None,
                    ));
                }
                found.marker = Some(wanted);
                found.usable_bytes = Some(usable);
            }
            ok(&Reserved {
                slot: found.slot.clone(),
                total_bytes: found.total_bytes,
                usable_bytes: usable,
            })
        }
    })
}

fn wipe(slot: &str, body: &[u8], state: &Mutex<RunnerState>) -> Answer {
    let Ok(request) = serde_json::from_slice::<WipeRequest>(body) else {
        return refuse(400, codes::BAD_REQUEST, "malformed wipe", Some("body"));
    };
    record(
        state,
        RunnerCall::Wipe {
            slot: slot.to_owned(),
            request,
        },
    );
    let mut s = lock(state);
    let behaviour = s.wipe.clone();
    let Some(found) = s.info.slots.iter_mut().find(|i| i.slot == slot) else {
        return no_slot();
    };
    match behaviour {
        WipeBehaviour::InUse => {
            let code = ErrorCode::WORKSPACE_IN_USE;
            refuse(
                code.status(),
                code.as_str(),
                "a container of the owner exists or mounts the slot",
                None,
            )
        }
        WipeBehaviour::Mismatch => mismatch("marker"),
        WipeBehaviour::Incomplete(blocked) => {
            found.wiping = true;
            let code = ErrorCode::WORKSPACE_WIPE_INCOMPLETE;
            (
                code.status(),
                serde_json::to_vec(
                    &WireError::new(code.as_str(), "the wipe stopped at an entry", None)
                        .with_blocked(blocked),
                )
                .unwrap_or_default(),
            )
        }
        WipeBehaviour::Running => {
            found.wiping = true;
            refuse(
                409,
                codes::WIPE_RUNNING,
                "the wipe container still runs",
                None,
            )
        }
        WipeBehaviour::Ok(entries_removed) => {
            if !request.quarantined && found.marker.is_some_and(|m| request.expect != Some(m)) {
                return mismatch("marker");
            }
            found.marker = None;
            found.wiping = false;
            ok(&Wiped {
                slot: found.slot.clone(),
                entries_removed,
            })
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

/// Why a create's workspace mount is refused, as the `field` of a
/// `workspace_mismatch`: it is accepted only for a listed slot whose marker
/// names the create's owner and generation, and which shows no problem and
/// no wipe begun.
fn workspace_refusal(request: &CreateRequest, state: &Mutex<RunnerState>) -> Option<&'static str> {
    let mount = request.workspace.as_ref()?;
    let wanted = SlotMarker {
        owner: request.owner,
        generation: request.generation,
    };
    let s = lock(state);
    match s.info.slots.iter().find(|i| i.slot == mount.slot) {
        None => Some("marker"),
        Some(slot) => slot_refusal(slot).or((slot.marker != Some(wanted)).then_some("marker")),
    }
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
    if let Some(field) = workspace_refusal(&request, state) {
        return plain(mismatch(field));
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
            held: false,
            released: false,
        }));
    }
    let released_exit = s.create == CreateBehaviour::ReleasedExited;
    let (verified, hang) = match s.create.clone() {
        CreateBehaviour::Run | CreateBehaviour::Held | CreateBehaviour::ReleasedExited => {
            (true, Duration::ZERO)
        }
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
        state: scripted_end(&s.create).0,
        started_at: Some(now_unix()),
        exit_code: scripted_end(&s.create).1,
        slot: request.workspace.as_ref().map(|mount| mount.slot.clone()),
        held: s.create == CreateBehaviour::Held,
    };
    let answer = Created {
        name,
        id: id.clone(),
        state: entry.state,
        limits_verified: verified,
        held: s.create == CreateBehaviour::Held,
        released: released_exit,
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

/// The state and exit code a scripted create leaves its container in: running
/// when verified, exited 137 when the limits failed, exited 0 when the gate
/// had already released it and the payload ended.
fn scripted_end(behaviour: &CreateBehaviour) -> (ContainerState, Option<i64>) {
    match behaviour {
        CreateBehaviour::ReleasedExited => (ContainerState::Exited, Some(0)),
        CreateBehaviour::LimitsNotVerified => (ContainerState::Exited, Some(137)),
        _ => (ContainerState::Running, None),
    }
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
            period_start: request.env.period_start,
            period_end: request.env.period_end,
            workspace: request.workspace.is_some(),
            mount: request.workspace.clone(),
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
    if s.stops_fail {
        return refuse(
            503,
            codes::DAEMON_UNAVAILABLE,
            "scripted: the stop did not take effect",
            None,
        );
    }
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

fn release(lease: &str, state: &Mutex<RunnerState>) -> Answer {
    let Ok(lease) = lease.parse::<LeaseId>() else {
        return refuse(400, codes::BAD_REQUEST, "malformed lease", Some("lease"));
    };
    record(state, RunnerCall::Release(lease));
    let hook = lock(state).on_release.clone();
    if let Some(ReleaseHook(hook)) = hook {
        hook(lease);
    }
    let mut s = lock(state);
    match s.release {
        ReleaseBehaviour::Fail => {
            return refuse(
                503,
                codes::DAEMON_UNAVAILABLE,
                "scripted: the release did not take effect",
                None,
            );
        }
        ReleaseBehaviour::FailFirst(left) if left > 0 => {
            s.release = ReleaseBehaviour::FailFirst(left - 1);
            return refuse(
                503,
                codes::DAEMON_UNAVAILABLE,
                "scripted: the release did not take effect",
                None,
            );
        }
        ReleaseBehaviour::Refuse => {
            return refuse(
                409,
                codes::CONFLICT,
                "scripted: the release was refused",
                None,
            );
        }
        ReleaseBehaviour::Allow | ReleaseBehaviour::FailFirst(_) => {}
    }
    match s.containers.get_mut(&lease) {
        Some(model) => {
            model.entry.held = false;
            ok(&Released {
                state: model.entry.state,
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
    if s.owner_stops_fail {
        return refuse(
            503,
            codes::DAEMON_UNAVAILABLE,
            "scripted: the owner stop did not take effect",
            None,
        );
    }
    if s.owner_stops_keeping_workspaces > 0 {
        s.owner_stops_keeping_workspaces -= 1;
    } else {
        s.workspaces.retain(|w| w.owner != owner);
    }
    // A stopped owner's worker is gone: the next ensure starts one.
    s.ensured.retain(|(who, _, _)| *who != owner);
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
    let s = lock(state);
    let containers = s
        .containers
        .values()
        .filter(|m| owner.is_none_or(|o| m.entry.owner == o))
        .map(|m| m.entry.clone())
        .collect();
    let workspaces = s
        .workspaces
        .iter()
        .filter(|w| owner.is_none_or(|o| w.owner == o))
        .cloned()
        .collect();
    ok(&ContainerList {
        containers,
        workspaces,
    })
}

fn prepare_egress(lease: &str, state: &Mutex<RunnerState>) -> Answer {
    let Ok(lease) = lease.parse::<LeaseId>() else {
        return refuse(400, codes::BAD_REQUEST, "malformed lease", Some("lease"));
    };
    record(state, RunnerCall::PrepareEgress(lease));
    ok(&EgressPrepared {})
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
