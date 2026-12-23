//! The runner's behaviour behind each `runner.sock` route.
//!
//! # Ordering ("What stopped means", rule 2)
//!
//! Every call that names an owner, or a lease (whose owner the runner looks
//! up), takes that owner's lock, a fair (first in, first out) async mutex,
//! so calls for one owner run one at a time in arrival order. A list for an
//! owner therefore waits for any create for that owner that arrived before
//! it, and a stop or remove for a lease whose create is still queued or
//! running waits for that create, because the lease's owner is registered
//! the moment the create arrives. An unscoped list (no `owner`) snapshots
//! the owners whose calls are currently in progress and waits for each of
//! those turns to finish without blocking new calls for other owners, so one
//! member's slow container start never delays another member.
//!
//! # `not_after`
//!
//! A create is begun only once its owner's lock is held. At that moment the
//! runner reads `CLOCK_MONOTONIC` and refuses the create (409
//! `create_expired`) if `not_after` has passed, however long it waited in
//! the queue. A create still waiting for the lock when its caller
//! disconnects is dropped and never begun; once begun it runs to its end in
//! its own task, so a disconnect cannot leave a container half made.
//!
//! # Its own containers only
//!
//! The runner acts only on containers whose `org.stratum.node` label is its
//! own node DID. A container of another node is never reported, stopped or
//! removed, even if the daemon's list filter were ignored.
//!
//! # Workspace slots
//!
//! A runner started with [`Runner::start_with_slots`] also serves the two
//! slot routes, lists its slots in `/v1/info`, and mounts a slot into a
//! job. That behaviour is in [`crate::slots::ops`]. A create that asks for
//! a workspace is checked there once its owner's lock is held, against the
//! slot's marker and filesystem; the wipe and check containers the runner
//! starts on a slot carry `org.stratum.role` and are never listed.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use stratum_node_core::{DidNostr, ErrorCode, ImageId, InstallationId};
use stratum_work_wire::lease::{LeaseId, MonoNanos};
use stratum_work_wire::runner::{
    container_name, ContainerEntry, ContainerList, ContainerState, CreateRequest, Created,
    DaemonInfo, EgressPrepared, ImageFacts, Info, OwnerStopped, Released, RemainingContainer,
    Removed, RunLimits, Stopped, WorkspaceEntry, LABEL_GENERATION, LABEL_INSTALLATION, LABEL_LEASE,
    LABEL_NODE, LABEL_OWNER, LABEL_ROLE, LABEL_SLOT,
};
use stratum_work_wire::BootId;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::JoinSet;

use crate::backend::{ContainerFacts, ContainerId, RuntimeBackend};
use crate::cgroup::{CgroupLimits, CgroupReader};
use crate::egress_dir::EgressBridge;
use crate::profile::{
    build_spec, expected, hold_command, is_gated_version, mount_egress, mount_gate,
    mount_workspace, STOP_GRACE,
};
use crate::projects::ProjectMounts;
use crate::refusal::Refusal;
use crate::slots::{SlotStore, SlotsConfig, SlotsStartError};
use crate::start_gate::{limits_of, StartGate, VERIFY_INTERVAL};
use crate::validate::{validate, Ceilings};
use crate::wipe::MemberDir;

/// What the runner is started with.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// The node DID; every container carries it in `org.stratum.node`.
    pub node: DidNostr,
    /// The lease bridge directory, as the tenant daemon resolves it.
    pub lease_bridge: String,
    /// The runner's ceilings.
    pub ceilings: Ceilings,
}

/// Why the runner refuses to start (E3b.14).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The daemon could not be asked for its facts.
    #[error("the tenant daemon did not answer its info call")]
    DaemonUnavailable,
    /// The daemon has `live-restore` on: a daemon restart would not end job
    /// containers, and the recovery rules assume it does.
    #[error("the tenant daemon has live-restore on; it must be off")]
    LiveRestoreOn,
    /// The daemon does not report cgroup version 2.
    #[error("the tenant daemon reports cgroup version {0}; version 2 is required")]
    CgroupVersion(u32),
    /// The daemon's cgroup driver is not systemd.
    #[error("the tenant daemon's cgroup driver is {0:?}; systemd is required")]
    CgroupDriver(String),
    /// The daemon's security options do not list seccomp.
    #[error("the tenant daemon's security options do not list seccomp")]
    NoSeccomp,
    /// No boot identifier could be drawn.
    #[error("the operating system's random source is unavailable")]
    NoRandom,
    /// The workspace slots or the wipe image are not as the runner
    /// requires.
    #[error("the workspace slots are refused")]
    Slots(#[source] SlotsStartError),
    /// The daemon would not list this node's workspace workers, so the
    /// runner cannot tell whether one holds project mounts the current
    /// file no longer grants (D17, PM25). Deleting the file is itself a
    /// revocation, so this holds with or without a file.
    #[error(
        "the tenant daemon would not list this node's workspace workers, so their project \
         mounts cannot be checked against the file"
    )]
    WorkspaceListUnavailable,
}

/// Checks the daemon's facts against what the runner requires.
///
/// # Errors
///
/// The first [`StartError`] that applies, in the order live-restore,
/// cgroup version, cgroup driver, seccomp.
pub fn check_daemon(daemon: &DaemonInfo) -> Result<(), StartError> {
    if daemon.live_restore {
        return Err(StartError::LiveRestoreOn);
    }
    if daemon.cgroup_version != 2 {
        return Err(StartError::CgroupVersion(daemon.cgroup_version));
    }
    if daemon.cgroup_driver != "systemd" {
        return Err(StartError::CgroupDriver(daemon.cgroup_driver.clone()));
    }
    let seccomp = daemon
        .security_options
        .iter()
        .any(|option| option == "seccomp" || option.split(',').any(|part| part == "name=seccomp"));
    if !seccomp {
        return Err(StartError::NoSeccomp);
    }
    Ok(())
}

/// The per-owner locks.
#[derive(Debug, Default)]
struct OwnerLocks {
    map: Mutex<HashMap<DidNostr, Arc<AsyncMutex<()>>>>,
}

impl OwnerLocks {
    fn get(&self, owner: DidNostr) -> Arc<AsyncMutex<()>> {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(map.entry(owner).or_default())
    }

    /// Drops the owner's entry when no call holds or waits for it.
    fn release(&self, owner: DidNostr, lock: &Arc<AsyncMutex<()>>) {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        // Two references: the map's and `lock`. Nobody else waits.
        if Arc::strong_count(lock) == 2 {
            map.remove(&owner);
        }
    }

    /// Snapshots every owner lock currently in the map so an unscoped list
    /// can drain already-begun work without blocking new owners.
    fn snapshot(&self) -> Vec<(DidNostr, Arc<AsyncMutex<()>>)> {
        let map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        map.iter()
            .map(|(owner, lock)| (*owner, Arc::clone(lock)))
            .collect()
    }
}

/// The leases whose create has arrived and not finished, with their owner.
#[derive(Debug, Default)]
struct Pending {
    map: Mutex<HashMap<LeaseId, (DidNostr, usize)>>,
}

impl Pending {
    fn owner(&self, lease: &LeaseId) -> Option<DidNostr> {
        let map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(lease).map(|(owner, _)| *owner)
    }
}

/// A registration in [`Pending`], removed when dropped.
#[derive(Debug)]
struct PendingGuard {
    pending: Arc<Pending>,
    lease: LeaseId,
}

impl PendingGuard {
    fn register(pending: &Arc<Pending>, lease: LeaseId, owner: DidNostr) -> Self {
        let mut map = pending.map.lock().unwrap_or_else(PoisonError::into_inner);
        map.entry(lease).or_insert((owner, 0)).1 += 1;
        drop(map);
        Self {
            pending: Arc::clone(pending),
            lease,
        }
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let mut map = self
            .pending
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = map.get_mut(&self.lease) {
            entry.1 = entry.1.saturating_sub(1);
            if entry.1 == 0 {
                map.remove(&self.lease);
            }
        }
    }
}

/// The lock one owner's call holds. Dropping it releases the lock and prunes
/// the owner's entry when no other caller waits on it.
#[derive(Debug)]
pub(crate) struct OwnerTurn {
    guard: Option<OwnedMutexGuard<()>>,
    locks: Arc<OwnerLocks>,
    owner: DidNostr,
    lock: Option<Arc<AsyncMutex<()>>>,
}

impl Drop for OwnerTurn {
    fn drop(&mut self) {
        drop(self.guard.take());
        if let Some(lock) = self.lock.take() {
            self.locks.release(self.owner, &lock);
        }
    }
}

/// The runner: the tenant daemon behind the fixed profile.
#[derive(Debug)]
pub struct Runner<B, C> {
    pub(crate) node: DidNostr,
    node_label: String,
    lease_bridge: String,
    ceilings: Ceilings,
    boot: BootId,
    pub(crate) backend: B,
    pub(crate) cgroup: C,
    locks: Arc<OwnerLocks>,
    pending: Arc<Pending>,
    /// The slot flags; no slot for a runner started without slots.
    slots_config: SlotsConfig,
    /// The slots, for a runner started with any.
    pub(crate) slots: Option<SlotStore>,
    /// Optional image ID for persistent interactive workspace workers (Step 4b).
    pub(crate) workspace_image: Option<ImageId>,
    /// Optional host path to the allowlisting egress proxy Unix socket.
    pub(crate) workspace_egress_socket: Option<String>,
    /// The egress bridge directory, as the tenant daemon resolves it
    /// (Step 4f, slice 3): the source of a job's egress mount. `None`
    /// refuses every create that asks for egress.
    egress_bridge: Option<EgressBridge>,
    /// The start gate (issue 129). `None`, the default, leaves every create
    /// as it has always been.
    start_gate: Option<StartGate>,
    /// Optional host directory containing per-tenant memory MCP sockets
    /// (`<dir>/<owner_hex>/memory.sock`).
    pub(crate) workspace_memory_dir: Option<String>,
    /// Optional host directory containing per-member model gateway sockets
    /// (`<dir>/<owner_hex>/gateway.sock`).
    pub(crate) workspace_gateway_dir: Option<String>,
    /// Optional host directory containing read-only federated hardware
    /// telemetry snapshots (`<host>.json`).
    pub(crate) workspace_telemetry_dir: Option<String>,
    /// Sidecars, skill store, cache root and sizes for workspace workers.
    pub(crate) workspace_extras: WorkspaceExtras,
    /// The operator's project mounts (D17), applied to each member's own
    /// workspace worker only.
    pub(crate) project_mounts: ProjectMounts,
    /// Workspace workers holding project mounts the file no longer grants
    /// that the daemon would not remove, by owner (PM32). While an owner
    /// has one, its ensure and attach retry the removal and are refused
    /// if it stays.
    pub(crate) held: Mutex<BTreeMap<DidNostr, Vec<HeldWorker>>>,
}

/// A stale workspace worker the daemon would not remove (PM32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldWorker {
    /// Its full container ID, which a retry removes it by.
    pub(crate) id: ContainerId,
    /// Its name, for the log.
    pub(crate) name: String,
}

/// The optional workspace-worker additions a workstation node turns on and
/// a slimmer node leaves off: sidecar sockets, the skill store, a cache,
/// credential and member-skill directory per slot, `/etc/hosts` entries
/// for the sidecars, CDI devices (a GPU), and sizes
/// above the `workspace/1` defaults. The default adds nothing, so a worker
/// is created exactly as before.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceExtras {
    /// Host directory of sidecar relay sockets.
    pub sidecar_dir: Option<String>,
    /// Host path to the read-only skill store.
    pub skills_dir: Option<String>,
    /// Optional operator-managed root containing per-owner skills and application sockets.
    pub bindings_root: Option<String>,
    /// Host path to the floor instruction file, mounted read-only into
    /// workspaces only.
    pub floor_file: Option<String>,
    /// Host directory holding one cache directory per slot (`<root>/<slot>`).
    pub cache_root: Option<String>,
    /// Host directory holding one credential directory per slot
    /// (`<root>/<slot>`), mounted over the slot's `.stratum-auth`.
    pub auth_root: Option<String>,
    /// Host directory holding one member skill store per slot
    /// (`<root>/<slot>`), mounted read-write in that slot's worker only.
    pub member_skills_root: Option<String>,
    /// `name:ip` entries for the worker's `/etc/hosts`.
    pub extra_hosts: Vec<String>,
    /// CDI device names ([`crate::cdi`]) given to every workspace worker;
    /// empty, the default, gives none.
    pub cdi_devices: Vec<String>,
    /// Sizes before the runner's ceilings clamp them.
    pub sizing: crate::profile::WorkspaceSizing,
}

impl WorkspaceExtras {
    /// The member directories of `slot` that this runner is configured
    /// with, each with its host path `<root>/<slot>`, in
    /// [`MemberDir::ALL`]'s order.
    ///
    /// This is the one place that path is formed: the workspace worker
    /// mounts these, a wipe of the slot empties these, and a reserve
    /// checks these, so the three can never name different directories.
    ///
    /// ```
    /// use stratum_runner::service::WorkspaceExtras;
    /// use stratum_runner::wipe::MemberDir;
    ///
    /// let extras = WorkspaceExtras {
    ///     cache_root: Some("/var/lib/stratum-cache/".to_owned()),
    ///     ..WorkspaceExtras::default()
    /// };
    /// assert_eq!(
    ///     extras.member_dirs("slot3"),
    ///     [(MemberDir::Cache, "/var/lib/stratum-cache/slot3".to_owned())]
    /// );
    /// assert!(WorkspaceExtras::default().member_dirs("slot3").is_empty());
    /// ```
    pub fn member_dirs(&self, slot: &str) -> Vec<(MemberDir, String)> {
        MemberDir::ALL
            .into_iter()
            .filter_map(|dir| {
                let root = match dir {
                    MemberDir::Auth => &self.auth_root,
                    MemberDir::Cache => &self.cache_root,
                    MemberDir::MemberSkills => &self.member_skills_root,
                };
                let root = root.as_deref()?;
                Some((dir, format!("{}/{slot}", root.trim_end_matches('/'))))
            })
            .collect()
    }

    /// Which member directory a missing host path `source` is: the one whose
    /// configured root is its parent (`<root>/<slot>`), if any. Used to name
    /// the setting the operator has to fix when the daemon refuses a create
    /// because a bind source does not exist.
    pub(crate) fn member_dir_of_source(&self, source: &str) -> Option<MemberDir> {
        let (parent, _) = source.trim_end_matches('/').rsplit_once('/')?;
        MemberDir::ALL.into_iter().find(|dir| {
            let root = match dir {
                MemberDir::Auth => &self.auth_root,
                MemberDir::Cache => &self.cache_root,
                MemberDir::MemberSkills => &self.member_skills_root,
            };
            root.as_deref()
                .is_some_and(|root| root.trim_end_matches('/') == parent)
        })
    }
}

impl<B: RuntimeBackend, C: CgroupReader> Runner<B, C> {
    /// Asks the daemon for its facts and refuses to start unless
    /// `live-restore` is off, the cgroup version is 2, the driver is
    /// systemd and the security options list seccomp.
    ///
    /// # Errors
    ///
    /// A [`StartError`].
    pub async fn start(config: RunnerConfig, backend: B, cgroup: C) -> Result<Self, StartError> {
        let daemon = backend
            .info()
            .await
            .map_err(|_| StartError::DaemonUnavailable)?;
        check_daemon(&daemon)?;
        let boot = BootId::generate().map_err(|_| StartError::NoRandom)?;
        Ok(Self {
            node_label: config.node.to_string(),
            node: config.node,
            lease_bridge: config.lease_bridge,
            ceilings: config.ceilings,
            boot,
            backend,
            cgroup,
            locks: Arc::default(),
            pending: Arc::default(),
            slots_config: SlotsConfig::none(),
            slots: None,
            workspace_image: None,
            workspace_egress_socket: None,
            egress_bridge: None,
            start_gate: None,
            workspace_memory_dir: None,
            workspace_gateway_dir: None,
            workspace_telemetry_dir: None,
            workspace_extras: WorkspaceExtras::default(),
            project_mounts: ProjectMounts::default(),
            held: Mutex::default(),
        })
    }

    /// [`Runner::start`] for a runner with workspace slots. `slots` was
    /// opened by [`SlotStore::open`], which checked the workspace root;
    /// this also refuses to start unless the image of one-off containers
    /// is on the daemon and declares no volume.
    ///
    /// # Errors
    ///
    /// A [`StartError`]; [`StartError::Slots`] for the wipe image.
    pub async fn start_with_slots(
        config: RunnerConfig,
        backend: B,
        cgroup: C,
        slots: SlotStore,
    ) -> Result<Self, StartError> {
        let mut runner = Self::start(config, backend, cgroup).await?;
        let image = runner
            .backend
            .image(slots.wipe_image())
            .await
            .map_err(|_| StartError::DaemonUnavailable)?;
        match image {
            None => return Err(StartError::Slots(SlotsStartError::WipeImageAbsent)),
            Some(facts) if !facts.volumes.is_empty() => {
                return Err(StartError::Slots(SlotsStartError::WipeImageHasVolumes))
            }
            Some(_) => {}
        }
        runner.slots_config = slots.config().clone();
        runner.slots = Some(slots);
        Ok(runner)
    }

    /// Configures the image ID used for persistent interactive workspace
    /// workers (`workspace/1`, Step 4b).
    #[must_use]
    pub fn with_workspace_image(mut self, image: Option<ImageId>) -> Self {
        self.workspace_image = image;
        self
    }

    /// Configures the egress bridge (Step 4f, slice 3): a create that
    /// carries `egress` mounts `<bridge>/<lease>` read-only at
    /// `/run/stratum-egress`, a directory this runner made itself. Without
    /// it such a create is refused.
    #[must_use]
    pub fn with_egress_bridge(mut self, dir: Option<EgressBridge>) -> Self {
        self.egress_bridge = dir;
        self
    }

    /// Configures the start gate (issue 129): a job is created behind the
    /// shim, held until [`Runner::release`], and its limits are read while it
    /// is held. Without it every create is the profile it always was.
    #[must_use]
    pub fn with_start_gate(mut self, gate: Option<StartGate>) -> Self {
        self.start_gate = gate;
        self
    }

    /// Configures the host path of the allowlisting egress proxy Unix socket
    /// bind-mounted into `workspace/1` containers at `/run/egress/egress.sock`.
    #[must_use]
    pub fn with_workspace_egress_socket(mut self, socket: Option<String>) -> Self {
        self.workspace_egress_socket = socket;
        self
    }

    /// Configures the host directory of per-tenant memory MCP Unix sockets
    /// (`<dir>/<owner_hex>/memory.sock`), bind-mounted at `/run/memory/memory.sock`.
    #[must_use]
    pub fn with_workspace_memory_dir(mut self, dir: Option<String>) -> Self {
        self.workspace_memory_dir = dir;
        self
    }

    /// Configures the host directory of per-member model gateway Unix
    /// sockets (`<dir>/<owner_hex>/gateway.sock`), bind-mounted at
    /// `/run/gateway/gateway.sock` in that owner's workspace worker only.
    #[must_use]
    pub fn with_workspace_gateway_dir(mut self, dir: Option<String>) -> Self {
        self.workspace_gateway_dir = dir;
        self
    }

    /// Configures the optional workspace-worker additions (sidecars, skill
    /// store, cache root, `/etc/hosts` entries, sizes). The default adds
    /// nothing.
    #[must_use]
    pub fn with_workspace_extras(mut self, extras: WorkspaceExtras) -> Self {
        self.workspace_extras = extras;
        self
    }

    /// Configures the operator's project mounts (D17): each member's
    /// entries are bound into that member's workspace worker when it is
    /// created, and a running worker whose mounts no longer match is
    /// recreated by the next ensure. The default has none.
    #[must_use]
    pub fn with_project_mounts(mut self, mounts: ProjectMounts) -> Self {
        self.project_mounts = mounts;
        self
    }

    /// Configures the host directory of read-only federated hardware telemetry
    /// JSON snapshots, bind-mounted read-only at `/run/telemetry`.
    #[must_use]
    pub fn with_workspace_telemetry_dir(mut self, dir: Option<String>) -> Self {
        self.workspace_telemetry_dir = dir;
        self
    }

    /// The runner's resource ceilings.
    pub(crate) fn ceilings(&self) -> &Ceilings {
        &self.ceilings
    }

    /// The node DID.
    pub fn node(&self) -> &DidNostr {
        &self.node
    }

    /// This runner process's boot identifier.
    pub fn boot(&self) -> BootId {
        self.boot
    }

    /// The backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub(crate) async fn owner_turn(&self, owner: DidNostr) -> OwnerTurn {
        let lock = self.locks.get(owner);
        let guard = Arc::clone(&lock).lock_owned().await;
        OwnerTurn {
            guard: Some(guard),
            locks: Arc::clone(&self.locks),
            owner,
            lock: Some(lock),
        }
    }

    pub(crate) fn ours(&self, facts: &ContainerFacts) -> bool {
        facts.labels.get(LABEL_NODE) == Some(&self.node_label)
    }

    /// The container named for `lease` on this node, if it carries this
    /// node's label.
    async fn own_container(&self, lease: &LeaseId) -> Result<Option<ContainerFacts>, Refusal> {
        let name = container_name(&self.node, lease);
        let found = self.backend.inspect(&name).await?;
        Ok(found.filter(|facts| self.ours(facts)))
    }

    /// `GET /v1/info`.
    ///
    /// # Errors
    ///
    /// 503 `daemon_unavailable` or 502 `daemon_error`.
    pub async fn info(&self) -> Result<Info, Refusal> {
        let daemon = self.backend.info().await?;
        let images = self.backend.images().await?;
        Ok(Info {
            boot: self.boot,
            node: self.node,
            daemon,
            images,
            slots: self.slot_infos(),
        })
    }

    /// `GET /v1/images/{image_id}`.
    ///
    /// # Errors
    ///
    /// 404 `image_absent`; 503 or 502 for the daemon.
    pub async fn image(&self, image: &ImageId) -> Result<ImageFacts, Refusal> {
        self.backend.image(image).await?.ok_or(
            Refusal::code(
                ErrorCode::IMAGE_ABSENT,
                "the image is not on the tenant daemon",
            )
            .with_status(404),
        )
    }

    /// `POST /v1/containers`.
    ///
    /// # Errors
    ///
    /// 400 `bad_request` (validation); 409 `create_expired`,
    /// `container_identity_conflict`, `image_absent`, `image_has_volumes`,
    /// `workspace_mismatch` (the slot's marker or filesystem is not this
    /// owner's; `field` says which) or `conflict` (a reserve of the slot is
    /// running); 503 or 502 for the daemon, when the outcome may be
    /// unknown.
    pub async fn create(self: &Arc<Self>, request: CreateRequest) -> Result<Created, Refusal> {
        validate(&request, &self.ceilings, &self.slots_config)?;
        let pending = PendingGuard::register(&self.pending, request.lease, request.owner);
        let turn = self.owner_turn(request.owner).await;
        // The create is begun here, and not before.
        if request.not_after.has_passed(MonoNanos::now()) {
            tracing::info!(lease = %request.lease, "create refused: past its not_after");
            return Err(Refusal::code(
                ErrorCode::CREATE_EXPIRED,
                "the create was not begun before its not_after",
            ));
        }
        let this = Arc::clone(self);
        let task = tokio::spawn(async move {
            let answer = this.create_begun(&request).await;
            drop(turn);
            drop(pending);
            answer
        });
        task.await.unwrap_or(Err(Refusal {
            status: 500,
            code: "internal",
            message: "the create task failed",
            field: None,
        }))
    }

    async fn create_begun(&self, request: &CreateRequest) -> Result<Created, Refusal> {
        let mut spec = build_spec(&self.node, &self.lease_bridge, request);
        if request.egress {
            let Some(bridge) = self.egress_bridge.as_ref() else {
                return Err(Refusal::conflict(
                    "the create asks for egress and this runner has no egress bridge",
                ));
            };
            // Made (or kept) and checked through a descriptor here, by the
            // runner: the service that faces the outside cannot substitute
            // the directory the job is given.
            bridge.prepare(&request.lease).map_err(|fault| {
                tracing::warn!(lease = %request.lease, fault = ?fault, "the egress directory is refused");
                Refusal::from(fault)
            })?;
            mount_egress(&mut spec, &bridge.source_of(&request.lease));
        }
        // Under the owner's turn: a wipe of this owner's slot waits for
        // this create, and then finds its container.
        if let Some((workspace, source, facts)) = self.workspace_for(request)? {
            // The daemon binds the slot through its own mount namespace:
            // it must resolve to the filesystem that was just checked.
            self.confirm_daemon_view(&workspace.slot, &facts).await?;
            mount_workspace(&mut spec, &workspace.slot, &source, workspace.mode);
        }
        if let Some(gate) = self.start_gate.as_ref() {
            // Made (or kept) and checked through a descriptor here, by the
            // runner, as the egress directory is.
            gate.prepare(&request.lease).map_err(|fault| {
                tracing::warn!(lease = %request.lease, fault = ?fault, "the release directory is refused");
                Refusal::from(fault)
            })?;
            mount_gate(&mut spec, gate, &request.lease);
        }
        let profile = expected(&spec);
        if let Some(existing) = self.backend.inspect(&spec.name).await? {
            let labels_match = spec
                .labels
                .iter()
                .all(|(key, value)| existing.labels.get(key) == Some(value));
            let differences = existing.profile.differences(&profile);
            if !labels_match || !differences.is_empty() {
                tracing::warn!(
                    lease = %request.lease,
                    labels_match,
                    ?differences,
                    "create refused: the name exists with another identity"
                );
                return Err(Refusal::code(
                    ErrorCode::CONTAINER_IDENTITY_CONFLICT,
                    "a container with this name exists with other labels or another profile",
                ));
            }
            return self
                .resume_existing(existing, &request.limits, &request.lease)
                .await;
        }
        match self.backend.image(&request.image_id).await? {
            None => {
                return Err(Refusal::code(
                    ErrorCode::IMAGE_ABSENT,
                    "the image is not on the tenant daemon",
                ))
            }
            Some(facts) if !facts.volumes.is_empty() => {
                return Err(Refusal::code(
                    ErrorCode::IMAGE_HAS_VOLUMES,
                    "the image's configuration declares a volume",
                ))
            }
            Some(facts) => {
                if self.start_gate.is_some()
                    && !hold_command(&mut spec, &facts.entrypoint, &facts.cmd)
                {
                    return Err(no_command());
                }
            }
        }
        if let Some(gate) = self.start_gate.as_ref() {
            // A fresh container behind a marker that is already there would
            // run its payload at once, with no limits verified. Lease IDs
            // are not reused, so this is a leftover: refuse it.
            if gate.is_released(&request.lease) {
                tracing::warn!(lease = %request.lease, "create refused: a release marker exists with no container");
                return Err(Refusal::conflict(
                    "a release marker exists for this lease and there is no container",
                ));
            }
        }
        let handle = match self.backend.create(&spec).await {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!(lease = %request.lease, error = %err, "create failed");
                self.discard_named(&spec.name).await;
                return Err(err.into());
            }
        };
        if let Err(err) = self.backend.start(&handle.id).await {
            tracing::warn!(lease = %request.lease, error = %err, "start failed");
            self.discard(&handle.id).await;
            return Err(err.into());
        }
        tracing::info!(lease = %request.lease, id = %handle.id, "container started");
        if let Some(gate) = self.start_gate.as_ref() {
            return self
                .verify_held(&handle.id, &spec.name, &request.limits, gate)
                .await;
        }
        self.verify_limits(&handle.id, &spec.name, &request.limits)
            .await
    }

    /// A create for a name that exists with the same identity: report it,
    /// starting it first if it was created and never started.
    async fn resume_existing(
        &self,
        existing: ContainerFacts,
        limits: &RunLimits,
        lease: &LeaseId,
    ) -> Result<Created, Refusal> {
        if let Some(gate) = self.start_gate.as_ref() {
            return self.resume_held(existing, limits, lease, gate).await;
        }
        match existing.state {
            ContainerState::Created => {
                self.backend.start(&existing.id).await?;
                self.verify_limits(&existing.id, &existing.name, limits)
                    .await
            }
            ContainerState::Running => {
                self.verify_limits(&existing.id, &existing.name, limits)
                    .await
            }
            _ => Ok(Created {
                name: existing.name,
                id: existing.id.as_str().to_owned(),
                state: existing.state,
                limits_verified: false,
                held: false,
                released: false,
            }),
        }
    }

    /// [`Runner::resume_existing`] for a held job. The profile check has
    /// already matched the gated profile, so the container has the gate.
    /// The restart policy is `no` and only a container in `Created` is
    /// ever started here, so the payload cannot run twice.
    async fn resume_held(
        &self,
        existing: ContainerFacts,
        limits: &RunLimits,
        lease: &LeaseId,
        gate: &StartGate,
    ) -> Result<Created, Refusal> {
        match existing.state {
            ContainerState::Created => {
                self.backend.start(&existing.id).await?;
                self.verify_held(&existing.id, &existing.name, limits, gate)
                    .await
            }
            ContainerState::Running if gate.is_released(lease) => {
                // The payload may be running: read once and kill on a
                // mismatch, as an ungated resume does.
                self.verify_limits(&existing.id, &existing.name, limits)
                    .await
            }
            ContainerState::Running => {
                self.verify_held(&existing.id, &existing.name, limits, gate)
                    .await
            }
            // Exited after the marker was written: the limits were read
            // and matched before release, which writes the marker only
            // after a verified read. The payload was released, so say so:
            // the controller records the lease as started and does not
            // count a limits failure.
            _ if gate.is_released(lease) => Ok(Created {
                name: existing.name,
                id: existing.id.as_str().to_owned(),
                state: existing.state,
                limits_verified: true,
                held: false,
                released: true,
            }),
            // Exited without the marker: the payload never ran. The state
            // is reported and the controller counts the attempt.
            _ => Ok(Created {
                name: existing.name,
                id: existing.id.as_str().to_owned(),
                state: existing.state,
                limits_verified: false,
                held: false,
                released: false,
            }),
        }
    }

    /// Reads the four limit files of a held job until they match or the
    /// gate's window ends, then kills the container on a mismatch. The
    /// payload has not started, so early reads that show unlimited values
    /// are polled again and kill nothing.
    async fn verify_held(
        &self,
        id: &ContainerId,
        name: &str,
        limits: &RunLimits,
        gate: &StartGate,
    ) -> Result<Created, Refusal> {
        let wanted = CgroupLimits::expected(limits);
        let deadline = tokio::time::Instant::now() + gate.verify_window();
        let verified = loop {
            match self.cgroup.read(id) {
                Ok(read) if read.mismatches(&wanted).is_empty() => break true,
                Ok(read) => {
                    tracing::debug!(%id, mismatches = ?read.mismatches(&wanted), "held limits not yet applied");
                }
                Err(err) => {
                    tracing::debug!(%id, error = %err, "held limits not yet readable");
                }
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(%id, "limits not applied to a held job");
                break false;
            }
            tokio::time::sleep(VERIFY_INTERVAL).await;
        };
        if !verified {
            self.backend.kill(id).await?;
        }
        let state = match self.backend.inspect(name).await? {
            Some(facts) => facts.state,
            None => ContainerState::Absent,
        };
        Ok(Created {
            name: name.to_owned(),
            id: id.as_str().to_owned(),
            state,
            limits_verified: verified,
            held: verified && state == ContainerState::Running,
            released: false,
        })
    }

    /// `POST /v1/containers/{lease}/release`: lets a held job's original
    /// command run, after the controller has opened the signing window.
    ///
    /// The runner reads the limits again from the scope, which exists
    /// because the job is held. If they do not match it kills the container
    /// and writes nothing. If the marker is not there it writes it; if it is
    /// there it writes nothing. Releasing twice answers the same.
    ///
    /// # Errors
    ///
    /// 404 `not_found`; 409 `not_gated` (no gate, or a container made
    /// without it) or `conflict` (the container is not started, it is not
    /// running and was never released, the limits do not match, or the
    /// marker could not be written); 503 or 502 for the daemon.
    pub async fn release(&self, lease: &LeaseId) -> Result<Released, Refusal> {
        let Some(gate) = self.start_gate.as_ref() else {
            return Err(not_gated());
        };
        let Some(owner) = self.owner_of(lease).await? else {
            return Err(Refusal::not_found("no container for that lease"));
        };
        let _turn = self.owner_turn(owner).await;
        let Some(facts) = self.own_container(lease).await? else {
            return Err(Refusal::not_found("no container for that lease"));
        };
        if !is_gated_version(&facts.profile.version) {
            return Err(not_gated());
        }
        match facts.state {
            ContainerState::Running => {}
            ContainerState::Created => {
                return Err(Refusal::conflict("the container has not been started"));
            }
            // Not running: only a container whose marker was written has
            // been released. A resend after a kill on a limits mismatch must
            // not read as success.
            state if gate.is_released(lease) => return Ok(Released { state }),
            _ => {
                return Err(Refusal::conflict(
                    "the container is not running and was never released",
                ))
            }
        }
        if gate.is_released(lease) {
            return Ok(Released { state: facts.state });
        }
        let wanted = limits_of(&facts.profile);
        let matches = match self.cgroup.read(&facts.id) {
            Ok(read) => read.mismatches(&wanted).is_empty(),
            Err(err) => {
                tracing::warn!(%lease, error = %err, "limits not readable at release");
                false
            }
        };
        if !matches {
            tracing::warn!(%lease, "limits no longer match at release");
            self.backend.kill(&facts.id).await?;
            return Err(Refusal::conflict(
                "the limits do not match; the container was killed",
            ));
        }
        let written = gate.release(lease).map_err(|fault| {
            tracing::warn!(%lease, fault = ?fault, "the release marker was refused");
            Refusal::from(fault)
        })?;
        tracing::info!(%lease, written, "container released");
        Ok(Released { state: facts.state })
    }

    /// Reads the four limit files by full ID and kills the container if any
    /// is missing or differs (E3b.15).
    async fn verify_limits(
        &self,
        id: &ContainerId,
        name: &str,
        limits: &RunLimits,
    ) -> Result<Created, Refusal> {
        let wanted = CgroupLimits::expected(limits);
        let verified = match self.cgroup.read(id) {
            Ok(read) => {
                let mismatches = read.mismatches(&wanted);
                if !mismatches.is_empty() {
                    tracing::warn!(%id, ?mismatches, "limits not applied");
                }
                mismatches.is_empty()
            }
            Err(err) => {
                tracing::warn!(%id, error = %err, "limits not readable");
                false
            }
        };
        if !verified {
            // An unknown outcome if the kill fails: the caller must not
            // count this container as stopped.
            self.backend.kill(id).await?;
        }
        let state = match self.backend.inspect(name).await? {
            Some(facts) => facts.state,
            None => ContainerState::Absent,
        };
        Ok(Created {
            name: name.to_owned(),
            id: id.as_str().to_owned(),
            state,
            limits_verified: verified,
            held: false,
            released: false,
        })
    }

    /// Best effort after a failed create: remove whatever the daemon made
    /// under this name, if it is this node's.
    pub(crate) async fn discard_named(&self, name: &str) {
        if let Ok(Some(facts)) = self.backend.inspect(name).await {
            if self.ours(&facts) {
                self.discard(&facts.id).await;
            }
        }
    }

    pub(crate) async fn discard(&self, id: &ContainerId) {
        if let Err(err) = self.backend.kill(id).await {
            tracing::warn!(%id, error = %err, "kill after a failed create failed");
        }
        if let Err(err) = self.backend.remove(id).await {
            tracing::warn!(%id, error = %err, "remove after a failed create failed");
        }
    }

    /// The owner of `lease`: from a create in progress, else from the
    /// container's label.
    async fn owner_of(&self, lease: &LeaseId) -> Result<Option<DidNostr>, Refusal> {
        if let Some(owner) = self.pending.owner(lease) {
            return Ok(Some(owner));
        }
        let found = self.own_container(lease).await?;
        Ok(found.and_then(|facts| {
            facts
                .labels
                .get(LABEL_OWNER)
                .and_then(|hex| DidNostr::from_hex(hex).ok())
        }))
    }

    /// Ends one container: a running one is stopped (SIGTERM, 10 s,
    /// SIGKILL); one created and never started is removed, since it never
    /// ran.
    ///
    /// A held container (a gated job whose marker is not written) has run
    /// nothing, and its shim has no SIGTERM handler as PID 1, so a stop
    /// would wait the whole grace period for nothing: it is killed. The
    /// marker is only ever written under the owner's turn, which the caller
    /// holds, so the check cannot race with a release.
    async fn end(&self, facts: &ContainerFacts) -> Result<(), Refusal> {
        match facts.state {
            ContainerState::Running if self.is_held(facts) => self.backend.kill(&facts.id).await?,
            ContainerState::Running => self.backend.stop(&facts.id, STOP_GRACE).await?,
            ContainerState::Created => self.backend.remove(&facts.id).await?,
            _ => {}
        }
        Ok(())
    }

    /// Whether `facts` is a gated container whose release marker is not
    /// there. A container whose lease cannot be read is not held.
    fn is_held(&self, facts: &ContainerFacts) -> bool {
        let Some(gate) = self.start_gate.as_ref() else {
            return false;
        };
        if !is_gated_version(&facts.profile.version) {
            return false;
        }
        facts
            .labels
            .get(LABEL_LEASE)
            .and_then(|hex| hex.parse::<LeaseId>().ok())
            // Held only when the marker is known to be absent: a gate
            // directory that cannot be read says nothing, and a released
            // payload must not lose its grace period to that.
            .is_some_and(|lease| gate.marker(&lease) == Some(false))
    }

    /// `POST /v1/containers/{lease}/stop`.
    ///
    /// # Errors
    ///
    /// 404 `not_found` when this node has no container for the lease; 503
    /// or 502 for the daemon.
    pub async fn stop(&self, lease: &LeaseId) -> Result<Stopped, Refusal> {
        let not_found = Refusal::not_found("no container of this node for that lease");
        let owner = self.owner_of(lease).await?.ok_or(not_found)?;
        let _turn = self.owner_turn(owner).await;
        let facts = self.own_container(lease).await?.ok_or(not_found)?;
        self.end(&facts).await?;
        tracing::info!(%lease, "container stopped");
        Ok(match self.own_container(lease).await? {
            Some(after) => Stopped {
                state: after.state,
                exit_code: after.exit_code,
            },
            None => Stopped {
                state: ContainerState::Absent,
                exit_code: None,
            },
        })
    }

    /// The owner's containers on this node.
    async fn owner_containers(&self, owner: &DidNostr) -> Result<Vec<ContainerFacts>, Refusal> {
        let hex = owner.to_hex();
        let all = self.backend.list(&self.node).await?;
        Ok(all
            .into_iter()
            .filter(|facts| self.ours(facts) && facts.labels.get(LABEL_OWNER) == Some(&hex))
            .collect())
    }

    /// `POST /v1/owners/{pk}/stop`: stops every container of the owner, of
    /// every generation, at once, then lists what remains.
    ///
    /// # Errors
    ///
    /// 503 or 502 for the daemon: then nothing is known to have stopped.
    pub async fn stop_owner(self: &Arc<Self>, owner: &DidNostr) -> Result<OwnerStopped, Refusal> {
        let _turn = self.owner_turn(*owner).await;
        let containers = self.owner_containers(owner).await?;
        let mut stops = JoinSet::new();
        for facts in containers.into_iter().filter(|f| f.state.may_run()) {
            let this = Arc::clone(self);
            stops.spawn(async move { this.end(&facts).await });
        }
        let mut failed = None;
        while let Some(joined) = stops.join_next().await {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(refusal)) => failed = Some(refusal),
                Err(_) => {
                    failed = Some(Refusal {
                        status: 500,
                        code: "internal",
                        message: "a stop task failed",
                        field: None,
                    });
                }
            }
        }
        if let Some(refusal) = failed {
            return Err(refusal);
        }
        let post_stop = self.owner_containers(owner).await?;
        for facts in &post_stop {
            if facts.labels.get(LABEL_ROLE).map(String::as_str)
                == Some(stratum_work_wire::runner::ROLE_WORKSPACE)
                && !facts.state.may_run()
            {
                let _ = self.backend.remove(&facts.id).await;
            }
        }
        let remaining = post_stop
            .into_iter()
            .filter_map(|facts| {
                let lease = facts.labels.get(LABEL_LEASE)?.parse::<LeaseId>().ok()?;
                Some(RemainingContainer {
                    lease,
                    state: facts.state,
                })
            })
            .collect();
        tracing::info!(owner = %owner.to_hex(), "owner stopped");
        Ok(OwnerStopped { remaining })
    }

    /// `GET /v1/containers[?owner=<pk>]`.
    ///
    /// # Errors
    ///
    /// 503 or 502 for the daemon.
    pub async fn list(&self, owner: Option<&DidNostr>) -> Result<ContainerList, Refusal> {
        let facts = if let Some(owner) = owner {
            let _turn = self.owner_turn(*owner).await;
            self.owner_containers(owner).await?
        } else {
            let active = self.locks.snapshot();
            for (owner, lock) in active {
                let guard = lock.lock().await;
                drop(guard);
                self.locks.release(owner, &lock);
            }
            self.backend
                .list(&self.node)
                .await?
                .into_iter()
                .filter(|facts| self.ours(facts))
                .collect()
        };
        let is_workspace = |facts: &ContainerFacts| {
            facts.labels.get(LABEL_ROLE).map(String::as_str)
                == Some(stratum_work_wire::runner::ROLE_WORKSPACE)
        };
        let workspaces = facts
            .iter()
            .filter(|facts| is_workspace(facts))
            .filter_map(|facts| {
                let entry = workspace_entry(facts);
                if entry.is_none() {
                    tracing::warn!(name = %facts.name, "a workspace worker of this node has malformed labels");
                }
                entry
            })
            .collect();
        let containers = facts
            .iter()
            // A wipe or check container is the runner's own work on a
            // slot, not a job: never listed, and not malformed. A
            // workspace worker is listed apart, in `workspaces`.
            .filter(|facts| !facts.labels.contains_key(LABEL_ROLE))
            .filter_map(|facts| {
                let entry = entry(facts).map(|mut listed| {
                    listed.held = facts.state == ContainerState::Running && self.is_held(facts);
                    listed
                });
                if entry.is_none() {
                    tracing::warn!(name = %facts.name, "a container of this node has malformed labels");
                }
                entry
            })
            .collect();
        Ok(ContainerList {
            containers,
            workspaces,
        })
    }

    /// `DELETE /v1/containers/{lease}`. Removing a container that is gone
    /// succeeds.
    ///
    /// # Errors
    ///
    /// 409 `conflict` while it runs; 503 or 502 for the daemon.
    pub async fn remove(&self, lease: &LeaseId) -> Result<Removed, Refusal> {
        let Some(owner) = self.owner_of(lease).await? else {
            return Ok(Removed {});
        };
        let _turn = self.owner_turn(owner).await;
        let Some(facts) = self.own_container(lease).await? else {
            // The container is gone: its release directory, which holds the
            // marker, must not outlive it.
            if let Some(gate) = &self.start_gate {
                gate.remove(lease);
            }
            return Ok(Removed {});
        };
        if facts.state == ContainerState::Running {
            return Err(Refusal::conflict("the container is running"));
        }
        self.backend.remove(&facts.id).await?;
        if let Some(bridge) = &self.egress_bridge {
            bridge.remove(lease);
        }
        if let Some(gate) = &self.start_gate {
            gate.remove(lease);
        }
        tracing::info!(%lease, "container removed");
        Ok(Removed {})
    }

    /// `POST /v1/egress/{lease}`: makes `<egress bridge>/<lease>/`, owned by
    /// this runner, for the egress service to bind its socket in (Step 4f,
    /// slice 3). Idempotent.
    ///
    /// # Errors
    ///
    /// 409 `conflict` when the runner has no egress bridge or the bridge or
    /// the lease's entry is not as the runner requires.
    pub fn prepare_egress(&self, lease: &LeaseId) -> Result<EgressPrepared, Refusal> {
        let Some(bridge) = self.egress_bridge.as_ref() else {
            return Err(Refusal::conflict("this runner has no egress bridge"));
        };
        bridge.prepare(lease).map_err(|fault| {
            tracing::warn!(%lease, fault = ?fault, "the egress directory is refused");
            Refusal::from(fault)
        })?;
        Ok(EgressPrepared {})
    }
}

fn not_gated() -> Refusal {
    Refusal {
        status: 409,
        code: stratum_work_wire::runner::codes::NOT_GATED,
        message: "the container is not held by the start gate",
        field: None,
    }
}

fn no_command() -> Refusal {
    Refusal {
        status: 409,
        code: stratum_work_wire::runner::codes::IMAGE_HAS_NO_COMMAND,
        message: "the image names neither an entrypoint nor a command",
        field: None,
    }
}

/// A workspace worker as `GET /v1/containers` lists it, from its labels.
fn workspace_entry(facts: &ContainerFacts) -> Option<WorkspaceEntry> {
    let label = |key: &str| facts.labels.get(key).map(String::as_str);
    Some(WorkspaceEntry {
        owner: DidNostr::from_hex(label(LABEL_OWNER)?).ok()?,
        generation: label(LABEL_GENERATION)?.parse().ok()?,
        state: facts.state,
        slot: label(LABEL_SLOT).map(str::to_owned),
    })
}

/// A container as `GET /v1/containers` lists it, from its labels.
fn entry(facts: &ContainerFacts) -> Option<ContainerEntry> {
    let label = |key: &str| facts.labels.get(key).map(String::as_str);
    Some(ContainerEntry {
        lease: label(LABEL_LEASE)?.parse().ok()?,
        owner: DidNostr::from_hex(label(LABEL_OWNER)?).ok()?,
        generation: label(LABEL_GENERATION)?.parse().ok()?,
        installation: label(LABEL_INSTALLATION)?.parse::<InstallationId>().ok()?,
        state: facts.state,
        started_at: facts.started_at,
        exit_code: facts.exit_code,
        slot: label(LABEL_SLOT).map(str::to_owned),
        held: false,
    })
}
