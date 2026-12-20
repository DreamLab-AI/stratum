//! The fixed job profile, and its normalised, versioned form (`job/1`).
//!
//! [`build_spec`] and [`oneoff_spec`] are the only constructors of a
//! [`ContainerSpec`]: the profiles live here, in code, and no request
//! field can change them. For a job the controller supplies only the
//! lease, owner, generation, installation, image, limits, the job's fixed
//! environment and, through [`mount_workspace`], the owner's slot and its
//! mode. A one-off container ([`oneoff_spec`], profile `wipe/1`) takes
//! nothing from a request but the slot's name; the member directories it
//! may also mount come from the runner's own flags.
//!
//! [`expected`] turns a spec into the [`NormalisedProfile`] a correct
//! daemon should report, and [`normalise`] turns a daemon's inspect output
//! (`docker inspect` JSON, or the Engine API's inspect answer) into the same
//! shape. The identity check behind `container_identity_conflict` compares
//! the two, and so does E3b.13. A [`NormalisedProfile`] has no member for
//! the container's environment, so `Config.Env`, which carries the lease
//! secret, can never appear in one.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stratum_node_core::{DidNostr, ImageId, WorkspaceMode};
use stratum_work_wire::runner::{
    container_name, slot_container_name, CreateRequest, SlotRole, GATE_TARGET, LABEL_GENERATION,
    LABEL_INSTALLATION, LABEL_LEASE, LABEL_NODE, LABEL_OWNER, LABEL_PROFILE, LABEL_ROLE,
    LABEL_SLOT, PROFILE_VERSION, PROFILE_VERSION_EGRESS, PROFILE_VERSION_GATED,
    PROFILE_VERSION_GATED_EGRESS, ROLE_WORKSPACE, WIPE_PROFILE_VERSION, WIPE_REPORT_TARGET,
    WORKSPACE_PROFILE_VERSION, WORKSPACE_TARGET,
};

use crate::backend::{BindMount, BindOptions, ContainerSpec, SpecEnv};
use crate::start_gate::StartGate;
use crate::validate::Ceilings;
use crate::wipe::MemberDir;
use stratum_work_wire::lease::LeaseId;
use zeroize::Zeroizing;

/// The user every job runs as, overriding the image's own `User`.
pub const JOB_USER: &str = "65532:65532";
/// Where the lease directory is mounted, read-only, in the container.
pub const LEASE_DIR_TARGET: &str = "/run/stratum";
/// Where the scratch tmpfs is mounted.
pub const TMP_TARGET: &str = "/tmp";
/// The grace a stop gives between SIGTERM and SIGKILL.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// The standard mounts the runtime adds to every container (Docker's
/// default OCI specification). Listed in a profile's `runtime_mounts`,
/// never compared, so the host trial can match them against
/// `/proc/self/mountinfo` (E3b.16).
const RUNTIME_STANDARD_MOUNTS: [&str; 7] = [
    "/proc",
    "/dev",
    "/dev/pts",
    "/dev/mqueue",
    "/dev/shm",
    "/sys",
    "/sys/fs/cgroup",
];

/// The files the runtime generates and bind-mounts, keyed by the inspect
/// member that names their host path.
const GENERATED_FILES: [(&str, &str); 3] = [
    ("ResolvConfPath", "/etc/resolv.conf"),
    ("HostnamePath", "/etc/hostname"),
    ("HostsPath", "/etc/hosts"),
];

/// Builds the one container spec the runner will create for a validated
/// request. `lease_bridge` is the lease bridge directory as the tenant
/// daemon resolves it; the only host-sourced mount is its `<lease>/`
/// subdirectory, read-only, at `/run/stratum`.
///
/// Call it only after [`crate::validate::validate`] has accepted the
/// request: it converts the limits to the daemon's signed integers, which
/// validation has already bounded by the runner's ceilings.
pub fn build_spec(node: &DidNostr, lease_bridge: &str, request: &CreateRequest) -> ContainerSpec {
    let lease = request.lease.to_hex();
    let labels = BTreeMap::from([
        (LABEL_NODE.to_owned(), node.to_string()),
        (LABEL_OWNER.to_owned(), request.owner.to_hex()),
        (LABEL_GENERATION.to_owned(), request.generation.to_string()),
        (
            LABEL_INSTALLATION.to_owned(),
            request.installation.to_string(),
        ),
        (LABEL_LEASE.to_owned(), lease.clone()),
        (LABEL_PROFILE.to_owned(), PROFILE_VERSION.to_owned()),
    ]);
    let limits = request.limits;
    let memory = signed(limits.memory_bytes);
    ContainerSpec {
        name: container_name(node, &request.lease),
        image: request.image_id.clone(),
        labels,
        env: SpecEnv::new(request.env.to_env()),
        cmd: Vec::new(),
        entrypoint: Vec::new(),
        user: JOB_USER.to_owned(),
        readonly_rootfs: true,
        cap_drop: vec!["ALL".to_owned()],
        security_opt: vec!["no-new-privileges".to_owned()],
        network_mode: "none".to_owned(),
        ipc_mode: "private".to_owned(),
        pid_mode: String::new(),
        cgroupns_mode: "private".to_owned(),
        mounts: vec![BindMount {
            source: format!("{}/{lease}", lease_bridge.trim_end_matches('/')),
            target: LEASE_DIR_TARGET.to_owned(),
            read_only: true,
            options: BindOptions::Default,
        }],
        tmpfs: BTreeMap::from([(TMP_TARGET.to_owned(), tmpfs_options(limits.tmp_bytes))]),
        memory,
        memory_swap: memory,
        pids_limit: signed(limits.pids),
        nano_cpus: signed(stratum_node_core::MilliCpus::new(limits.cpus_milli).nano_cpus()),
        log_driver: "none".to_owned(),
        restart_policy: "no".to_owned(),
        extra_hosts: Vec::new(),
        nofile: None,
        cdi_devices: Vec::new(),
    }
}

/// Adds the egress mount to a job's spec (Step 4f, slice 3): one more
/// bind mount, `source` at `/run/stratum-egress`, read-only, and the profile
/// label `job/2`.
///
/// `source` is [`crate::egress_dir::EgressBridge::source_of`]: the runner's
/// own bridge and the lease identifier the request was validated to carry,
/// never a path from the request, and a directory the runner has just made
/// or checked. The container's network mode stays `none`.
pub fn mount_egress(spec: &mut ContainerSpec, source: &str) {
    spec.mounts.push(BindMount {
        source: source.to_owned(),
        target: stratum_work_wire::egress::JOB_EGRESS_DIR.to_owned(),
        read_only: true,
        options: BindOptions::Default,
    });
    spec.labels
        .insert(LABEL_PROFILE.to_owned(), PROFILE_VERSION_EGRESS.to_owned());
}

/// Holds a job behind the start gate (issue 129): the shim becomes the
/// container's entrypoint, the shim file and the lease's release directory
/// are mounted read-only, and the profile label moves to `job/3` (`job/4`
/// when the spec already carries the egress mount), so a container an older
/// runner left in `Created` fails the identity check and is never started
/// without the gate.
///
/// Call it last, after [`mount_egress`] and [`mount_workspace`]. The image's
/// own command is added by [`hold_command`] once the image has been read.
pub fn mount_gate(spec: &mut ContainerSpec, gate: &StartGate, lease: &LeaseId) {
    spec.mounts.extend(gate.mounts(lease));
    spec.entrypoint = vec![GATE_TARGET.to_owned()];
    let version =
        if spec.labels.get(LABEL_PROFILE).map(String::as_str) == Some(PROFILE_VERSION_EGRESS) {
            PROFILE_VERSION_GATED_EGRESS
        } else {
            PROFILE_VERSION_GATED
        };
    spec.labels
        .insert(LABEL_PROFILE.to_owned(), version.to_owned());
}

/// Gives a held job's spec the command the gate runs after release: the
/// image's own entrypoint followed by its command. Returns `false`, and
/// changes nothing, when the image names neither.
pub fn hold_command(spec: &mut ContainerSpec, entrypoint: &[String], cmd: &[String]) -> bool {
    if entrypoint.is_empty() && cmd.is_empty() {
        return false;
    }
    spec.cmd = entrypoint.iter().chain(cmd).cloned().collect();
    true
}

/// Whether a profile version is a held job's.
pub fn is_gated_version(version: &str) -> bool {
    version == PROFILE_VERSION_GATED || version == PROFILE_VERSION_GATED_EGRESS
}

/// Adds a workspace slot to a job's spec: one more bind mount,
/// `slot_source` at `/workspace`, read-only unless `mode` is
/// [`WorkspaceMode::Write`], and the label `org.stratum.slot`.
///
/// `slot_source` is the slot's directory as the tenant daemon resolves it
/// ([`crate::slots::SlotsConfig::slot_source`]). Call it only after the
/// slot's marker and filesystem have been checked for this job's owner and
/// generation: this function checks nothing.
pub fn mount_workspace(
    spec: &mut ContainerSpec,
    slot: &str,
    slot_source: &str,
    mode: WorkspaceMode,
) {
    spec.mounts.push(BindMount {
        source: slot_source.to_owned(),
        target: WORKSPACE_TARGET.to_owned(),
        read_only: mode != WorkspaceMode::Write,
        options: BindOptions::Default,
    });
    spec.labels.insert(LABEL_SLOT.to_owned(), slot.to_owned());
}

/// The memory of a one-off container: 256 MiB, with no swap.
const ONEOFF_MEMORY_BYTES: i64 = 256 * 1024 * 1024;
/// The process limit of a one-off container.
const ONEOFF_PIDS: i64 = 64;
/// The CPU limit of a one-off container: one CPU.
const ONEOFF_NANO_CPUS: i64 = 1_000_000_000;

/// The bind sources of a one-off container, as the tenant daemon resolves
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OneOffSources<'a> {
    /// The slot's directory ([`crate::slots::SlotsConfig::slot_source`]).
    pub slot: &'a str,
    /// The slot's report file
    /// ([`crate::slots::SlotsConfig::report_source`]).
    pub report: &'a str,
    /// The slot's member directories to act on as well, each with its
    /// host path ([`crate::service::WorkspaceExtras::member_dirs`]). Empty
    /// for a runner configured with none, and for a check that concerns
    /// the slot alone.
    pub member_dirs: &'a [(MemberDir, String)],
}

/// Builds the spec of a wipe or check container on one slot (profile
/// `wipe/1`).
///
/// It runs `image` (the runner's own) with the command `wipe-slot` or
/// `check-slot`, as the job user, with the job profile's confinement:
/// read-only root, every capability dropped, `no-new-privileges`, no
/// network, private namespaces, logging off, no restart. Its only mounts
/// are the slot at `/workspace`, the report file at
/// `/run/stratum-wipe/report.json` and, for each of `sources.member_dirs`,
/// that directory at its [`MemberDir::target`]. The report file is
/// read-write for both roles. The slot and the member directories are
/// read-write for a wipe and read-only for a check, which only reads: a
/// check can then change nothing in them, whatever its code does. With
/// member directories the command gains `--member-dirs <names>`, so the
/// container acts on exactly the directories mounted and must report on
/// each; with none, the spec is the one a runner without them has always
/// made. It carries the node,
/// role, slot and profile labels and no owner, generation, installation or
/// lease label, so no owner stop, list or reconcile acts on it.
///
/// The limits (1 CPU, 256 MiB, 64 processes) are hygiene, not a boundary:
/// the code is the runner's own and the container holds no secret.
pub fn oneoff_spec(
    node: &DidNostr,
    role: SlotRole,
    slot: &str,
    image: &ImageId,
    sources: OneOffSources<'_>,
) -> ContainerSpec {
    let command = match role {
        SlotRole::Check => "check-slot",
        // `SlotRole` is another crate's open enum; every role that is not
        // the read-only check is the wipe.
        _ => "wipe-slot",
    };
    let labels = BTreeMap::from([
        (LABEL_NODE.to_owned(), node.to_string()),
        (LABEL_ROLE.to_owned(), role.as_str().to_owned()),
        (LABEL_SLOT.to_owned(), slot.to_owned()),
        (LABEL_PROFILE.to_owned(), WIPE_PROFILE_VERSION.to_owned()),
    ]);
    let read_only = role == SlotRole::Check;
    let mut cmd = vec![command.to_owned()];
    let mut mounts = vec![
        BindMount {
            source: sources.slot.to_owned(),
            target: WORKSPACE_TARGET.to_owned(),
            read_only,
            options: BindOptions::Default,
        },
        BindMount {
            source: sources.report.to_owned(),
            target: WIPE_REPORT_TARGET.to_owned(),
            read_only: false,
            options: BindOptions::Default,
        },
    ];
    if !sources.member_dirs.is_empty() {
        let names: Vec<&str> = sources
            .member_dirs
            .iter()
            .map(|(dir, _)| dir.name())
            .collect();
        cmd.extend(["--member-dirs".to_owned(), names.join(",")]);
        mounts.extend(sources.member_dirs.iter().map(|(dir, source)| BindMount {
            source: source.clone(),
            target: dir.target().to_owned(),
            read_only,
            options: BindOptions::Default,
        }));
    }
    ContainerSpec {
        entrypoint: Vec::new(),
        name: slot_container_name(node, role, slot),
        image: image.clone(),
        labels,
        env: SpecEnv::default(),
        cmd,
        user: JOB_USER.to_owned(),
        readonly_rootfs: true,
        cap_drop: vec!["ALL".to_owned()],
        security_opt: vec!["no-new-privileges".to_owned()],
        network_mode: "none".to_owned(),
        ipc_mode: "private".to_owned(),
        pid_mode: String::new(),
        cgroupns_mode: "private".to_owned(),
        mounts,
        tmpfs: BTreeMap::new(),
        memory: ONEOFF_MEMORY_BYTES,
        memory_swap: ONEOFF_MEMORY_BYTES,
        pids_limit: ONEOFF_PIDS,
        nano_cpus: ONEOFF_NANO_CPUS,
        log_driver: "none".to_owned(),
        restart_policy: "no".to_owned(),
        extra_hosts: Vec::new(),
        nofile: None,
        cdi_devices: Vec::new(),
    }
}

/// Deterministic container name of a member's persistent workspace worker:
/// `stratum-<node tag>-ws-<owner16>-g<generation>`.
pub fn workspace_container_name(node: &DidNostr, owner: &DidNostr, generation: u64) -> String {
    let node_hex = node.to_hex();
    let owner_hex = owner.to_hex();
    format!(
        "stratum-{}-ws-{}-g{generation}",
        &node_hex[..16],
        &owner_hex[..16]
    )
}

/// Default interactive workspace worker sizes (each clamped to the runner's
/// own configured ceilings): 4 CPUs, 4 GiB memory (no swap), 512 processes,
/// 512 MiB `/tmp`, 16 MiB `/run/tmux`, 128 MiB `/home/stratum`, and the
/// daemon's default open-file limit.
const WORKSPACE_DEFAULT_CPUS_MILLI: u32 = 4_000;
const WORKSPACE_DEFAULT_MEMORY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const WORKSPACE_DEFAULT_PIDS: u64 = 512;
const WORKSPACE_DEFAULT_TMP_BYTES: u64 = 512 * 1024 * 1024;
const WORKSPACE_TMUX_TMPFS_BYTES: u64 = 16 * 1024 * 1024;
const WORKSPACE_HOME_TMPFS_BYTES: u64 = 128 * 1024 * 1024;

/// Where the sidecar socket directory, the skill store and the cache
/// directory appear inside a workspace worker.
pub const WORKSPACE_SIDECARS_TARGET: &str = "/run/sidecars";
/// See [`WORKSPACE_SIDECARS_TARGET`].
pub const WORKSPACE_SKILLS_TARGET: &str = "/run/skills";
/// Where a member's model gateway directory appears inside that member's
/// workspace worker; the socket in it is `gateway.sock`.
pub const WORKSPACE_GATEWAY_TARGET: &str = "/run/gateway";
/// Claude Code's managed-policy path, which every session and subagent
/// loads and a member cannot exclude: where the floor file appears in a
/// workspace worker.
pub const WORKSPACE_FLOOR_POLICY_TARGET: &str = "/etc/claude-code/CLAUDE.md";
/// A harness-neutral path for the same floor file, which other harnesses'
/// projected instructions can point at.
pub const WORKSPACE_FLOOR_TARGET: &str = "/etc/stratum/floor.md";
/// See [`WORKSPACE_SIDECARS_TARGET`].
pub const WORKSPACE_CACHE_TARGET: &str = "/cache";
/// Where a slot's credential directory appears inside a workspace worker:
/// over the slot's own `.stratum-auth`, so the attach script's paths stay
/// the same while the files live outside the slot that jobs can mount.
pub const WORKSPACE_AUTH_TARGET: &str = "/workspace/.stratum-auth";
/// Where a slot's member skill store appears inside a workspace worker:
/// the writable store `stratum-skills add` fills, layered under the
/// reviewed one at [`WORKSPACE_SKILLS_TARGET`]. Outside `/workspace`, so a
/// job granted the slot never sees it.
pub const WORKSPACE_MEMBER_SKILLS_TARGET: &str = "/var/lib/stratum-skills-member";
/// The variable `stratum-skills` reads the member store's path from, set
/// in a workspace worker that has one.
pub const MEMBER_SKILLS_ENV: &str = "STRATUM_SKILLS_MEMBER_STORE";

/// Where a member directory appears inside its slot's workspace worker:
/// the path its member knew it by. An entry a wipe could not remove from
/// one is named to the caller under this path, which no entry of the slot
/// itself can be taken for (a slot's entries are named relative to its
/// root, without a leading `/`).
pub const fn member_dir_worker_target(dir: MemberDir) -> &'static str {
    match dir {
        MemberDir::Auth => WORKSPACE_AUTH_TARGET,
        MemberDir::Cache => WORKSPACE_CACHE_TARGET,
        MemberDir::MemberSkills => WORKSPACE_MEMBER_SKILLS_TARGET,
    }
}

/// A workspace worker's sizes before the runner's ceilings clamp them. The
/// default is the `workspace/1` contract's; a node that runs heavier
/// interactive work (a single-operator workstation) raises them with the
/// runner's `--workspace-*` flags, and the runner's own `--max-*` ceilings
/// still bound every value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSizing {
    /// CPUs, millicpus.
    pub cpus_milli: u32,
    /// Memory, bytes (no swap).
    pub memory_bytes: u64,
    /// Processes.
    pub pids: u64,
    /// `/tmp` tmpfs, bytes.
    pub tmp_bytes: u64,
    /// `/home/stratum` tmpfs, bytes (not clamped: it is the harness home,
    /// and counts against the memory limit like any tmpfs).
    pub home_bytes: u64,
    /// Open-file limit (soft and hard); `None` keeps the daemon's.
    pub nofile: Option<u64>,
}

impl Default for WorkspaceSizing {
    fn default() -> Self {
        Self {
            cpus_milli: WORKSPACE_DEFAULT_CPUS_MILLI,
            memory_bytes: WORKSPACE_DEFAULT_MEMORY_BYTES,
            pids: WORKSPACE_DEFAULT_PIDS,
            tmp_bytes: WORKSPACE_DEFAULT_TMP_BYTES,
            home_bytes: WORKSPACE_HOME_TMPFS_BYTES,
            nofile: None,
        }
    }
}

/// Optional host-prepared Unix sockets bind-mounted read-only into a `workspace/1`
/// container while keeping `network_mode: none`.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceSockets {
    /// Host path to the allowlisting `stratum-egress-proxy` Unix socket
    /// (mounted at `/run/egress/egress.sock`).
    pub egress_socket: Option<String>,
    /// Host path to this owner's per-tenant memory MCP Unix socket
    /// (mounted at `/run/memory/memory.sock`).
    pub memory_socket: Option<String>,
    /// Host path to this owner's model gateway Unix socket (mounted at
    /// [`WORKSPACE_GATEWAY_TARGET`]`/gateway.sock`). The socket is the
    /// owner's identity to the gateway, so it is this owner's alone.
    pub gateway_socket: Option<String>,
    /// Host path to the read-only federated hardware telemetry directory
    /// (mounted read-only at `/run/telemetry`).
    pub telemetry_dir: Option<String>,
    /// Host directory of sidecar relay sockets, one `<name>-<port>.sock`
    /// per sidecar port (mounted at `/run/sidecars`; the directory, not the
    /// files, so a relay restart that re-binds a socket stays visible).
    pub sidecar_dir: Option<String>,
    /// Host path to the node's content-addressed skill store (mounted
    /// read-only at `/run/skills`).
    pub skills_dir: Option<String>,
    /// This owner’s private directory of pod sockets, mounted read-only at /run/member-apps.
    pub member_apps_dir: Option<String>,
    /// Host path to the node's floor instruction file (mounted read-only at
    /// [`WORKSPACE_FLOOR_POLICY_TARGET`] and [`WORKSPACE_FLOOR_TARGET`]).
    pub floor_file: Option<String>,
    /// Host path to this slot's cache directory (mounted read-write at
    /// `/cache`), for toolchain caches and build output kept out of the
    /// fixed-size workspace slot.
    pub cache_source: Option<String>,
    /// Host path to this slot's credential directory (mounted read-write at
    /// [`WORKSPACE_AUTH_TARGET`]). Kept outside the slot because a job
    /// granted the slot runs as the same user as the worker: with this set,
    /// harness logins and the secrets file never enter the slot a job sees.
    pub auth_source: Option<String>,
    /// Host path to this slot's member skill store (mounted read-write at
    /// [`WORKSPACE_MEMBER_SKILLS_TARGET`], which [`MEMBER_SKILLS_ENV`] then
    /// names in the worker's environment). Member-written and unreviewed;
    /// the reviewed store beside it stays read-only.
    pub member_skills_source: Option<String>,
    /// `name:ip` entries for the container's `/etc/hosts`: each sidecar's
    /// name on its own loopback address, where the in-container bridge
    /// listens.
    pub extra_hosts: Vec<String>,
    /// CDI device names ([`crate::cdi`]) every workspace worker is given;
    /// empty, the default, gives none. Set only by the operator's
    /// `--workspace-gpu`.
    pub cdi_devices: Vec<String>,
    /// This owner's project mounts from the operator's file
    /// ([`crate::projects::ProjectMounts::bind_mounts`]), appended after
    /// every other mount. Empty for an owner with none.
    pub project_mounts: Vec<BindMount>,
}

/// Builds the hardened `workspace/1` container specification for a member's
/// persistent interactive workspace worker (Step 4b).
///
/// The container runs as `65532:65532` with a read-only root filesystem,
/// every capability dropped, `no-new-privileges`, `network_mode: none`,
/// private IPC/PID/cgroup namespaces, logging off, no restart policy,
/// writable tmpfs mounts for `/tmp`, `/run/tmux` and `/home/stratum`, and
/// only this owner's assigned workspace slot mounted read-write at
/// `/workspace`. Its idle PID 1 traps `SIGTERM`/`SIGINT` so suspension stops
/// the worker immediately without waiting for the 10 s stop grace.
#[expect(
    clippy::too_many_arguments,
    reason = "every workspace spec field is explicit"
)]
pub fn workspace_spec(
    node: &DidNostr,
    owner: &DidNostr,
    generation: u64,
    slot: &str,
    slot_source: &str,
    image: &ImageId,
    ceilings: &Ceilings,
    sockets: &WorkspaceSockets,
    sizing: &WorkspaceSizing,
) -> ContainerSpec {
    let cpus_milli = ceilings.cpus_milli.min(sizing.cpus_milli);
    let nano_cpus = signed(u64::from(cpus_milli).saturating_mul(1_000_000));
    let memory = signed(ceilings.memory_bytes.min(sizing.memory_bytes));
    let pids_limit = signed(ceilings.pids.min(sizing.pids));
    let tmp_bytes = ceilings.tmp_bytes.min(sizing.tmp_bytes);
    let home_bytes = sizing.home_bytes;

    let labels = BTreeMap::from([
        (LABEL_NODE.to_owned(), node.to_string()),
        (LABEL_OWNER.to_owned(), owner.to_hex()),
        (LABEL_GENERATION.to_owned(), generation.to_string()),
        (LABEL_SLOT.to_owned(), slot.to_owned()),
        (LABEL_ROLE.to_owned(), ROLE_WORKSPACE.to_owned()),
        (
            LABEL_PROFILE.to_owned(),
            WORKSPACE_PROFILE_VERSION.to_owned(),
        ),
    ]);
    let tmpfs = BTreeMap::from([
        (
            "/tmp".to_owned(),
            format!("size={tmp_bytes},nosuid,nodev,uid=65532,gid=65532,mode=0700"),
        ),
        (
            "/run/tmux".to_owned(),
            format!("size={WORKSPACE_TMUX_TMPFS_BYTES},noexec,nosuid,nodev,uid=65532,gid=65532,mode=0700"),
        ),
        (
            "/home/stratum".to_owned(),
            format!("size={home_bytes},nosuid,nodev,uid=65532,gid=65532,mode=0700"),
        ),
    ]);
    let mounts = workspace_mounts(slot_source, sockets);
    ContainerSpec {
        entrypoint: Vec::new(),
        name: workspace_container_name(node, owner, generation),
        image: image.clone(),
        labels,
        env: workspace_env(sockets),
        cmd: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "trap 'exit 0' TERM INT; while :; do sleep 3600 & wait $!; done".to_owned(),
        ],
        user: JOB_USER.to_owned(),
        readonly_rootfs: true,
        cap_drop: vec!["ALL".to_owned()],
        security_opt: vec!["no-new-privileges".to_owned()],
        network_mode: "none".to_owned(),
        ipc_mode: "private".to_owned(),
        pid_mode: String::new(),
        cgroupns_mode: "private".to_owned(),
        mounts,
        tmpfs,
        memory,
        memory_swap: memory,
        pids_limit,
        nano_cpus,
        log_driver: "none".to_owned(),
        restart_policy: "no".to_owned(),
        extra_hosts: sockets.extra_hosts.clone(),
        nofile: sizing.nofile.map(signed),
        cdi_devices: sockets.cdi_devices.clone(),
    }
}

/// A workspace worker's environment: empty, or the member skill store's
/// path inside the worker when that store is mounted. Every `exec` into the
/// worker inherits it, so the attach script, its tmux panes and the
/// `stratum-skills serve` each harness starts all read the same store.
fn workspace_env(sockets: &WorkspaceSockets) -> SpecEnv {
    if sockets.member_skills_source.is_none() {
        return SpecEnv::default();
    }
    SpecEnv::new(vec![Zeroizing::new(format!(
        "{MEMBER_SKILLS_ENV}={WORKSPACE_MEMBER_SKILLS_TARGET}"
    ))])
}

/// The slot, then each optional host-prepared mount a workspace worker gets.
fn workspace_mounts(slot_source: &str, sockets: &WorkspaceSockets) -> Vec<BindMount> {
    let mut mounts = vec![BindMount {
        source: slot_source.to_owned(),
        target: WORKSPACE_TARGET.to_owned(),
        read_only: false,
        options: BindOptions::Default,
    }];
    // A read-only directory bind permits Unix socket connections and lets
    // workers see a fresh listener after a host restart. The workspace must
    // never replace or chmod the host's endpoints, even when it owns them.
    for (socket, dir, file) in [
        (
            &sockets.egress_socket,
            "/run/egress",
            "/run/egress/egress.sock",
        ),
        (
            &sockets.memory_socket,
            "/run/memory",
            "/run/memory/memory.sock",
        ),
        (
            &sockets.gateway_socket,
            WORKSPACE_GATEWAY_TARGET,
            "/run/gateway/gateway.sock",
        ),
    ] {
        if let Some(path) = socket {
            let (source, target) = socket_dir_mount(path, dir, file);
            mounts.push(BindMount {
                source,
                target,
                read_only: true,
                options: BindOptions::Default,
            });
        }
    }
    for (dir, target) in [
        (&sockets.telemetry_dir, "/run/telemetry"),
        (&sockets.sidecar_dir, WORKSPACE_SIDECARS_TARGET),
        (&sockets.member_apps_dir, "/run/member-apps"),
        (&sockets.skills_dir, WORKSPACE_SKILLS_TARGET),
    ] {
        if let Some(source) = dir {
            mounts.push(BindMount {
                source: source.clone(),
                target: target.to_owned(),
                read_only: true,
                options: BindOptions::Default,
            });
        }
    }
    if let Some(ref file) = sockets.floor_file {
        for target in [WORKSPACE_FLOOR_POLICY_TARGET, WORKSPACE_FLOOR_TARGET] {
            mounts.push(BindMount {
                source: file.clone(),
                target: target.to_owned(),
                read_only: true,
                options: BindOptions::Default,
            });
        }
    }
    if let Some(ref dir) = sockets.cache_source {
        mounts.push(BindMount {
            source: dir.clone(),
            target: WORKSPACE_CACHE_TARGET.to_owned(),
            read_only: false,
            options: BindOptions::Default,
        });
    }
    // After the slot's own mount, which it sits inside.
    if let Some(ref dir) = sockets.auth_source {
        mounts.push(BindMount {
            source: dir.clone(),
            target: WORKSPACE_AUTH_TARGET.to_owned(),
            read_only: false,
            options: BindOptions::Default,
        });
    }
    if let Some(ref dir) = sockets.member_skills_source {
        mounts.push(BindMount {
            source: dir.clone(),
            target: WORKSPACE_MEMBER_SKILLS_TARGET.to_owned(),
            read_only: false,
            options: BindOptions::Default,
        });
    }
    // Last, so that none sits beneath a fixed mount: the file's checks keep
    // every destination clear of the fixed targets.
    mounts.extend(sockets.project_mounts.iter().cloned());
    mounts
}

/// Resolves a host Unix socket path (e.g. `/var/lib/stratum-egress/egress.sock`)
/// to its parent directory mount so host-side service restarts that unlink and
/// re-bind the socket inode remain visible inside long-lived containers.
fn socket_dir_mount(socket_path: &str, dir_target: &str, file_target: &str) -> (String, String) {
    match std::path::Path::new(socket_path).parent() {
        Some(parent) if !parent.as_os_str().is_empty() && parent != std::path::Path::new("/") => {
            (parent.to_string_lossy().into_owned(), dir_target.to_owned())
        }
        _ => (socket_path.to_owned(), file_target.to_owned()),
    }
}

/// The `/tmp` tmpfs options for a scratch size.
fn tmpfs_options(tmp_bytes: u64) -> String {
    format!("size={tmp_bytes},noexec,nosuid,nodev")
}

/// A limit as the daemon's signed integer. Validation keeps every limit
/// at or below a ceiling far below `i64::MAX`; saturation is never reached
/// for a validated request.
fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// One mount in a normalised profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProfileMount {
    /// The mount type: `bind`, `volume`, `tmpfs`, …
    pub kind: String,
    /// The source as the daemon reports it (a host path for `bind`).
    pub source: String,
    /// The path in the container.
    pub target: String,
    /// Whether it is read-only.
    pub read_only: bool,
    /// `BindOptions.Propagation` as asked, empty for the daemon's default
    /// (none given, or `rprivate`). Only `mounts` carries it: the top-level
    /// `Mounts` reports a propagation for every bind, which is not compared.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub propagation: String,
    /// `BindOptions.NonRecursive` as asked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_recursive: bool,
}

/// One `HostConfig.DeviceRequests` entry, as compared. The device IDs and
/// each capability list are sorted; a missing list or map reads empty and a
/// missing count reads 0.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProfileDeviceRequest {
    /// `Driver`; `cdi` for the only request the runner ever sends.
    pub driver: String,
    /// `Count`.
    pub count: i64,
    /// `DeviceIDs`, sorted.
    pub device_ids: Vec<String>,
    /// `Capabilities`, each inner list sorted.
    pub capabilities: Vec<Vec<String>>,
    /// `Options`.
    pub options: BTreeMap<String, String>,
}

/// The device requests a correct daemon reports for a container made from
/// `spec`: none, or one `cdi` request naming exactly its CDI devices.
pub fn expected_device_requests(spec: &ContainerSpec) -> Vec<ProfileDeviceRequest> {
    if spec.cdi_devices.is_empty() {
        return Vec::new();
    }
    vec![ProfileDeviceRequest {
        driver: crate::cdi::CDI_DRIVER.to_owned(),
        count: 0,
        device_ids: sorted(spec.cdi_devices.clone()),
        capabilities: Vec::new(),
        options: BTreeMap::new(),
    }]
}

/// `HostConfig.DeviceRequests` as compared ([`ProfileDeviceRequest`]),
/// sorted.
fn device_requests_of(value: &Value) -> Vec<ProfileDeviceRequest> {
    sorted(
        array(value)
            .iter()
            .map(|request| ProfileDeviceRequest {
                driver: text(&request["Driver"]),
                count: number(&request["Count"]),
                device_ids: sorted(strings(&request["DeviceIDs"])),
                capabilities: array(&request["Capabilities"])
                    .iter()
                    .map(|set| sorted(strings(set)))
                    .collect(),
                options: string_map(&request["Options"]),
            })
            .collect(),
    )
}

/// For `skip_serializing_if`: a member that is `false` is left out, so a
/// profile without project mounts serialises as it always has.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_false(value: &bool) -> bool {
    !*value
}

/// A mount the runtime adds by itself. Listed, never compared.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RuntimeMount {
    /// The path in the container.
    pub target: String,
    /// `runtime` (a standard mount of the OCI specification), `generated`
    /// (a file the runtime writes, such as `/etc/hosts`) or `tmpfs` (the
    /// scratch space, compared through `tmpfs` instead).
    pub kind: String,
}

/// A container's profile in one comparable shape, version `job/1`.
///
/// It holds the members E3b.13 lists. `runtime_mounts` is listed
/// separately and is not part of [`NormalisedProfile::differences`], and
/// nor is `nofile`, which only the workspace reuse check reads; every other
/// member is compared. It has no member for the environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalisedProfile {
    /// The profile version, `job/1`.
    pub version: String,
    /// The image ID.
    pub image: String,
    /// `Config.User`.
    pub user: String,
    /// `HostConfig.ReadonlyRootfs`.
    pub readonly_rootfs: bool,
    /// `HostConfig.CapAdd`, upper case without `CAP_`, sorted.
    pub cap_add: Vec<String>,
    /// `HostConfig.CapDrop`, upper case without `CAP_`, sorted.
    pub cap_drop: Vec<String>,
    /// `HostConfig.SecurityOpt`, sorted.
    pub security_opt: Vec<String>,
    /// `HostConfig.Privileged`.
    pub privileged: bool,
    /// `HostConfig.Devices`, as `host:container`; always empty.
    pub devices: Vec<String>,
    /// `HostConfig.DeviceRequests`: empty, or for a workspace worker on a
    /// runner given `--workspace-gpu`, one `cdi` request naming exactly
    /// those devices. A container holding any other request (another
    /// driver, a count, capabilities, a device not configured) differs.
    #[serde(default)]
    pub device_requests: Vec<ProfileDeviceRequest>,
    /// `HostConfig.NetworkMode`.
    pub network_mode: String,
    /// `HostConfig.PidMode`; an empty value reads `private`.
    pub pid_mode: String,
    /// `HostConfig.IpcMode`.
    pub ipc_mode: String,
    /// `HostConfig.CgroupnsMode`.
    pub cgroupns_mode: String,
    /// `HostConfig.Mounts`: what was asked.
    pub mounts: Vec<ProfileMount>,
    /// The top-level `Mounts`: what the daemon made. The scratch tmpfs, if
    /// listed there, moves to `runtime_mounts`.
    pub effective_mounts: Vec<ProfileMount>,
    /// `HostConfig.Binds`; must be empty.
    pub binds: Vec<String>,
    /// `HostConfig.StorageOpt`; must be empty.
    pub storage_opt: BTreeMap<String, String>,
    /// `HostConfig.Tmpfs`.
    pub tmpfs: BTreeMap<String, String>,
    /// `HostConfig.Memory`.
    pub memory: i64,
    /// `HostConfig.MemorySwap`.
    pub memory_swap: i64,
    /// `HostConfig.PidsLimit`.
    pub pids_limit: i64,
    /// `HostConfig.NanoCpus`.
    pub nano_cpus: i64,
    /// `HostConfig.LogConfig.Type`.
    pub log_driver: String,
    /// `HostConfig.RestartPolicy.Name`; an empty value reads `no`.
    pub restart_policy: String,
    /// The runtime's own mounts, listed and not compared.
    pub runtime_mounts: Vec<RuntimeMount>,
    /// `HostConfig.Ulimits` entry named `nofile`, as `(soft, hard)`; `None`
    /// when the container was made without one.
    ///
    /// It is read for the workspace reuse check
    /// ([`nofile_differs`]) and is deliberately not a member of
    /// [`NormalisedProfile::differences`]: a job profile sends no limit, and
    /// a daemon's own default limits must not make a job's identity check
    /// fail.
    #[serde(default)]
    pub nofile: Option<(i64, i64)>,
}

impl NormalisedProfile {
    /// The names of the members that differ from `other`, ignoring
    /// `runtime_mounts` and `nofile`. Empty when the profiles match.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_runner::profile::normalise;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let a = normalise(&serde_json::json!({"HostConfig": {"Memory": 1}}))?;
    /// let b = normalise(&serde_json::json!({"HostConfig": {"Memory": 2}}))?;
    /// assert_eq!(a.differences(&b), vec!["memory"]);
    /// # Ok(())
    /// # }
    /// ```
    pub fn differences(&self, other: &Self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut check = |name: &'static str, same: bool| {
            if !same {
                out.push(name);
            }
        };
        check("version", self.version == other.version);
        check("image", self.image == other.image);
        check("user", self.user == other.user);
        check(
            "readonly_rootfs",
            self.readonly_rootfs == other.readonly_rootfs,
        );
        check("cap_add", self.cap_add == other.cap_add);
        check("cap_drop", self.cap_drop == other.cap_drop);
        check("security_opt", self.security_opt == other.security_opt);
        check("privileged", self.privileged == other.privileged);
        check("devices", self.devices == other.devices);
        check(
            "device_requests",
            self.device_requests == other.device_requests,
        );
        check("network_mode", self.network_mode == other.network_mode);
        check("pid_mode", self.pid_mode == other.pid_mode);
        check("ipc_mode", self.ipc_mode == other.ipc_mode);
        check("cgroupns_mode", self.cgroupns_mode == other.cgroupns_mode);
        check("mounts", self.mounts == other.mounts);
        check(
            "effective_mounts",
            self.effective_mounts == other.effective_mounts,
        );
        check("binds", self.binds == other.binds);
        check("storage_opt", self.storage_opt == other.storage_opt);
        check("tmpfs", self.tmpfs == other.tmpfs);
        check("memory", self.memory == other.memory);
        check("memory_swap", self.memory_swap == other.memory_swap);
        check("pids_limit", self.pids_limit == other.pids_limit);
        check("nano_cpus", self.nano_cpus == other.nano_cpus);
        check("log_driver", self.log_driver == other.log_driver);
        check(
            "restart_policy",
            self.restart_policy == other.restart_policy,
        );
        out
    }
}

/// How a correct daemon echoes `mount` in `HostConfig.Mounts`.
fn profile_mount(mount: &BindMount) -> ProfileMount {
    let (propagation, non_recursive) = match mount.options {
        BindOptions::Default => (String::new(), false),
        BindOptions::PrivateNonRecursive => ("private".to_owned(), true),
    };
    ProfileMount {
        kind: "bind".to_owned(),
        source: mount.source.clone(),
        target: mount.target.clone(),
        read_only: mount.read_only,
        propagation,
        non_recursive,
    }
}

/// How a running worker's project binds differ from the binds the current
/// file grants its owner, by destination ([`project_bind_changes`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectBindChanges {
    /// Destinations where the worker holds a bind the file no longer
    /// grants it: the entry is gone, names another source or other options,
    /// or is read-only where the worker's bind is writable.
    pub revoked: Vec<String>,
    /// Destinations the file grants that the worker does not hold yet: a
    /// new entry, or one made writable where the worker's bind is
    /// read-only. The worker predates them; it has them once it is started
    /// again.
    pub added: Vec<String>,
}

impl ProjectBindChanges {
    /// Whether the worker's project binds match the file.
    pub fn is_empty(&self) -> bool {
        self.revoked.is_empty() && self.added.is_empty()
    }
}

/// Compares a running worker's project binds (`found`) with the binds the
/// current file grants its owner (`granted`), and sorts each destination
/// that differs into [`ProjectBindChanges::revoked`] or
/// [`ProjectBindChanges::added`], each once; both are empty when they
/// match.
///
/// A project bind is any mount with bind options: only project mounts
/// carry them (PM13). Unlike [`bind_mount_differences`], this needs no
/// slot or fixed mount, so the runner can apply it at start to every
/// worker, whatever its slot's state (PM25).
pub fn project_bind_changes(
    found: &NormalisedProfile,
    granted: &[BindMount],
) -> ProjectBindChanges {
    let wanted: Vec<ProfileMount> = granted.iter().map(profile_mount).collect();
    let carried: Vec<&ProfileMount> = found
        .mounts
        .iter()
        .filter(|mount| mount.non_recursive || !mount.propagation.is_empty())
        .collect();
    let mut changes = ProjectBindChanges::default();
    for mount in carried.iter().filter(|mount| !wanted.contains(mount)) {
        // The same bind made writable widens the grant: nothing the worker
        // holds is taken away.
        let widened = mount.read_only
            && wanted.contains(&ProfileMount {
                read_only: false,
                ..(*mount).clone()
            });
        if widened {
            changes.added.push(mount.target.clone());
        } else {
            changes.revoked.push(mount.target.clone());
        }
    }
    for mount in wanted.iter().filter(|mount| !carried.contains(mount)) {
        // A destination the worker already binds was judged above.
        if !carried.iter().any(|held| held.target == mount.target) {
            changes.added.push(mount.target.clone());
        }
    }
    for targets in [&mut changes.revoked, &mut changes.added] {
        targets.sort();
        targets.dedup();
    }
    changes
}

/// The profile a correct daemon reports for a container created from
/// `spec`. The version is the label the spec carries.
pub fn expected(spec: &ContainerSpec) -> NormalisedProfile {
    let mounts: Vec<ProfileMount> = sorted(spec.mounts.iter().map(profile_mount).collect());
    // What the daemon made carries no bind options (see `made_mounts`).
    let effective_mounts = mounts
        .iter()
        .map(|mount| ProfileMount {
            propagation: String::new(),
            non_recursive: false,
            ..mount.clone()
        })
        .collect();
    NormalisedProfile {
        version: spec.labels.get(LABEL_PROFILE).cloned().unwrap_or_default(),
        image: spec.image.as_str().to_owned(),
        user: spec.user.clone(),
        readonly_rootfs: spec.readonly_rootfs,
        cap_add: Vec::new(),
        cap_drop: sorted(spec.cap_drop.iter().map(|cap| capability(cap)).collect()),
        security_opt: sorted(
            spec.security_opt
                .iter()
                .map(|opt| security_option(opt))
                .collect(),
        ),
        privileged: false,
        devices: Vec::new(),
        device_requests: expected_device_requests(spec),
        network_mode: spec.network_mode.clone(),
        pid_mode: namespace_mode(&spec.pid_mode),
        ipc_mode: spec.ipc_mode.clone(),
        cgroupns_mode: spec.cgroupns_mode.clone(),
        effective_mounts,
        mounts,
        binds: Vec::new(),
        storage_opt: BTreeMap::new(),
        tmpfs: spec.tmpfs.clone(),
        memory: spec.memory,
        memory_swap: spec.memory_swap,
        pids_limit: spec.pids_limit,
        nano_cpus: spec.nano_cpus,
        log_driver: spec.log_driver.clone(),
        restart_policy: restart_name(&spec.restart_policy),
        runtime_mounts: standard_runtime_mounts(),
        nofile: spec.nofile.map(|n| (n, n)),
    }
}

/// Whether a worker's `HostConfig.Tmpfs` (`found`) differs from the tmpfs
/// mounts a spec asks for (`wanted`): another target, or another option at
/// a target. Options are compared as a set, so their order never matters,
/// and `size=` as bytes, so `size=1m` and `size=1048576` are the same size.
/// A worker made by the same configuration compares equal whatever order
/// the daemon reports the options in.
pub fn tmpfs_differs(found: &BTreeMap<String, String>, wanted: &BTreeMap<String, String>) -> bool {
    fn normal(
        map: &BTreeMap<String, String>,
    ) -> BTreeMap<&str, std::collections::BTreeSet<String>> {
        map.iter()
            .map(|(target, options)| {
                let set = options
                    .split(',')
                    .filter(|option| !option.is_empty())
                    .map(|option| match option.split_once('=') {
                        Some(("size", value)) => {
                            format!(
                                "size={}",
                                size_bytes(value).unwrap_or_else(|| value.to_owned())
                            )
                        }
                        _ => option.to_owned(),
                    })
                    .collect();
                (target.as_str(), set)
            })
            .collect()
    }
    normal(found) != normal(wanted)
}

/// A tmpfs `size=` value in bytes: a number with an optional `k`, `m`,
/// `g` or `t` (case-insensitive, powers of 1024) suffix. A value with a
/// `%` or anything else unparsed is `None`.
fn size_bytes(value: &str) -> Option<String> {
    let (digits, shift) = match value.chars().last()?.to_ascii_lowercase() {
        'k' => (&value[..value.len() - 1], 10),
        'm' => (&value[..value.len() - 1], 20),
        'g' => (&value[..value.len() - 1], 30),
        't' => (&value[..value.len() - 1], 40),
        _ => (value, 0),
    };
    let number: u64 = digits.parse().ok()?;
    number
        .checked_mul(1u64 << shift)
        .map(|bytes| bytes.to_string())
}

/// Whether a worker's `nofile` limit differs from the one a spec asks for.
/// A spec that asks for none (`None`) leaves the daemon's own limit, which
/// is not compared: a worker made before the operator set one is not
/// recreated by an unchanged configuration.
pub fn nofile_differs(found: &NormalisedProfile, spec: &ContainerSpec) -> bool {
    spec.nofile
        .is_some_and(|wanted| found.nofile != Some((wanted, wanted)))
}

/// The targets of the bind mounts that differ between a container's
/// profile (`HostConfig.Mounts`, as the daemon echoes what it was asked)
/// and what `spec` asks for: a mount present in one and not the other, or
/// present in both with another source, mode or bind option. Sorted, each
/// target once; empty when they match.
///
/// Only the asked-for mounts are compared, not the whole profile: the
/// daemon echoes `HostConfig` exactly, while other members of an inspect
/// document can differ from a spec without anything having changed.
pub fn bind_mount_differences(found: &NormalisedProfile, spec: &ContainerSpec) -> Vec<String> {
    let wanted = expected(spec).mounts;
    let mut targets: Vec<String> = found
        .mounts
        .iter()
        .filter(|mount| !wanted.contains(mount))
        .chain(wanted.iter().filter(|mount| !found.mounts.contains(mount)))
        .map(|mount| mount.target.clone())
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

/// Why an inspect document could not be normalised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NormaliseError {
    /// The input is not one inspect object (or an array holding exactly
    /// one, as `docker inspect` prints).
    #[error("expected one container inspect object")]
    NotOneContainer,
}

/// Normalises one container's inspect output: the Engine API's
/// `GET /containers/{id}/json` answer, or `docker inspect`'s array of one.
///
/// `Config.Env` is never read. Missing members read as empty, `false` or
/// zero, so they cannot match the fixed profile by accident.
///
/// # Errors
///
/// [`NormaliseError::NotOneContainer`] for anything but one object.
///
/// # Examples
///
/// ```
/// use stratum_runner::profile::normalise;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let inspect = serde_json::json!([{
///     "Config": {"User": "65532:65532", "Env": ["STRATUM_LEASE_SECRET=00"],
///                "Labels": {"org.stratum.profile": "job/1"}},
///     "HostConfig": {"NetworkMode": "none", "PidMode": ""}
/// }]);
/// let profile = normalise(&inspect)?;
/// assert_eq!(profile.user, "65532:65532");
/// assert_eq!(profile.pid_mode, "private");
/// assert!(!serde_json::to_string(&profile)?.contains("STRATUM_LEASE_SECRET"));
/// # Ok(())
/// # }
/// ```
pub fn normalise(inspect: &Value) -> Result<NormalisedProfile, NormaliseError> {
    let object = match inspect {
        Value::Array(items) if items.len() == 1 => &items[0],
        Value::Array(_) => return Err(NormaliseError::NotOneContainer),
        other => other,
    };
    if !object.is_object() {
        return Err(NormaliseError::NotOneContainer);
    }
    let config = &object["Config"];
    let host = &object["HostConfig"];

    let mounts = sorted(
        array(&host["Mounts"])
            .iter()
            .map(|mount| ProfileMount {
                kind: text(&mount["Type"]),
                source: text(&mount["Source"]),
                target: text(&mount["Target"]),
                read_only: flag(&mount["ReadOnly"]),
                propagation: propagation(&text(&mount["BindOptions"]["Propagation"])),
                non_recursive: flag(&mount["BindOptions"]["NonRecursive"]),
            })
            .collect(),
    );

    let (effective, runtime_mounts) = made_mounts(object);

    let image = {
        let resolved = text(&object["Image"]);
        if resolved.is_empty() {
            text(&config["Image"])
        } else {
            resolved
        }
    };

    Ok(NormalisedProfile {
        version: text(&config["Labels"][LABEL_PROFILE]),
        image,
        user: text(&config["User"]),
        readonly_rootfs: flag(&host["ReadonlyRootfs"]),
        cap_add: sorted(
            strings(&host["CapAdd"])
                .iter()
                .map(|c| capability(c))
                .collect(),
        ),
        cap_drop: sorted(
            strings(&host["CapDrop"])
                .iter()
                .map(|c| capability(c))
                .collect(),
        ),
        security_opt: sorted(
            strings(&host["SecurityOpt"])
                .iter()
                .map(|o| security_option(o))
                .collect(),
        ),
        privileged: flag(&host["Privileged"]),
        devices: array(&host["Devices"])
            .iter()
            .map(|device| {
                format!(
                    "{}:{}",
                    text(&device["PathOnHost"]),
                    text(&device["PathInContainer"])
                )
            })
            .collect(),
        device_requests: device_requests_of(&host["DeviceRequests"]),
        network_mode: text(&host["NetworkMode"]),
        pid_mode: namespace_mode(&text(&host["PidMode"])),
        ipc_mode: text(&host["IpcMode"]),
        cgroupns_mode: text(&host["CgroupnsMode"]),
        mounts,
        effective_mounts: effective,
        binds: strings(&host["Binds"]),
        storage_opt: string_map(&host["StorageOpt"]),
        tmpfs: string_map(&host["Tmpfs"]),
        memory: number(&host["Memory"]),
        memory_swap: number(&host["MemorySwap"]),
        pids_limit: number(&host["PidsLimit"]),
        nano_cpus: number(&host["NanoCpus"]),
        log_driver: text(&host["LogConfig"]["Type"]),
        restart_policy: restart_name(&text(&host["RestartPolicy"]["Name"])),
        runtime_mounts,
        nofile: nofile_of(&host["Ulimits"]),
    })
}

/// The mounts the daemon made (the top-level `Mounts`), and the runtime's
/// own: the standard ones, the generated files, and the scratch tmpfs if
/// the daemon lists it. Both sorted.
fn made_mounts(object: &Value) -> (Vec<ProfileMount>, Vec<RuntimeMount>) {
    let mut runtime_mounts = standard_runtime_mounts();
    let mut effective = Vec::new();
    for mount in array(&object["Mounts"]) {
        let entry = ProfileMount {
            kind: text(&mount["Type"]),
            source: text(&mount["Source"]),
            target: text(&mount["Destination"]),
            read_only: !flag(&mount["RW"]),
            propagation: String::new(),
            non_recursive: false,
        };
        if entry.kind == "tmpfs" && entry.target == TMP_TARGET {
            runtime_mounts.push(RuntimeMount {
                target: entry.target,
                kind: "tmpfs".to_owned(),
            });
        } else {
            effective.push(entry);
        }
    }
    for (member, target) in GENERATED_FILES {
        if !text(&object[member]).is_empty() {
            runtime_mounts.push(RuntimeMount {
                target: target.to_owned(),
                kind: "generated".to_owned(),
            });
        }
    }
    (sorted(effective), sorted(runtime_mounts))
}

fn standard_runtime_mounts() -> Vec<RuntimeMount> {
    RUNTIME_STANDARD_MOUNTS
        .iter()
        .map(|target| RuntimeMount {
            target: (*target).to_owned(),
            kind: "runtime".to_owned(),
        })
        .collect()
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The `nofile` entry of `HostConfig.Ulimits` (`[{"Name","Soft","Hard"}]`),
/// as `(soft, hard)`.
fn nofile_of(ulimits: &Value) -> Option<(i64, i64)> {
    array(ulimits)
        .iter()
        .find(|entry| text(&entry["Name"]).eq_ignore_ascii_case("nofile"))
        .map(|entry| (number(&entry["Soft"]), number(&entry["Hard"])))
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or(false)
}

fn number(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, item)| (key.clone(), text(item)))
                .collect()
        })
        .unwrap_or_default()
}

/// A capability in one spelling: upper case, without `CAP_`.
fn capability(name: &str) -> String {
    let upper = name.to_ascii_uppercase();
    upper
        .strip_prefix("CAP_")
        .map_or_else(|| upper.clone(), str::to_owned)
}

/// A security option in one spelling: `no-new-privileges`, `:true` and
/// `=true` read the same.
fn security_option(option: &str) -> String {
    match option {
        "no-new-privileges:true" | "no-new-privileges=true" => "no-new-privileges".to_owned(),
        other => other.to_owned(),
    }
}

/// An empty namespace mode is the daemon's default: a private namespace.
fn namespace_mode(mode: &str) -> String {
    if mode.is_empty() {
        "private".to_owned()
    } else {
        mode.to_owned()
    }
}

/// A bind's propagation in one spelling: the daemon's default, `rprivate`,
/// reads as empty, as when none was given, so a daemon that fills in its
/// default never makes a mount look changed.
fn propagation(value: &str) -> String {
    match value {
        "rprivate" => String::new(),
        other => other.to_owned(),
    }
}

/// An empty restart policy name is the daemon's default, `no`.
fn restart_name(name: &str) -> String {
    if name.is_empty() {
        "no".to_owned()
    } else {
        name.to_owned()
    }
}
