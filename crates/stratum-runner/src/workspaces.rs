//! Persistent interactive workspace workers (`workspace/1`) and PTY `exec`
//! attachment over `runner.sock` (Step 4b).
//!
//! Each active member with an assigned workspace slot gets at most one
//! persistent workspace worker container (`stratum-<node>-ws-<owner>-g<gen>`)
//! running inside the tenant daemon with their slot mounted read-write at
//! `/workspace` and private tmpfs mounts for `/tmp`, `/run/tmux` and
//! `/home/stratum`. `POST /v1/workspaces/ensure` starts or reuses it;
//! `GET /v1/workspaces/attach` (`Upgrade: stratum-pty`) opens an attached
//! `docker exec` running a private `tmux` server on `/run/tmux/stratum.sock`
//! inside that container and relays framed PTY I/O + terminal resize messages.

mod windows;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;
use windows::Windows;

use futures_util::StreamExt as _;
use stratum_node_core::{clamp_term_size, is_valid_session_name, DidNostr, ErrorCode, ImageId};
use stratum_work_wire::runner::{
    pty_frame, ContainerState, RunLimits, WorkspaceEnsureRequest, WorkspaceEnsured,
    LABEL_GENERATION, LABEL_NODE, LABEL_OWNER, LABEL_PROFILE, LABEL_ROLE, LABEL_SLOT,
    ROLE_WORKSPACE, WORKSPACE_PROFILE_VERSION, WORKSPACE_TARGET,
};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::backend::{
    BackendError, ContainerId, ContainerSpec, ExecSpec, ListedWorker, PtySession, RuntimeBackend,
};
use crate::cgroup::{CgroupLimits, CgroupReader};
use crate::profile::{
    bind_mount_differences, expected_device_requests, nofile_differs, project_bind_changes,
    tmpfs_differs, workspace_container_name, workspace_spec, NormalisedProfile, ProjectBindChanges,
    WorkspaceSockets, JOB_USER,
};
use crate::refusal::Refusal;
use crate::service::{HeldWorker, Runner, StartError};
use crate::wipe::MemberDir;

/// Path of the private tmux socket inside a member's workspace worker.
pub const TMUX_SOCKET_PATH: &str = "/run/tmux/stratum.sock";

/// Arguments for opening a PTY into an ensured workspace worker.
#[derive(Debug, Clone)]
pub struct WorkspaceAttachArgs {
    /// Owner's `did:nostr`.
    pub owner: DidNostr,
    /// Owner's membership generation.
    pub generation: u64,
    /// Assigned workspace slot name.
    pub slot: String,
    /// Private tmux session name.
    pub session: String,
    /// Initial terminal width in columns.
    pub cols: u16,
    /// Initial terminal height in rows.
    pub rows: u16,
}

fn workspace_unavailable(field: &'static str, message: &'static str) -> Refusal {
    Refusal {
        status: 409,
        code: ErrorCode::WORKSPACE_UNAVAILABLE.as_str(),
        message,
        field: Some(field),
    }
}

/// The refusal while an owner has a held worker (PM32).
fn held_refusal() -> Refusal {
    workspace_unavailable(
        "container",
        "a workspace worker whose mounts no longer match what the node grants could not be \
         removed; the operator must remove it",
    )
}

/// The owner a worker's labels name, if the label reads as a key.
fn owner_of(labels: &std::collections::BTreeMap<String, String>) -> Option<DidNostr> {
    labels
        .get(LABEL_OWNER)
        .and_then(|hex| DidNostr::from_hex(hex).ok())
}

fn labels_match(
    labels: &std::collections::BTreeMap<String, String>,
    owner: &DidNostr,
    generation: u64,
    slot: &str,
) -> bool {
    labels.get(LABEL_OWNER).map(String::as_str) == Some(owner.to_hex().as_str())
        && labels.get(LABEL_GENERATION).map(String::as_str) == Some(generation.to_string().as_str())
        && labels.get(LABEL_SLOT).map(String::as_str) == Some(slot)
        && labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE)
        && labels.get(LABEL_PROFILE).map(String::as_str) == Some(WORKSPACE_PROFILE_VERSION)
}

/// The limits a workspace spec asks of the daemon, as the cgroup files read.
fn spec_limits(spec: &ContainerSpec) -> RunLimits {
    RunLimits {
        cpus_milli: u32::try_from(spec.nano_cpus / 1_000_000).unwrap_or(u32::MAX),
        memory_bytes: u64::try_from(spec.memory).unwrap_or_default(),
        pids: u64::try_from(spec.pids_limit).unwrap_or_default(),
        tmp_bytes: 0,
    }
}

/// What differs between a running worker and the spec ensure would create
/// now, beyond the bind mounts: the image, the resource limits, the tmpfs
/// mounts (their sizes), the open-file limit and the device requests (a
/// GPU added, removed or changed with `--workspace-gpu`).
pub(crate) fn config_differences(
    found: &NormalisedProfile,
    spec: &ContainerSpec,
) -> Vec<&'static str> {
    let mut out = Vec::new();
    if found.image != spec.image.as_str() {
        out.push("image");
    }
    if found.memory != spec.memory
        || found.memory_swap != spec.memory_swap
        || found.pids_limit != spec.pids_limit
        || found.nano_cpus != spec.nano_cpus
    {
        out.push("limits");
    }
    if tmpfs_differs(&found.tmpfs, &spec.tmpfs) {
        out.push("tmpfs");
    }
    if nofile_differs(found, spec) {
        out.push("nofile");
    }
    if found.device_requests != expected_device_requests(spec) {
        out.push("device_requests");
    }
    out
}

/// Logs why the start sweep removes `name` (PM25). A worker that holds a
/// bind the file no longer grants loses access the operator took away; one
/// that only lacks binds the file now grants predates them, and is
/// removed so its member's next ensure starts it with them. The second is
/// not a revocation, and its log does not read as one.
fn log_stale_worker(name: &str, changes: &ProjectBindChanges) {
    if changes.revoked.is_empty() {
        tracing::info!(
            container = %name,
            added = ?changes.added,
            "workspace worker predates project mounts the file now grants; removing it so the \
             member's next ensure starts it with them"
        );
    } else {
        tracing::warn!(
            container = %name,
            revoked = ?changes.revoked,
            added = ?changes.added,
            "workspace worker holds project mounts the file no longer grants, or grants \
             read-only; removing it"
        );
    }
}

/// What [`Runner::remove_stale_workspaces`] did at start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SweepOutcome {
    /// How many workers it removed.
    pub removed: usize,
    /// The names of the workers it could not remove. Each one's owner is
    /// refused ensure and attach until a retry removes it.
    pub held: Vec<String>,
}

/// The setting and message for a per-slot member directory (`<root>/<slot>`)
/// the daemon found missing. The message names the setting's kind and no
/// path; the runner's own log line holds the path.
pub(crate) const fn member_dir_refusal(dir: MemberDir) -> (&'static str, &'static str) {
    match dir {
        MemberDir::Auth => (
            "workspace_auth_root",
            "the node has not prepared this slot's credential directory; ask the operator",
        ),
        MemberDir::Cache => (
            "workspace_cache_root",
            "the node has not prepared this slot's cache directory; ask the operator",
        ),
        MemberDir::MemberSkills => (
            "workspace_member_skills_root",
            "the node has not prepared this slot's skill directory; ask the operator",
        ),
    }
}

/// The outcome of reading a workspace worker's cgroup limits back.
///
/// A new worker must read `Applied` or it is removed. An existing worker is
/// recreated only on `Mismatch`, a read that succeeded and differs: an
/// `Unreadable` result (a changed cgroup layout, a transient error) says
/// nothing about the limits, so the worker, and its member's tmux sessions,
/// are kept and the failure is logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitsReadback {
    /// Every limit file reads as the spec asked.
    Applied,
    /// The files were read and at least one differs.
    Mismatch,
    /// The files could not be read.
    Unreadable,
}

impl<B: RuntimeBackend, C: CgroupReader> Runner<B, C> {
    /// The tenant daemon's data root, as it reports it: the start keeps
    /// every project mount source clear of it (PM30).
    ///
    /// # Errors
    ///
    /// [`StartError::DaemonUnavailable`] when the daemon does not answer.
    pub async fn daemon_data_root(&self) -> Result<Option<String>, StartError> {
        self.backend
            .data_root()
            .await
            .map_err(|_| StartError::DaemonUnavailable)
    }

    /// Force-removes each of this node's workspace workers whose project
    /// binds differ from what the current file grants the owner its labels
    /// name (PM25). Call it at start, after [`Runner::with_project_mounts`]
    /// and before serving: a revoked or narrowed entry then ends with the
    /// runner's restart, not at the member's next attach.
    ///
    /// The daemon is asked only for containers labelled with this node and
    /// the workspace role, and each is checked again here, so a job, a
    /// one-off or another node's container is never touched or inspected.
    /// Only project binds are compared. A worker whose fixed mounts differ
    /// is left to the next ensure, which compares every mount; comparing
    /// those here would need the slot, which a start does not check.
    ///
    /// A worker counts as stale, and is removed, when its owner label is
    /// unreadable (it is granted nothing) or its inspect answer cannot be
    /// read (its mounts cannot be shown to be granted). A stale worker the
    /// daemon will not remove, even by force, does not stop the start: it
    /// is logged as an error, and its owner's ensure and attach are refused
    /// until a retry removes it (PM32). Refusing the whole node would not
    /// end the worker's access, and would take every other member's
    /// service with it.
    ///
    /// # Errors
    ///
    /// [`StartError::WorkspaceListUnavailable`] when the daemon will not
    /// list the workers: the runner cannot then tell whether any holds a
    /// revoked grant, file or no file (PM35).
    pub async fn remove_stale_workspaces(&self) -> Result<SweepOutcome, StartError> {
        let found = self
            .backend
            .list_workspaces(&self.node)
            .await
            .map_err(|_| StartError::WorkspaceListUnavailable)?;
        let mut outcome = SweepOutcome::default();
        for listed in found {
            let (id, name, labels) = match listed {
                ListedWorker::Read(worker) => {
                    if !self.is_own_workspace(&worker.labels) {
                        continue;
                    }
                    let granted = owner_of(&worker.labels)
                        .map(|owner| self.project_mounts.bind_mounts(&owner))
                        .unwrap_or_default();
                    let changes = project_bind_changes(&worker.profile, &granted);
                    if changes.is_empty() {
                        continue;
                    }
                    log_stale_worker(&worker.name, &changes);
                    (worker.id, worker.name, worker.labels)
                }
                ListedWorker::Unreadable { id, name, labels } => {
                    if !self.is_own_workspace(&labels) {
                        continue;
                    }
                    tracing::warn!(
                        container = %name,
                        "workspace worker will not inspect, so its project mounts cannot be \
                         shown to be granted; removing it"
                    );
                    (id, name, labels)
                }
            };
            if self.backend.force_remove(&id).await.is_ok() {
                outcome.removed += 1;
                continue;
            }
            if let Some(owner) = owner_of(&labels) {
                tracing::error!(
                    container = %name,
                    owner = %owner.to_hex(),
                    "workspace worker whose project mounts differ from the file could not be \
                     removed; refusing this member's workspace until it is gone (docker rm -f it)"
                );
                self.hold(
                    owner,
                    HeldWorker {
                        id,
                        name: name.clone(),
                    },
                );
            } else {
                tracing::error!(
                    container = %name,
                    "workspace worker with no readable owner could not be removed; no member \
                     can reach it through the runner, but it keeps its mounts until it is \
                     removed (docker rm -f it)"
                );
            }
            outcome.held.push(name);
        }
        Ok(outcome)
    }

    /// Whether `labels` are those of one of this node's workspace workers.
    fn is_own_workspace(&self, labels: &std::collections::BTreeMap<String, String>) -> bool {
        labels.get(LABEL_NODE).map(String::as_str) == Some(self.node.to_string().as_str())
            && labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE)
    }

    /// Force-removes `owner`'s worker `id`, named `name`. If the daemon will
    /// not remove it, logs an error naming it, holds `owner` (PM32) and
    /// answers false.
    async fn remove_or_hold(&self, owner: &DidNostr, id: &ContainerId, name: &str) -> bool {
        if self.backend.force_remove(id).await.is_ok() {
            return true;
        }
        tracing::error!(
            owner = %owner.to_hex(),
            container = %name,
            "workspace worker could not be removed; refusing this member's workspace until it \
             is gone (docker rm -f it)"
        );
        self.hold(
            *owner,
            HeldWorker {
                id: id.clone(),
                name: name.to_owned(),
            },
        );
        false
    }

    /// Records `worker`, which the daemon would not remove, against
    /// `owner` (PM32).
    fn hold(&self, owner: DidNostr, worker: HeldWorker) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let workers = held.entry(owner).or_default();
        if !workers.contains(&worker) {
            workers.push(worker);
        }
    }

    /// Retries the removal of each worker held against `owner` (PM32), and
    /// refuses while any stays. Call it under the owner's turn, before
    /// anything else acts on the owner's workspace.
    ///
    /// # Errors
    ///
    /// 409 `workspace_unavailable` (field `container`) while a held worker
    /// stays.
    async fn release_held(&self, owner: &DidNostr) -> Result<(), Refusal> {
        let workers = {
            let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            held.get(owner).cloned().unwrap_or_default()
        };
        if workers.is_empty() {
            return Ok(());
        }
        let mut staying = Vec::new();
        for worker in workers {
            if self.backend.force_remove(&worker.id).await.is_ok() {
                tracing::info!(
                    container = %worker.name,
                    owner = %owner.to_hex(),
                    "held workspace worker removed; serving this member again"
                );
            } else {
                staying.push(worker);
            }
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if staying.is_empty() {
            held.remove(owner);
            return Ok(());
        }
        for worker in &staying {
            tracing::error!(
                container = %worker.name,
                owner = %owner.to_hex(),
                "workspace worker whose project mounts differ from the file still cannot be \
                 removed; refusing this member's workspace (docker rm -f it)"
            );
        }
        held.insert(*owner, staying);
        Err(held_refusal())
    }

    /// `POST /v1/workspaces/ensure`: verifies the slot marker and daemon view,
    /// then reuses a running workspace worker for `(owner, generation)` or
    /// starts a fresh hardened `workspace/1` container.
    ///
    /// # Errors
    ///
    /// 409 `workspace_unavailable` if no workspace image is configured;
    /// 409 `workspace_mismatch` if the slot marker or filesystem disagrees;
    /// 409 `image_absent` / `image_has_volumes`; 503/502 for daemon errors.
    pub async fn ensure_workspace(
        self: &Arc<Self>,
        request: &WorkspaceEnsureRequest,
    ) -> Result<WorkspaceEnsured, Refusal> {
        let Some(image_id) = self.workspace_image.clone() else {
            return Err(workspace_unavailable(
                "workspace_image",
                "the runner has no interactive workspace image configured",
            ));
        };
        let _turn = self.owner_turn(request.owner).await;
        self.release_held(&request.owner).await?;
        let (slot_source, facts) =
            self.check_owned_slot(&request.slot, request.owner, request.generation)?;
        self.confirm_daemon_view(&request.slot, &facts).await?;

        let image = self.backend.image(&image_id).await?;
        match image {
            None => {
                return Err(Refusal {
                    status: 409,
                    code: ErrorCode::IMAGE_ABSENT.as_str(),
                    message: "the workspace image is not on the tenant daemon",
                    field: Some("workspace_image"),
                });
            }
            Some(image_facts) if !image_facts.volumes.is_empty() => {
                return Err(Refusal {
                    status: 409,
                    code: ErrorCode::IMAGE_HAS_VOLUMES.as_str(),
                    message: "the workspace image declares a volume",
                    field: Some("workspace_image"),
                });
            }
            Some(_) => {}
        }

        let name = workspace_container_name(&self.node, &request.owner, request.generation);
        let spec = self.member_workspace_spec(
            &request.owner,
            request.generation,
            &request.slot,
            &slot_source,
            &image_id,
        );
        if let Some(existing) = self.backend.inspect(&name).await? {
            let identity = self.ours(&existing)
                && labels_match(
                    &existing.labels,
                    &request.owner,
                    request.generation,
                    &request.slot,
                )
                && existing.state == ContainerState::Running;
            // A worker made under another configuration (a project mount
            // added, removed or changed, or another fixed mount) is never
            // reused: it is replaced below, as a worker of another identity.
            let differing = bind_mount_differences(&existing.profile, &spec);
            // The image and the limits are part of the configuration too: an
            // operator who changes the workspace image or tightens a limit
            // must not leave the old worker running under the new setting.
            let drifted = config_differences(&existing.profile, &spec);
            // Issue #74: only a read that succeeds and differs recreates it.
            let mismatch =
                self.workspace_limits_readback(&existing.id, &spec) == LimitsReadback::Mismatch;
            if identity && differing.is_empty() && drifted.is_empty() && !mismatch {
                return Ok(WorkspaceEnsured {
                    container_id: existing.id.as_str().to_owned(),
                    slot: request.slot.clone(),
                    reused: true,
                });
            }
            if identity {
                tracing::warn!(
                    owner = %request.owner.to_hex(),
                    container = %name,
                    ?differing,
                    ?drifted,
                    limits_mismatch = mismatch,
                    "workspace worker differs from the configuration; recreating it"
                );
            }
            // Forced, so a failed kill cannot leave it (PM36).
            if !self
                .remove_or_hold(&request.owner, &existing.id, &name)
                .await
            {
                return Err(held_refusal());
            }
        }

        let handle = self.create_and_start(&request.owner, &spec).await?;
        let projects: Vec<String> = self
            .project_mounts
            .entries()
            .iter()
            .filter(|entry| *entry.member() == request.owner)
            .map(|entry| format!("{} ({})", entry.destination(), entry.mode()))
            .collect();
        tracing::info!(
            owner = %request.owner.to_hex(),
            generation = request.generation,
            slot = %request.slot,
            container = %name,
            ?projects,
            "workspace worker started"
        );
        Ok(WorkspaceEnsured {
            container_id: handle.id.as_str().to_owned(),
            slot: request.slot.clone(),
            reused: false,
        })
    }

    /// The spec of `owner`'s workspace worker under the runner's current
    /// configuration: what ensure creates, and what reuse and attach
    /// compare a running worker's mounts with.
    fn member_workspace_spec(
        &self,
        owner: &DidNostr,
        generation: u64,
        slot: &str,
        slot_source: &str,
        image_id: &ImageId,
    ) -> ContainerSpec {
        let sockets = self.workspace_sockets(owner, slot);
        workspace_spec(
            &self.node,
            owner,
            generation,
            slot,
            slot_source,
            image_id,
            self.ceilings(),
            &sockets,
            &self.workspace_extras.sizing,
        )
    }

    /// Creates and starts a worker; a worker whose start fails is removed.
    async fn create_and_start(
        &self,
        owner: &DidNostr,
        spec: &ContainerSpec,
    ) -> Result<crate::backend::ContainerHandle, Refusal> {
        let handle = match self.backend.create(spec).await {
            Ok(handle) => handle,
            Err(BackendError::MountSourceMissing { host_path }) => {
                return Err(self.missing_mount_refusal(owner, &host_path));
            }
            Err(err) => return Err(err.into()),
        };
        if let Err(err) = self.backend.start(&handle.id).await {
            let _ = self.backend.remove(&handle.id).await;
            return Err(err.into());
        }
        // A daemon without cgroup delegation drops the limits without a
        // word. A worker that runs for days must not be the one place they
        // are never read back: it is killed and removed, as a job is.
        if self.workspace_limits_readback(&handle.id, spec) != LimitsReadback::Applied {
            // Forced, so a failed kill cannot leave it; one the daemon will
            // not remove holds its owner (PM32).
            self.remove_or_hold(owner, &handle.id, &spec.name).await;
            return Err(workspace_unavailable(
                "limits",
                "the daemon did not apply the workspace worker's resource limits; it was removed",
            ));
        }
        Ok(handle)
    }

    /// Reads the four cgroup limit files of a worker back and compares them
    /// with what its spec asked.
    fn workspace_limits_readback(&self, id: &ContainerId, spec: &ContainerSpec) -> LimitsReadback {
        let wanted = CgroupLimits::expected(&spec_limits(spec));
        match self.cgroup.read(id) {
            Ok(read) => {
                let mismatches = read.mismatches(&wanted);
                if mismatches.is_empty() {
                    LimitsReadback::Applied
                } else {
                    tracing::warn!(%id, ?mismatches, "workspace worker limits not applied");
                    LimitsReadback::Mismatch
                }
            }
            Err(err) => {
                tracing::warn!(%id, error = %err, "workspace worker limits not readable; an existing worker is kept");
                LimitsReadback::Unreadable
            }
        }
    }

    /// The refusal for a create the daemon refused because `source`, one of
    /// the worker's own bind sources, is not on the host. The worker is not
    /// made without the mount: a worker that lacks a mount differs from the
    /// spec every later ensure computes, so it would be removed and made again
    /// on each attach, and one made later would never gain the mount. The
    /// cause is logged here; the member is told which service lacks them.
    fn missing_mount_refusal(&self, owner: &DidNostr, source: &str) -> Refusal {
        let is_dir_of = |dir: &Option<String>, file: &str| {
            dir.as_deref().is_some_and(|dir| {
                owner_socket(dir, owner, file)
                    .rsplit_once('/')
                    .is_some_and(|(parent, _)| parent == source)
            })
        };
        let (field, message) = if let Some(dir) = self.workspace_extras.member_dir_of_source(source)
        {
            member_dir_refusal(dir)
        } else if is_dir_of(&self.workspace_gateway_dir, "gateway.sock") {
            (
                "workspace_gateway_dir",
                "the node's model gateway has no socket directory for this member; ask the operator",
            )
        } else if is_dir_of(&self.workspace_memory_dir, "memory.sock") {
            (
                "workspace_memory_dir",
                "the node's shared memory has no directory for this member; ask the operator (stratum-host.sh member-dirs)",
            )
        } else {
            (
                "mount",
                "a host directory the node mounts for this workspace does not exist; ask the operator",
            )
        };
        tracing::warn!(
            owner = %owner.to_hex(),
            setting = field,
            host_path = source,
            "workspace worker not created: the host directory to mount does not exist"
        );
        Refusal {
            status: 409,
            code: stratum_work_wire::runner::codes::MOUNT_SOURCE_MISSING,
            message,
            field: Some(field),
        }
    }

    /// The host-prepared mounts and `/etc/hosts` entries for one owner's
    /// worker: the shared sockets and store, this owner's memory socket,
    /// model gateway socket and slot cache, and this owner's project
    /// mounts.
    fn workspace_sockets(&self, owner: &DidNostr, slot: &str) -> WorkspaceSockets {
        let memory_socket = self
            .workspace_memory_dir
            .as_ref()
            .map(|dir| owner_socket(dir, owner, "memory.sock"));
        let gateway_socket = self
            .workspace_gateway_dir
            .as_ref()
            .map(|dir| owner_socket(dir, owner, "gateway.sock"));
        let extras = &self.workspace_extras;
        let member_dirs = extras.member_dirs(slot);
        let per_slot = |wanted: MemberDir| {
            member_dirs
                .iter()
                .find(|(dir, _)| *dir == wanted)
                .map(|(_, source)| source.clone())
        };
        WorkspaceSockets {
            egress_socket: self.workspace_egress_socket.clone(),
            memory_socket,
            gateway_socket,
            telemetry_dir: self.workspace_telemetry_dir.clone(),
            sidecar_dir: extras.sidecar_dir.clone(),
            member_apps_dir: extras
                .bindings_root
                .as_ref()
                .map(|root| owner_socket(root, owner, "sockets")),
            skills_dir: extras.bindings_root.as_ref().map_or_else(
                || extras.skills_dir.clone(),
                |root| Some(owner_socket(root, owner, "skills")),
            ),
            floor_file: extras.floor_file.clone(),
            // One directory per slot, as one slot per owner: the cache,
            // the credentials and the member skill store follow the slot,
            // never another owner's. A wipe of the slot empties the same
            // paths.
            cache_source: per_slot(MemberDir::Cache),
            auth_source: per_slot(MemberDir::Auth),
            member_skills_source: per_slot(MemberDir::MemberSkills),
            extra_hosts: extras.extra_hosts.clone(),
            cdi_devices: extras.cdi_devices.clone(),
            // Keyed by the owner the ensure names, never by the slot: a slot
            // handed to another member brings that member's entries only.
            project_mounts: self.project_mounts.bind_mounts(owner),
        }
    }

    /// Re-verifies the owner's slot and running workspace worker, then opens
    /// an attached PTY `exec` running a private `tmux` server inside it.
    ///
    /// # Errors
    ///
    /// 400 `bad_request` for an invalid session name; 409 `workspace_mismatch`
    /// or `workspace_unavailable` if the slot or worker is not ready; 503/502
    /// for daemon errors.
    pub async fn open_workspace_pty(
        self: &Arc<Self>,
        args: &WorkspaceAttachArgs,
    ) -> Result<(PtySession, Windows), Refusal> {
        if !is_valid_session_name(&args.session) {
            return Err(Refusal::bad_request("session", "session name is malformed"));
        }
        let Some(image_id) = self.workspace_image.clone() else {
            return Err(workspace_unavailable(
                "workspace_image",
                "the runner has no interactive workspace image configured",
            ));
        };
        let _turn = self.owner_turn(args.owner).await;
        self.release_held(&args.owner).await?;
        let (slot_source, _facts) =
            self.check_owned_slot(&args.slot, args.owner, args.generation)?;
        let name = workspace_container_name(&self.node, &args.owner, args.generation);
        let Some(existing) = self.backend.inspect(&name).await? else {
            return Err(workspace_unavailable(
                "container",
                "the workspace worker is not running",
            ));
        };
        if !self.ours(&existing)
            || !labels_match(&existing.labels, &args.owner, args.generation, &args.slot)
            || existing.state != ContainerState::Running
        {
            return Err(workspace_unavailable(
                "container",
                "the workspace worker is not running for this owner and slot",
            ));
        }
        let spec = self.member_workspace_spec(
            &args.owner,
            args.generation,
            &args.slot,
            &slot_source,
            &image_id,
        );
        let differing = bind_mount_differences(&existing.profile, &spec);
        if !differing.is_empty() {
            tracing::warn!(
                owner = %args.owner.to_hex(),
                container = %name,
                ?differing,
                "attach refused: workspace worker mounts differ from the configuration; removing it"
            );
            // A stale worker never outlives the first attach that finds it
            // (PM26): its mounts may be ones the operator has revoked. One
            // the daemon will not remove holds its owner (PM32).
            self.remove_or_hold(&args.owner, &existing.id, &name).await;
            return Err(workspace_unavailable(
                "mounts",
                "the workspace worker's mounts differ from the runner's configuration; ensure it again",
            ));
        }
        let spec = ExecSpec {
            user: JOB_USER.to_owned(),
            working_dir: WORKSPACE_TARGET.to_owned(),
            env: vec![
                "HOME=/home/stratum".to_owned(),
                "TERM=xterm-256color".to_owned(),
                "TMUX_TMPDIR=/run/tmux".to_owned(),
            ],
            cmd: vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                format!(
                    "if [ -x /usr/local/bin/stratum-workspace-attach ]; then \
                       exec /usr/local/bin/stratum-workspace-attach \"$1\"; \
                     else \
                       exec tmux -S {TMUX_SOCKET_PATH} new-session -A -s \"$1\" -c {WORKSPACE_TARGET}; \
                     fi"
                ),
                "_".to_owned(),
                args.session.clone(),
            ],
        };
        let (cols, rows) = clamp_term_size(args.cols, args.rows);
        let mut windows = Windows::new(existing.id.clone(), args.session.clone(), (cols, rows));
        let spec = windows
            .supervise(spec)
            .ok_or_else(|| workspace_unavailable("container", "workspace client unavailable"))?;
        let pty = self.backend.exec_pty(&existing.id, &spec).await?;
        let _ = self.backend.resize_exec(&pty.exec_id, cols, rows).await;
        Ok((pty, windows))
    }

    /// Relays framed `stratum-pty` messages over `stream` to and from `pty`
    /// until either side closes.
    ///
    /// The two directions are pumped independently, so one that is blocked
    /// (a process that stops reading its terminal, a controller that stops
    /// reading the output) never stops the other from draining, and every
    /// write is bounded by `PTY_WRITE_TIMEOUT` (10 seconds): a direction that is still
    /// blocked then ends the relay, which detaches the exec and leaves the
    /// member's tmux session running.
    pub async fn relay_pty<S>(&self, stream: S, pty: PtySession, windows: Windows)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let reason =
            relay_frames(&self.backend, stream, pty, PTY_WRITE_TIMEOUT, Some(windows)).await;
        tracing::info!(reason = reason.as_str(), "workspace session relay closed");
    }
}

/// Most time one write may take in the PTY relay, towards the controller or
/// into the PTY. A peer that holds a write longer ends the relay.
const PTY_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs one write within `limit`; `false` when it failed or timed out.
async fn within<F>(limit: Duration, write: F) -> bool
where
    F: std::future::Future<Output = std::io::Result<()>>,
{
    matches!(tokio::time::timeout(limit, write).await, Ok(Ok(())))
}

/// Why a PTY relay ended, logged as the closing line's `reason`. It names a
/// cause only: no payload, ticket or key is part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayEnd {
    /// The PTY's output ended (the exec exited or detached) and the controller
    /// was sent the closing `EOF` frame.
    PtyEnded,
    /// The controller sent `EOF` or closed its socket.
    ControllerClosed,
    /// A write to the controller did not finish within the bound.
    ControllerWriteTimeout,
    /// A write to the controller failed: it was gone.
    ControllerWriteFailed,
    /// A write of input to the PTY did not finish within the bound.
    PtyWriteTimeout,
    /// A write of input to the PTY failed: it was gone.
    PtyWriteFailed,
    /// The controller sent a frame the relay does not accept (oversized or an
    /// unknown tag).
    ProtocolError,
}

impl RelayEnd {
    /// The value logged as `reason`.
    const fn as_str(self) -> &'static str {
        match self {
            Self::PtyEnded => "pty_ended",
            Self::ControllerClosed => "controller_closed",
            Self::ControllerWriteTimeout => "controller_write_timeout",
            Self::ControllerWriteFailed => "controller_write_failed",
            Self::PtyWriteTimeout => "pty_write_timeout",
            Self::PtyWriteFailed => "pty_write_failed",
            Self::ProtocolError => "protocol_error",
        }
    }
}

/// Runs one write within `limit`, saying which of the two failures it was.
async fn within_or<F>(
    limit: Duration,
    write: F,
    timed_out: RelayEnd,
    failed: RelayEnd,
) -> Result<(), RelayEnd>
where
    F: std::future::Future<Output = std::io::Result<()>>,
{
    match tokio::time::timeout(limit, write).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(failed),
        Err(_) => Err(timed_out),
    }
}

/// The relay itself: two pumps under one `select!`, each a long-lived loop
/// that is cancelled only when the relay is over, so no read is ever
/// abandoned half-way (a frame header split across reads stays whole).
async fn relay_frames<B, S>(
    backend: &B,
    stream: S,
    pty: PtySession,
    limit: Duration,
    mut windows: Option<Windows>,
) -> RelayEnd
where
    B: RuntimeBackend,
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (mut sock_read, mut sock_write) = tokio::io::split(stream);
    let PtySession {
        mut exec_id,
        mut output,
        mut input,
    } = pty;
    let mid_frame = AtomicBool::new(false);
    let reason = {
        let (tx, rx) = mpsc::channel(1);
        let out = pump_output(&mut output, &mut sock_write, limit, &mid_frame, rx);
        let inp = pump_input(
            backend,
            &mut exec_id,
            &mut sock_read,
            &mut input,
            limit,
            windows.as_mut(),
            tx,
        );
        tokio::pin!(out, inp);
        tokio::select! {
            reason = &mut out => reason,
            reason = &mut inp => reason,
        }
    };
    // A reason frame goes only after a whole output frame: the `out` pump may
    // have been dropped half-way through one, and the controller would read
    // the reason's bytes as output and the next header from the wrong place.
    // Then the stream just ends, as it did before.
    let ours = matches!(
        reason,
        RelayEnd::PtyWriteTimeout | RelayEnd::PtyWriteFailed | RelayEnd::ProtocolError
    );
    if ours && !mid_frame.load(Ordering::SeqCst) {
        let _ = within(
            limit,
            write_pty_frame(&mut sock_write, pty_frame::EOF, reason.as_str().as_bytes()),
        )
        .await;
    }
    let _ = tokio::time::timeout(limit, sock_write.shutdown()).await;
    if let Some(view) = windows.as_mut() {
        view.release(backend, 0).await;
    }
    reason
}

type OutputStream =
    std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Vec<u8>, BackendError>> + Send>>;
type ViewEvent = (Vec<u8>, Option<OutputStream>);

/// PTY output to `DATA` frames; ends with an `EOF` frame when the PTY does.
async fn pump_output<W>(
    output: &mut OutputStream,
    sock_write: &mut W,
    limit: Duration,
    mid_frame: &AtomicBool,
    mut events: mpsc::Receiver<ViewEvent>,
) -> RelayEnd
where
    W: AsyncWrite + Unpin,
{
    loop {
        // Only this pump writes frames. Finish any in-flight old frame,
        // swap streams, then send the marker before any new PTY output.
        let (tag, chunk) = tokio::select! {
            biased;
            Some((reply, next)) = events.recv() => {
                if let Some(next) = next { *output = next; }
                (pty_frame::WINDOW, Some(Ok(reply)))
            }
            bytes = output.next() => (pty_frame::DATA, bytes),
        };
        match chunk {
            Some(Ok(bytes)) if !bytes.is_empty() => {
                mid_frame.store(true, Ordering::SeqCst);
                if let Err(reason) = within_or(
                    limit,
                    write_pty_frame(sock_write, tag, &bytes),
                    RelayEnd::ControllerWriteTimeout,
                    RelayEnd::ControllerWriteFailed,
                )
                .await
                {
                    return reason;
                }
                mid_frame.store(false, Ordering::SeqCst);
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => {
                // The empty `EOF` is a frame too: a header left part-written
                // here must not be followed by a reason frame either.
                mid_frame.store(true, Ordering::SeqCst);
                let _ = within(limit, write_pty_frame(sock_write, pty_frame::EOF, &[])).await;
                mid_frame.store(false, Ordering::SeqCst);
                return RelayEnd::PtyEnded;
            }
        }
    }
}

/// Frames from the controller to PTY input and resizes.
async fn pump_input<B, R>(
    backend: &B,
    exec_id: &mut String,
    sock_read: &mut R,
    input: &mut std::pin::Pin<Box<dyn AsyncWrite + Send>>,
    limit: Duration,
    mut windows: Option<&mut Windows>,
    events: mpsc::Sender<ViewEvent>,
) -> RelayEnd
where
    B: RuntimeBackend,
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    loop {
        if sock_read.read_exact(&mut header).await.is_err() {
            return RelayEnd::ControllerClosed;
        }
        let tag = header[0];
        let len = usize::try_from(u32::from_be_bytes([
            header[1], header[2], header[3], header[4],
        ]))
        .unwrap_or(usize::MAX);
        if len > pty_frame::MAX_LEN {
            return RelayEnd::ProtocolError;
        }
        let mut payload = vec![0u8; len];
        if len > 0 && sock_read.read_exact(&mut payload).await.is_err() {
            return RelayEnd::ControllerClosed;
        }
        match tag {
            pty_frame::WINDOW if len <= 256 => {
                let Some(view) = windows.as_mut() else {
                    return RelayEnd::ProtocolError;
                };
                let Ok(Some((reply, pty))) =
                    tokio::time::timeout(Duration::from_secs(3), view.control(backend, &payload))
                        .await
                else {
                    return RelayEnd::ProtocolError;
                };
                if !reply.is_empty() {
                    // Reserve before dropping the old input. A full queue
                    // must never let its resulting EOF overtake the switch.
                    let Ok(Ok(permit)) = tokio::time::timeout(limit, events.reserve()).await else {
                        return RelayEnd::ControllerWriteFailed;
                    };
                    let next = pty.map(|p| {
                        *exec_id = p.exec_id;
                        *input = p.input;
                        p.output
                    });
                    permit.send((reply, next));
                    view.release(backend, 1).await;
                }
            }
            pty_frame::DATA if windows.as_deref().is_some_and(Windows::paused) => {}
            pty_frame::DATA => {
                if let Some(view) = windows.as_deref() {
                    if !view.accepts_input(backend).await {
                        return RelayEnd::ProtocolError;
                    }
                }
                let write = async {
                    input.write_all(&payload).await?;
                    let _ = input.flush().await;
                    Ok(())
                };
                if let Err(reason) = within_or(
                    limit,
                    write,
                    RelayEnd::PtyWriteTimeout,
                    RelayEnd::PtyWriteFailed,
                )
                .await
                {
                    return reason;
                }
            }
            pty_frame::RESIZE if payload.len() == 4 => {
                let cols = u16::from_be_bytes([payload[0], payload[1]]);
                let rows = u16::from_be_bytes([payload[2], payload[3]]);
                let (cols, rows) = clamp_term_size(cols, rows);
                if let Some(view) = &mut windows {
                    view.resize(cols, rows);
                }
                let _ = tokio::time::timeout(limit, backend.resize_exec(exec_id, cols, rows)).await;
            }
            // EOF closes the relay; any other tag is a protocol error.
            pty_frame::EOF => return RelayEnd::ControllerClosed,
            _ => return RelayEnd::ProtocolError,
        }
    }
}

async fn write_pty_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    for chunk in payload.chunks(pty_frame::MAX_LEN) {
        let len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let mut head = [0u8; 5];
        head[0] = tag;
        head[1..5].copy_from_slice(&len.to_be_bytes());
        writer.write_all(&head).await?;
        writer.write_all(chunk).await?;
    }
    if payload.is_empty() {
        let head = [tag, 0, 0, 0, 0];
        writer.write_all(&head).await?;
    }
    writer.flush().await
}

/// One owner's socket in a directory of per-owner directories:
/// `<dir>/<owner_hex>/<file>`. The owner's key is the directory's name, so
/// a worker is given its own owner's socket and no other.
fn owner_socket(dir: &str, owner: &DidNostr, file: &str) -> String {
    format!("{}/{}/{file}", dir.trim_end_matches('/'), owner.to_hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owners_socket_is_in_the_directory_named_for_the_owner() {
        let hex = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
        let owner = DidNostr::from_hex(hex).expect("a valid key");
        for dir in ["/var/lib/stratum-gateway", "/var/lib/stratum-gateway/"] {
            assert_eq!(
                owner_socket(dir, &owner, "gateway.sock"),
                format!("/var/lib/stratum-gateway/{hex}/gateway.sock"),
                "{dir}"
            );
        }
        let other =
            DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")
                .expect("a valid key");
        assert_ne!(
            owner_socket("/d", &owner, "gateway.sock"),
            owner_socket("/d", &other, "gateway.sock"),
            "two owners never share a socket"
        );
    }

    /// Finding 10: a frame header delivered in pieces, with PTY output ready
    /// between them, still arrives whole.
    #[tokio::test]
    async fn a_frame_header_split_across_reads_survives_ready_output() {
        use crate::fake::FakeBackend;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (mut client, relay_side) = tokio::io::duplex(1 << 16);
        let (pty_in_write, mut pty_in_read) = tokio::io::duplex(1 << 16);
        let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let output = futures_util::stream::unfold(out_rx, |mut rx| async move {
            rx.recv().await.map(|bytes| (Ok(bytes), rx))
        });
        let pty = PtySession {
            exec_id: "x".to_owned(),
            output: Box::pin(output),
            input: Box::pin(pty_in_write),
        };
        let relay = tokio::spawn(async move {
            relay_frames(
                &FakeBackend::new(),
                relay_side,
                pty,
                Duration::from_secs(5),
                None,
            )
            .await;
        });

        // Three of the five header bytes, then output becomes ready.
        client.write_all(&[pty_frame::DATA, 0, 0]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        out_tx.send(b"hello".to_vec()).unwrap();
        let mut frame = [0u8; 10];
        tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut frame))
            .await
            .expect("the output frame arrives")
            .unwrap();
        assert_eq!(frame[0], pty_frame::DATA);
        assert_eq!(&frame[5..], b"hello");

        // The rest of the header and the payload.
        client.write_all(&[0, 3]).await.unwrap();
        client.write_all(b"abc").await.unwrap();
        let mut got = [0u8; 3];
        tokio::time::timeout(Duration::from_secs(2), pty_in_read.read_exact(&mut got))
            .await
            .expect("the input reaches the PTY")
            .unwrap();
        assert_eq!(&got, b"abc");
        drop(client);
        relay.await.unwrap();
    }

    /// Finding 9: a PTY that stops reading its input does not stop its
    /// output being drained, and the stuck write ends the relay at its limit.
    #[tokio::test]
    async fn a_pty_that_stops_reading_input_does_not_stop_output_and_ends_at_the_limit() {
        use crate::fake::FakeBackend;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (mut client, relay_side) = tokio::io::duplex(1 << 16);
        // A PTY input with room for 16 bytes that nobody drains.
        let (pty_in_write, _never_read) = tokio::io::duplex(16);
        let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let output = futures_util::stream::unfold(out_rx, |mut rx| async move {
            rx.recv().await.map(|bytes| (Ok(bytes), rx))
        });
        let pty = PtySession {
            exec_id: "x".to_owned(),
            output: Box::pin(output),
            input: Box::pin(pty_in_write),
        };
        let relay = tokio::spawn(async move {
            relay_frames(
                &FakeBackend::new(),
                relay_side,
                pty,
                Duration::from_millis(600),
                None,
            )
            .await;
        });

        let big = vec![b'z'; 4096];
        let mut frame = vec![pty_frame::DATA];
        frame.extend_from_slice(&u32::try_from(big.len()).unwrap().to_be_bytes());
        frame.extend_from_slice(&big);
        client.write_all(&frame).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        // The write into the PTY is stuck; output still flows.
        out_tx.send(b"still draining".to_vec()).unwrap();
        let mut head = [0u8; 5];
        tokio::time::timeout(Duration::from_millis(400), client.read_exact(&mut head))
            .await
            .expect("output is drained while input is blocked")
            .unwrap();
        assert_eq!(head[0], pty_frame::DATA);

        // The stuck write is given up at the limit and the relay ends.
        tokio::time::timeout(Duration::from_secs(5), relay)
            .await
            .expect("the relay ends once the write limit passes")
            .unwrap();
    }

    /// A closing line says why: each way a relay ends has its own reason.
    mod relay_end {
        use super::*;
        use crate::fake::FakeBackend;

        type Output = tokio::sync::mpsc::UnboundedSender<Vec<u8>>;

        fn session(input_room: usize) -> (PtySession, Output, tokio::io::DuplexStream) {
            let (pty_in_write, pty_in_read) = tokio::io::duplex(input_room);
            let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
            let output = futures_util::stream::unfold(out_rx, |mut rx| async move {
                rx.recv().await.map(|bytes| (Ok(bytes), rx))
            });
            let pty = PtySession {
                exec_id: "x".to_owned(),
                output: Box::pin(output),
                input: Box::pin(pty_in_write),
            };
            (pty, out_tx, pty_in_read)
        }

        fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            out.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
            out.extend_from_slice(payload);
            out
        }

        async fn run(
            relay_side: tokio::io::DuplexStream,
            pty: PtySession,
            limit: Duration,
        ) -> RelayEnd {
            tokio::time::timeout(
                Duration::from_secs(10),
                relay_frames(&FakeBackend::new(), relay_side, pty, limit, None),
            )
            .await
            .expect("the relay ended")
        }

        #[tokio::test]
        async fn the_pty_ending_is_pty_ended() {
            let (client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, out_tx, _input) = session(1 << 16);
            drop(out_tx);
            assert_eq!(
                run(relay_side, pty, Duration::from_secs(5)).await,
                RelayEnd::PtyEnded
            );
            drop(client);
        }

        #[tokio::test]
        async fn the_controller_closing_or_sending_eof_is_controller_closed() {
            let (client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(1 << 16);
            drop(client);
            assert_eq!(
                run(relay_side, pty, Duration::from_secs(5)).await,
                RelayEnd::ControllerClosed
            );

            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(1 << 16);
            client.write_all(&frame(pty_frame::EOF, &[])).await.unwrap();
            assert_eq!(
                run(relay_side, pty, Duration::from_secs(5)).await,
                RelayEnd::ControllerClosed
            );
        }

        #[tokio::test]
        async fn an_unknown_frame_is_a_protocol_error() {
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(1 << 16);
            client.write_all(&frame(0x7f, &[1])).await.unwrap();
            assert_eq!(
                run(relay_side, pty, Duration::from_secs(5)).await,
                RelayEnd::ProtocolError
            );
        }

        #[tokio::test]
        async fn a_pty_that_takes_no_input_is_a_pty_write_timeout() {
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(16);
            client
                .write_all(&frame(pty_frame::DATA, &[b'z'; 4096]))
                .await
                .unwrap();
            assert_eq!(
                run(relay_side, pty, Duration::from_millis(200)).await,
                RelayEnd::PtyWriteTimeout
            );
        }

        #[tokio::test]
        async fn a_controller_that_does_not_read_output_is_a_controller_write_timeout() {
            // Room for a few bytes that nobody reads.
            let (client, relay_side) = tokio::io::duplex(8);
            let (pty, out_tx, _input) = session(1 << 16);
            out_tx.send(vec![b'o'; 4096]).unwrap();
            assert_eq!(
                run(relay_side, pty, Duration::from_millis(200)).await,
                RelayEnd::ControllerWriteTimeout
            );
            drop(client);
        }

        /// Everything the relay wrote to the controller, read to the end of
        /// the stream. Read concurrently with the relay, so a write that is
        /// waiting for room is not mistaken for one that never happens.
        async fn everything_written(mut client: tokio::io::DuplexStream) -> Vec<u8> {
            let mut got = Vec::new();
            tokio::time::timeout(
                Duration::from_secs(10),
                tokio::io::AsyncReadExt::read_to_end(&mut client, &mut got),
            )
            .await
            .expect("the stream ended")
            .unwrap();
            got
        }

        /// Issue #74: a relay that ends for a reason of its own says so with
        /// one `EOF` frame whose payload is the reason, from a fixed set.
        #[tokio::test]
        async fn each_runner_side_end_sends_one_eof_frame_naming_the_reason() {
            // A frame the relay does not accept.
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(1 << 16);
            client.write_all(&frame(0x7f, &[1])).await.unwrap();
            let (end, got) = tokio::join!(
                run(relay_side, pty, Duration::from_secs(5)),
                everything_written(client)
            );
            assert_eq!(end, RelayEnd::ProtocolError);
            assert_eq!(got, frame(pty_frame::EOF, b"protocol_error"));

            // A PTY that takes no input.
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, _input) = session(16);
            client
                .write_all(&frame(pty_frame::DATA, &[b'z'; 4096]))
                .await
                .unwrap();
            let (end, got) = tokio::join!(
                run(relay_side, pty, Duration::from_millis(200)),
                everything_written(client)
            );
            assert_eq!(end, RelayEnd::PtyWriteTimeout);
            assert_eq!(got, frame(pty_frame::EOF, b"pty_write_timeout"));

            // A PTY whose input is gone.
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, _out, input) = session(1 << 16);
            drop(input);
            client
                .write_all(&frame(pty_frame::DATA, b"x"))
                .await
                .unwrap();
            let (end, got) = tokio::join!(
                run(relay_side, pty, Duration::from_secs(5)),
                everything_written(client)
            );
            assert_eq!(end, RelayEnd::PtyWriteFailed);
            assert_eq!(got, frame(pty_frame::EOF, b"pty_write_failed"));
        }

        /// Issue #74: the reason frame follows a whole output frame, and the
        /// PTY ending keeps the empty `EOF`.
        #[tokio::test]
        async fn the_reason_frame_follows_whole_output_and_the_pty_ending_sends_none() {
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, out_tx, _input) = session(1 << 16);
            out_tx.send(b"hi".to_vec()).unwrap();
            let relay = tokio::spawn(run(relay_side, pty, Duration::from_secs(5)));
            let mut first = [0u8; 7];
            tokio::io::AsyncReadExt::read_exact(&mut client, &mut first)
                .await
                .unwrap();
            assert_eq!(first.to_vec(), frame(pty_frame::DATA, b"hi"));
            client.write_all(&frame(0x7f, &[1])).await.unwrap();
            let got = everything_written(client).await;
            relay.await.unwrap();
            assert_eq!(got, frame(pty_frame::EOF, b"protocol_error"));

            // The PTY ending is the empty EOF, as before.
            let (client, relay_side) = tokio::io::duplex(1 << 16);
            let (pty, out_tx, _input) = session(1 << 16);
            drop(out_tx);
            let (_, got) = tokio::join!(
                run(relay_side, pty, Duration::from_secs(5)),
                everything_written(client)
            );
            assert_eq!(got, frame(pty_frame::EOF, &[]));
        }

        /// A writer that takes `accept` bytes, then stalls until `until`,
        /// and writes normally after that. A stand-in for a controller that
        /// stops reading part-way through a frame, and then has room again.
        struct Stalling {
            inner: tokio::io::DuplexStream,
            accept: usize,
            taken: usize,
            until: tokio::time::Instant,
        }

        impl tokio::io::AsyncRead for Stalling {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
            }
        }

        impl AsyncWrite for Stalling {
            fn poll_write(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                let this = &mut *self;
                let room = this.accept.saturating_sub(this.taken);
                let buf = if room > 0 {
                    &buf[..buf.len().min(room)]
                } else if tokio::time::Instant::now() < this.until {
                    let (waker, until) = (cx.waker().clone(), this.until);
                    tokio::spawn(async move {
                        tokio::time::sleep_until(until).await;
                        waker.wake();
                    });
                    return std::task::Poll::Pending;
                } else {
                    buf
                };
                let done = std::pin::Pin::new(&mut this.inner).poll_write(cx, buf);
                if let std::task::Poll::Ready(Ok(n)) = &done {
                    this.taken += n;
                }
                done
            }

            fn poll_flush(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::pin::Pin::new(&mut self.inner).poll_flush(cx)
            }

            fn poll_shutdown(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
            }
        }

        /// The relay writes `accept` bytes of a frame, stalls, and the input
        /// side ends the relay meanwhile. The writer has room again before the
        /// reason write's limit, so only the guard keeps the reason out.
        async fn what_follows_a_stalled_frame(
            accept: usize,
            output: Option<Vec<u8>>,
        ) -> (RelayEnd, Vec<u8>) {
            let (mut client, relay_side) = tokio::io::duplex(1 << 16);
            let stalled = Stalling {
                inner: relay_side,
                accept,
                taken: 0,
                until: tokio::time::Instant::now() + Duration::from_millis(600),
            };
            let (pty, out_tx, _input) = session(1 << 16);
            match output {
                Some(bytes) => out_tx.send(bytes).unwrap(),
                None => drop(out_tx),
            }
            let relay = tokio::spawn(async move {
                tokio::time::timeout(
                    Duration::from_secs(10),
                    relay_frames(
                        &FakeBackend::new(),
                        stalled,
                        pty,
                        Duration::from_secs(5),
                        None,
                    ),
                )
                .await
                .expect("the relay ended")
            });
            tokio::time::sleep(Duration::from_millis(150)).await;
            // The input side ends the relay while the output write is stalled.
            client.write_all(&frame(0x7f, &[1])).await.unwrap();
            let end = relay.await.unwrap();
            (end, everything_written(client).await)
        }

        /// Issue #74: a reason frame is never written into the middle of an
        /// output frame. The controller would read it as output bytes and the
        /// next header from the wrong place.
        #[tokio::test]
        async fn no_reason_frame_is_written_while_an_output_frame_is_half_written() {
            let (end, got) = what_follows_a_stalled_frame(20, Some(vec![b'o'; 4096])).await;
            assert_eq!(end, RelayEnd::ProtocolError);
            // The header and 15 bytes of a 4096-byte frame, and no reason.
            let mut want = vec![pty_frame::DATA, 0, 0, 16, 0];
            want.extend(vec![b'o'; 15]);
            assert_eq!(got, want);
        }

        /// Issue #74: the same for the empty `EOF` the PTY ending writes. A
        /// part-written header must not be followed by a reason frame.
        #[tokio::test]
        async fn no_reason_frame_follows_a_half_written_eof_header_when_the_pty_ends() {
            let (end, got) = what_follows_a_stalled_frame(3, None).await;
            assert_eq!(end, RelayEnd::ProtocolError);
            assert_eq!(got, vec![pty_frame::EOF, 0, 0]);
        }
    }
}
