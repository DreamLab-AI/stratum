//! In-process test doubles: [`FakeBackend`], a container daemon held in
//! memory, and [`FakeCgroup`], the cgroup files it would have written.
//!
//! Compiled only for this crate's tests and with the `fake` feature; never
//! in a shipped binary. Clones of one [`FakeBackend`] share one daemon, so
//! two runners for two node DIDs can be tested against it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use stratum_node_core::{DidNostr, ImageId, MilliCpus, UnixTime};
use stratum_work_wire::runner::{
    ContainerState, DaemonInfo, ImageFacts, LABEL_NODE, LABEL_ROLE, ROLE_WORKSPACE,
};

use crate::backend::{
    BackendError, ContainerFacts, ContainerHandle, ContainerId, ContainerSpec, ListedWorker,
    RuntimeBackend,
};
use crate::cgroup::{CgroupError, CgroupLimits, CgroupReader};
use crate::profile::{expected, NormalisedProfile};

/// What the fake daemon writes into a started container's cgroup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LimitsMode {
    /// The limits asked for, as a correct daemon writes them.
    #[default]
    Apply,
    /// No files at all: limits ignored (E3b.15).
    Withhold,
    /// Every file but `memory.swap.max`, which reads `max`.
    SwapUnlimited,
}

/// One call the fake received.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum FakeCall {
    /// `info`.
    Info,
    /// `images`.
    Images,
    /// `image`.
    Image(ImageId),
    /// `create`, with the spec it was given.
    Create(Box<ContainerSpec>),
    /// `start`.
    Start(ContainerId),
    /// `inspect`.
    Inspect(String),
    /// `list`.
    List(DidNostr),
    /// `list_workspaces`.
    ListWorkspaces(DidNostr),
    /// `stop`.
    Stop(ContainerId),
    /// `kill`.
    Kill(ContainerId),
    /// `remove`.
    Remove(ContainerId),
    /// `force_remove`.
    ForceRemove(ContainerId),
    /// `data_root`.
    DataRoot,
    /// `exec_pty`.
    Exec(ContainerId),
}

/// One container held by the fake.
#[derive(Debug, Clone)]
struct FakeContainer {
    id: ContainerId,
    name: String,
    labels: BTreeMap<String, String>,
    state: ContainerState,
    exit_code: Option<i64>,
    started_at: Option<UnixTime>,
    profile: NormalisedProfile,
    spec: ContainerSpec,
    cgroup: Option<CgroupLimits>,
}

impl FakeContainer {
    fn facts(&self) -> ContainerFacts {
        ContainerFacts {
            id: self.id.clone(),
            name: self.name.clone(),
            labels: self.labels.clone(),
            state: self.state,
            exit_code: self.exit_code,
            started_at: self.started_at,
            profile: self.profile.clone(),
        }
    }
}

/// What a started container does, given the spec it was created from:
/// `Some(code)` to have run and exited with `code` by the time the start
/// returns, `None` to keep running.
type Program = Arc<dyn Fn(&ContainerSpec) -> Option<i64> + Send + Sync>;

struct FakeState {
    program: Option<Program>,
    info: Option<DaemonInfo>,
    images: BTreeMap<String, Vec<String>>,
    /// The `Entrypoint` and `Cmd` each image declares; absent means neither.
    commands: BTreeMap<String, (Vec<String>, Vec<String>)>,
    containers: Vec<FakeContainer>,
    next_id: u64,
    calls: Vec<FakeCall>,
    limits: LimitsMode,
    create_delay: Duration,
    ignore_label_filter: bool,
    unreachable: bool,
    data_root: Option<String>,
    refusing: Refusing,
    spoilt: Vec<ContainerId>,
    missing_sources: Vec<String>,
}

/// The calls the fake daemon refuses, as a daemon in trouble would.
#[derive(Debug, Clone, Copy, Default)]
struct Refusing {
    removals: bool,
    kills: bool,
}

impl std::fmt::Debug for FakeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeState")
            .field("containers", &self.containers)
            .field("limits", &self.limits)
            .field("unreachable", &self.unreachable)
            .finish_non_exhaustive()
    }
}

/// A container daemon in memory.
#[derive(Debug, Clone)]
pub struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBackend {
    /// A daemon that passes the runner's start checks (cgroup v2, systemd,
    /// live-restore off, seccomp), with no image and no container.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                program: None,
                info: Some(Self::good_daemon()),
                images: BTreeMap::new(),
                commands: BTreeMap::new(),
                containers: Vec::new(),
                next_id: 1,
                calls: Vec::new(),
                limits: LimitsMode::Apply,
                create_delay: Duration::ZERO,
                ignore_label_filter: false,
                unreachable: false,
                data_root: Some(Self::DATA_ROOT.to_owned()),
                refusing: Refusing::default(),
                spoilt: Vec::new(),
                missing_sources: Vec::new(),
            })),
        }
    }

    /// Rewrites the cgroup files of the started container `id` as `mode`
    /// would have written them: `Withhold` makes them unreadable, and
    /// `SwapUnlimited` makes one read wrong.
    pub fn set_cgroup_mode(&self, id: &ContainerId, mode: LimitsMode) {
        let mut guard = self.lock();
        if let Some(container) = guard.containers.iter_mut().find(|c| c.id == *id) {
            container.cgroup = Self::cgroup_for(&container.spec, mode);
        }
    }

    /// The data root a new fake reports: a rootless tenant daemon's.
    pub const DATA_ROOT: &'static str = "/home/tenant/.local/share/docker";

    /// Replaces the data root the daemon reports.
    pub fn set_data_root(&self, root: Option<String>) {
        self.lock().data_root = root;
    }

    /// Makes every later `remove` and `force_remove` fail, as a daemon
    /// refusing them would (a container stuck in `removing`, say).
    pub fn refuse_removals(&self) {
        self.lock().refusing.removals = true;
    }

    /// Undoes [`FakeBackend::refuse_removals`].
    pub fn allow_removals(&self) {
        self.lock().refusing.removals = false;
    }

    /// Makes every later create whose spec binds `source` fail as a daemon
    /// does for a host path that does not exist.
    pub fn lack_host_path(&self, source: &str) {
        self.lock().missing_sources.push(source.to_owned());
    }

    /// Makes every later `kill` fail and leave the container running, as
    /// a kill that errors or times out would.
    pub fn refuse_kills(&self) {
        self.lock().refusing.kills = true;
    }

    /// Makes the container `id` answer no readable inspect from now on:
    /// `inspect` fails as malformed, and `list_workspaces` names it as
    /// [`ListedWorker::Unreadable`].
    pub fn spoil_inspect(&self, id: &ContainerId) {
        self.lock().spoilt.push(id.clone());
    }

    /// The daemon facts of the target host (host spike).
    pub fn good_daemon() -> DaemonInfo {
        DaemonInfo {
            version: "29.9.2".to_owned(),
            cgroup_version: 2,
            cgroup_driver: "systemd".to_owned(),
            live_restore: false,
            security_options: vec![
                "name=seccomp,profile=builtin".to_owned(),
                "name=rootless".to_owned(),
                "name=cgroupns".to_owned(),
            ],
        }
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the daemon's facts.
    pub fn set_daemon(&self, info: DaemonInfo) {
        self.lock().info = Some(info);
    }

    /// Makes every call fail as unreachable, until [`FakeBackend::come_up`].
    pub fn go_down(&self) {
        self.lock().unreachable = true;
    }

    /// Makes the daemon reachable again.
    pub fn come_up(&self) {
        self.lock().unreachable = false;
    }

    /// Adds an image, with the volumes its configuration declares.
    pub fn add_image(&self, image: &ImageId, volumes: &[&str]) {
        self.lock().images.insert(
            image.as_str().to_owned(),
            volumes.iter().map(|v| (*v).to_owned()).collect(),
        );
    }

    /// Gives an image the `Entrypoint` and `Cmd` its configuration declares.
    /// An image without them declares neither, as `scratch` images often do.
    pub fn set_image_command(&self, image: &ImageId, entrypoint: &[&str], cmd: &[&str]) {
        self.lock().commands.insert(
            image.as_str().to_owned(),
            (
                entrypoint.iter().map(|word| (*word).to_owned()).collect(),
                cmd.iter().map(|word| (*word).to_owned()).collect(),
            ),
        );
    }

    /// Chooses what a start writes into the cgroup.
    pub fn set_limits(&self, mode: LimitsMode) {
        self.lock().limits = mode;
    }

    /// Gives started containers something to do. `program` is called at
    /// every start with the spec the container was created from, outside
    /// the fake's lock: it may write files (a wipe or check container's
    /// report) and call this fake. `Some(code)` means the container ran
    /// and exited with `code` before the start returned; `None` leaves it
    /// running. Without a program every started container keeps running.
    pub fn set_program(
        &self,
        program: impl Fn(&ContainerSpec) -> Option<i64> + Send + Sync + 'static,
    ) {
        self.lock().program = Some(Arc::new(program));
    }

    /// Delays every create by `delay` before it acts.
    pub fn set_create_delay(&self, delay: Duration) {
        self.lock().create_delay = delay;
    }

    /// Makes `list` ignore its label filter from now on, as a faulty
    /// daemon might.
    pub fn ignore_label_filter(&self) {
        self.lock().ignore_label_filter = true;
    }

    /// Puts a container in place as if another process had made it from
    /// `spec`, in `state`; its profile is what `spec` gives.
    pub fn adopt(&self, spec: ContainerSpec, state: ContainerState) -> ContainerId {
        let mut guard = self.lock();
        let id = Self::new_id(&mut guard);
        let running = state == ContainerState::Running;
        let cgroup = running
            .then(|| Self::cgroup_for(&spec, LimitsMode::Apply))
            .flatten();
        guard.containers.push(FakeContainer {
            id: id.clone(),
            name: spec.name.clone(),
            labels: spec.labels.clone(),
            state,
            exit_code: (state == ContainerState::Exited).then_some(0),
            started_at: (state != ContainerState::Created).then(now),
            profile: expected(&spec),
            spec,
            cgroup,
        });
        id
    }

    /// Ends the container named `name` with `code`, as its process exiting
    /// would.
    pub fn exit(&self, name: &str, code: i64) -> bool {
        let mut guard = self.lock();
        let Some(container) = guard.containers.iter_mut().find(|c| c.name == name) else {
            return false;
        };
        container.state = ContainerState::Exited;
        container.exit_code = Some(code);
        container.cgroup = None;
        true
    }

    /// The calls received so far.
    pub fn calls(&self) -> Vec<FakeCall> {
        self.lock().calls.clone()
    }

    /// The specs every create received, in order.
    pub fn created_specs(&self) -> Vec<ContainerSpec> {
        self.lock()
            .calls
            .iter()
            .filter_map(|call| match call {
                FakeCall::Create(spec) => Some((**spec).clone()),
                _ => None,
            })
            .collect()
    }

    /// The state of the container named `name`, if any.
    pub fn state_of(&self, name: &str) -> Option<ContainerState> {
        self.lock()
            .containers
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.state)
    }

    /// How many containers the daemon holds.
    pub fn container_count(&self) -> usize {
        self.lock().containers.len()
    }

    fn new_id(state: &mut FakeState) -> ContainerId {
        let id = format!("{:064x}", state.next_id);
        state.next_id += 1;
        ContainerId::parse(&id).expect("64 lower-case hex digits")
    }

    fn cgroup_for(spec: &ContainerSpec, mode: LimitsMode) -> Option<CgroupLimits> {
        let millicpus = u32::try_from(spec.nano_cpus / 1_000_000).unwrap_or(u32::MAX);
        let swap = if spec.memory_swap == spec.memory {
            "0".to_owned()
        } else {
            "max".to_owned()
        };
        let mut files = CgroupLimits {
            cpu_max: MilliCpus::new(millicpus).cpu_max(),
            memory_max: spec.memory.to_string(),
            memory_swap_max: swap,
            pids_max: spec.pids_limit.to_string(),
        };
        match mode {
            LimitsMode::Apply => Some(files),
            LimitsMode::Withhold => None,
            LimitsMode::SwapUnlimited => {
                "max".clone_into(&mut files.memory_swap_max);
                Some(files)
            }
        }
    }

    /// Yields once, as a daemon round trip would, then records the call
    /// and fails it if the daemon is unreachable.
    async fn enter(&self, call: FakeCall) -> Result<MutexGuard<'_, FakeState>, BackendError> {
        tokio::task::yield_now().await;
        let mut guard = self.lock();
        guard.calls.push(call);
        if guard.unreachable {
            return Err(BackendError::Unreachable);
        }
        Ok(guard)
    }
}

fn now() -> UnixTime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    UnixTime::from_secs(secs)
}

/// The container with this name or full ID, or, as a daemon does, the
/// only one whose ID starts with `key` (twelve digits or more).
fn find<'a>(state: &'a mut FakeState, key: &str) -> Option<&'a mut FakeContainer> {
    let exact = state
        .containers
        .iter()
        .position(|c| c.name == key || c.id.as_str() == key);
    let at = exact.or_else(|| {
        let mut prefixed = state
            .containers
            .iter()
            .enumerate()
            .filter(|(_, c)| key.len() >= 12 && c.id.as_str().starts_with(key));
        let first = prefixed.next()?;
        prefixed.next().is_none().then_some(first.0)
    })?;
    state.containers.get_mut(at)
}

impl RuntimeBackend for FakeBackend {
    async fn info(&self) -> Result<DaemonInfo, BackendError> {
        let guard = self.enter(FakeCall::Info).await?;
        guard.info.clone().ok_or(BackendError::Unreachable)
    }

    async fn data_root(&self) -> Result<Option<String>, BackendError> {
        let guard = self.enter(FakeCall::DataRoot).await?;
        Ok(guard.data_root.clone())
    }

    async fn image(&self, id: &ImageId) -> Result<Option<ImageFacts>, BackendError> {
        let guard = self.enter(FakeCall::Image(id.clone())).await?;
        Ok(guard.images.get(id.as_str()).map(|volumes| ImageFacts {
            image_id: id.clone(),
            volumes: volumes.clone(),
            entrypoint: guard
                .commands
                .get(id.as_str())
                .map(|(entrypoint, _)| entrypoint.clone())
                .unwrap_or_default(),
            cmd: guard
                .commands
                .get(id.as_str())
                .map(|(_, cmd)| cmd.clone())
                .unwrap_or_default(),
        }))
    }

    async fn images(&self) -> Result<Vec<ImageId>, BackendError> {
        let guard = self.enter(FakeCall::Images).await?;
        Ok(guard
            .images
            .keys()
            .filter_map(|id| id.parse().ok())
            .collect())
    }

    async fn create(&self, spec: &ContainerSpec) -> Result<ContainerHandle, BackendError> {
        let delay = {
            let guard = self.enter(FakeCall::Create(Box::new(spec.clone()))).await?;
            guard.create_delay
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let mut guard = self.lock();
        if let Some(source) = spec
            .mounts
            .iter()
            .find(|m| guard.missing_sources.contains(&m.source))
        {
            return Err(BackendError::MountSourceMissing {
                host_path: source.source.clone(),
            });
        }
        if !guard.images.contains_key(spec.image.as_str()) {
            return Err(BackendError::Refused { status: 404 });
        }
        if guard.containers.iter().any(|c| c.name == spec.name) {
            return Err(BackendError::Refused { status: 409 });
        }
        let id = Self::new_id(&mut guard);
        guard.containers.push(FakeContainer {
            id: id.clone(),
            name: spec.name.clone(),
            labels: spec.labels.clone(),
            state: ContainerState::Created,
            exit_code: None,
            started_at: None,
            profile: expected(spec),
            spec: spec.clone(),
            cgroup: None,
        });
        Ok(ContainerHandle { id })
    }

    async fn start(&self, id: &ContainerId) -> Result<(), BackendError> {
        let run = {
            let mut guard = self.enter(FakeCall::Start(id.clone())).await?;
            let mode = guard.limits;
            let program = guard.program.clone();
            let container =
                find(&mut guard, id.as_str()).ok_or(BackendError::Refused { status: 404 })?;
            if container.state == ContainerState::Created {
                container.state = ContainerState::Running;
                container.started_at = Some(now());
                container.cgroup = FakeBackend::cgroup_for(&container.spec, mode);
                // A held job's process is the gate, which runs nothing until
                // the marker is in the release directory.
                let held = container
                    .spec
                    .mounts
                    .iter()
                    .find(|mount| mount.target == stratum_work_wire::runner::RELEASE_DIR_TARGET)
                    .is_some_and(|mount| {
                        !std::path::Path::new(&mount.source)
                            .join(stratum_work_wire::runner::RELEASE_MARKER)
                            .exists()
                    });
                if held {
                    None
                } else {
                    program.map(|program| (program, container.spec.clone()))
                }
            } else {
                None
            }
        };
        // The program runs outside the lock, as a container's process runs
        // outside the daemon.
        if let Some((program, spec)) = run {
            if let Some(code) = program(&spec) {
                let mut guard = self.lock();
                if let Some(container) = find(&mut guard, id.as_str()) {
                    if container.state == ContainerState::Running {
                        container.state = ContainerState::Exited;
                        container.exit_code = Some(code);
                        container.cgroup = None;
                    }
                }
            }
        }
        Ok(())
    }

    async fn inspect(&self, name: &str) -> Result<Option<ContainerFacts>, BackendError> {
        let mut guard = self.enter(FakeCall::Inspect(name.to_owned())).await?;
        let spoilt = guard.spoilt.clone();
        match find(&mut guard, name) {
            Some(found) if spoilt.contains(&found.id) => Err(BackendError::Malformed),
            found => Ok(found.map(|c| c.facts())),
        }
    }

    async fn list(&self, node: &DidNostr) -> Result<Vec<ContainerFacts>, BackendError> {
        let guard = self.enter(FakeCall::List(*node)).await?;
        let label = node.to_string();
        let listed: Vec<&FakeContainer> = guard
            .containers
            .iter()
            .filter(|c| guard.ignore_label_filter || c.labels.get(LABEL_NODE) == Some(&label))
            .collect();
        // As the Docker backend: one listed container that will not
        // inspect fails the whole list.
        if listed.iter().any(|c| guard.spoilt.contains(&c.id)) {
            return Err(BackendError::Malformed);
        }
        Ok(listed.into_iter().map(FakeContainer::facts).collect())
    }

    async fn list_workspaces(&self, node: &DidNostr) -> Result<Vec<ListedWorker>, BackendError> {
        let guard = self.enter(FakeCall::ListWorkspaces(*node)).await?;
        let label = node.to_string();
        Ok(guard
            .containers
            .iter()
            .filter(|c| {
                guard.ignore_label_filter
                    || (c.labels.get(LABEL_NODE) == Some(&label)
                        && c.labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE))
            })
            .map(|c| {
                if guard.spoilt.contains(&c.id) {
                    ListedWorker::Unreadable {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        labels: c.labels.clone(),
                    }
                } else {
                    ListedWorker::Read(Box::new(c.facts()))
                }
            })
            .collect())
    }

    async fn stop(&self, id: &ContainerId, _grace: Duration) -> Result<(), BackendError> {
        let mut guard = self.enter(FakeCall::Stop(id.clone())).await?;
        if let Some(container) = find(&mut guard, id.as_str()) {
            if container.state == ContainerState::Running {
                container.state = ContainerState::Exited;
                container.exit_code = Some(143);
                container.cgroup = None;
            }
        }
        Ok(())
    }

    async fn kill(&self, id: &ContainerId) -> Result<(), BackendError> {
        let mut guard = self.enter(FakeCall::Kill(id.clone())).await?;
        if guard.refusing.kills {
            return Err(BackendError::Refused { status: 500 });
        }
        if let Some(container) = find(&mut guard, id.as_str()) {
            if container.state == ContainerState::Running {
                container.state = ContainerState::Exited;
                container.exit_code = Some(137);
                container.cgroup = None;
            }
        }
        Ok(())
    }

    async fn remove(&self, id: &ContainerId) -> Result<(), BackendError> {
        let mut guard = self.enter(FakeCall::Remove(id.clone())).await?;
        if guard.refusing.removals {
            return Err(BackendError::Refused { status: 500 });
        }
        if let Some(at) = guard
            .containers
            .iter()
            .position(|c| c.id.as_str() == id.as_str())
        {
            if guard.containers[at].state == ContainerState::Running {
                return Err(BackendError::Refused { status: 409 });
            }
            guard.containers.remove(at);
        }
        Ok(())
    }

    async fn force_remove(&self, id: &ContainerId) -> Result<(), BackendError> {
        let mut guard = self.enter(FakeCall::ForceRemove(id.clone())).await?;
        if guard.refusing.removals {
            return Err(BackendError::Refused { status: 500 });
        }
        guard.containers.retain(|c| c.id.as_str() != id.as_str());
        Ok(())
    }

    fn exec_pty(
        &self,
        id: &ContainerId,
        spec: &crate::backend::ExecSpec,
    ) -> impl std::future::Future<Output = Result<crate::backend::PtySession, BackendError>> + Send
    {
        let mut guard = self.lock();
        guard.calls.push(FakeCall::Exec(id.clone()));
        let Some(found) = guard.containers.iter().find(|c| c.id == *id) else {
            return std::future::ready(Err(BackendError::Refused { status: 404 }));
        };
        if found.state != ContainerState::Running {
            return std::future::ready(Err(BackendError::Refused { status: 409 }));
        }
        let banner = format!("fake-pty:{}:{}\n", found.name, spec.cmd.join(" ")).into_bytes();
        drop(guard);

        let (client_io, mut server_io) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(client_io);
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let _ = server_io.write_all(&banner).await;
            let mut buf = [0u8; 1024];
            while let Ok(n) = server_io.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if server_io.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        });
        let output = futures_util::stream::unfold(reader, |mut r| async move {
            use tokio::io::AsyncReadExt as _;
            let mut buf = vec![0u8; 4096];
            match r.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok(buf), r))
                }
                Err(_) => Some((Err(BackendError::Unreachable), r)),
            }
        });
        std::future::ready(Ok(crate::backend::PtySession {
            exec_id: format!("fake-exec-{}", id.as_str()),
            output: Box::pin(output),
            input: Box::pin(writer),
        }))
    }

    fn resize_exec(
        &self,
        _exec_id: &str,
        _cols: u16,
        _rows: u16,
    ) -> impl std::future::Future<Output = Result<(), BackendError>> + Send {
        std::future::ready(Ok(()))
    }
}

/// The cgroup files of a [`FakeBackend`]'s started containers.
#[derive(Debug, Clone)]
pub struct FakeCgroup {
    backend: FakeBackend,
}

impl FakeCgroup {
    /// The cgroup view of `backend`.
    pub fn new(backend: &FakeBackend) -> Self {
        Self {
            backend: backend.clone(),
        }
    }
}

impl CgroupReader for FakeCgroup {
    fn read(&self, full_id: &ContainerId) -> Result<CgroupLimits, CgroupError> {
        let guard = self.backend.lock();
        guard
            .containers
            .iter()
            .find(|c| c.id == *full_id)
            .and_then(|c| c.cgroup.clone())
            .ok_or(CgroupError::Missing { file: "cpu.max" })
    }
}
