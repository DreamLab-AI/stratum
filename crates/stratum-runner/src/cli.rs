//! The command line shared by the runner's two binaries: `stratum-runner`
//! and, for tests against the fake engine, `stratum-runner-fake-slots`.
//!
//! Both have the same `serve` flags and the same `wipe-slot` and
//! `check-slot` subcommands; they differ only in the [`ProbeKind`] they
//! serve with.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context};
use stratum_node_core::{DidNostr, ImageId};
use stratum_work_wire::runner::RUNNER_SOCKET_PATH;

use crate::backend::RuntimeBackend;
use crate::cgroup::{CgroupReader, FsCgroupReader};
use crate::docker::DockerBackend;
use crate::profile::normalise;
use crate::profile::WorkspaceSizing;
use crate::projects::{self, ProjectMounts, ProtectedPath};
use crate::server::{bind_socket, serve, unlink_if_ours, SocketIdentity};
use crate::service::{Runner, RunnerConfig, WorkspaceExtras};
use crate::slots::ops::own_image;
#[cfg(any(test, feature = "fake"))]
use crate::slots::FakeSlotProbe;
use crate::slots::{FsSlotProbe, SlotProbe, SlotStore, SlotsConfig, DEFAULT_WORKSPACE_ROOT};
use crate::validate::Ceilings;

/// The uid an unmapped owner shows as when
/// `/proc/sys/kernel/overflowuid` cannot be read: the kernel's default.
const DEFAULT_OVERFLOW_UID: u32 = 65534;

/// The file the container runtime writes the container's own ID prefix
/// to, as its hostname.
const HOSTNAME_FILE: &str = "/etc/hostname";

/// The flags of `serve`.
#[derive(Debug, Clone, clap::Args)]
pub struct ServeArgs {
    /// The runner socket to bind (mode 0660 after bind).
    #[arg(long, default_value = RUNNER_SOCKET_PATH)]
    pub socket: PathBuf,
    /// The tenant daemon's API socket.
    #[arg(long, default_value = "/var/run/docker.sock")]
    pub docker_socket: PathBuf,
    /// The node DID, `did:nostr:<64 hex>`; every container carries it.
    #[arg(long)]
    pub node: DidNostr,
    /// The lease bridge directory, as the tenant daemon resolves it.
    #[arg(long)]
    pub lease_bridge: String,
    /// The egress bridge directory, as the tenant daemon resolves it
    /// (Step 4f, slice 3): the egress service makes `<dir>/<lease>/egress.sock`
    /// and a job with approved egress gets that directory read-only at
    /// `/run/stratum-egress`. Empty: no job may have egress. It must be
    /// absolute and apart from `--lease-bridge`.
    #[arg(long, env = "STRATUM_EGRESS_BRIDGE", default_value = "")]
    pub egress_bridge: String,
    /// Where the egress bridge is mounted in the runner's own namespace
    /// (read-write). The runner makes `<dir>/<lease>/` there and checks it
    /// through a descriptor; the egress service cannot. Used only with
    /// `--egress-bridge`; the runner refuses to start when the directory is
    /// missing, is a symlink, belongs to neither the runner's user nor
    /// root, or is writable by its group or by others.
    #[arg(
        long,
        env = "STRATUM_EGRESS_BRIDGE_DIR",
        default_value = crate::egress_dir::DEFAULT_LOCAL_DIR
    )]
    pub egress_bridge_dir: PathBuf,
    /// The start gate shim (issue 129), as the tenant daemon resolves it:
    /// the `stratum-start-gate` binary, a statically linked regular file
    /// owned by UID 0 as the runner sees it, mode 0755 or 0555. With `--start-gate-dir` a job is created behind it, held
    /// until the controller releases it. Both flags or neither; absent, a
    /// job starts as it always has. Off by default until the real-engine
    /// test has passed.
    #[arg(long, env = "STRATUM_START_GATE", default_value = "")]
    pub start_gate: String,
    /// The directory of the per-lease release directories, as both the
    /// runner and the tenant daemon see it. The runner makes
    /// `<dir>/<lease>/` there and writes `go` into it to release a job. It
    /// must belong to the runner's user or root and be writable by neither
    /// group nor others. Used only with `--start-gate`.
    #[arg(long, env = "STRATUM_START_GATE_DIR", default_value = "")]
    pub start_gate_dir: String,
    /// The read-only mount of the tenant user manager's container slice.
    #[arg(long, default_value = "/run/cgroup-tenant")]
    pub cgroup_root: PathBuf,
    /// The CPU ceiling, whole CPUs.
    #[arg(long, default_value_t = 4)]
    pub max_cpus: u32,
    /// The memory ceiling, bytes.
    #[arg(long, default_value_t = 4_294_967_296)]
    pub max_memory_bytes: u64,
    /// The process ceiling.
    #[arg(long, default_value_t = 512)]
    pub max_pids: u64,
    /// The `/tmp` ceiling, bytes.
    #[arg(long, default_value_t = 1_073_741_824)]
    pub max_tmp_bytes: u64,
    /// The workspace slots, separated by commas (`--slots=slot0,slot1`);
    /// empty for none. Each name is `slot` and one to three digits.
    #[arg(long, default_value = "", value_name = "SLOT,SLOT")]
    pub slots: String,
    /// The workspace root as the runner sees it: checks, markers and
    /// report files are under it.
    #[arg(long, default_value = DEFAULT_WORKSPACE_ROOT)]
    pub workspace_root: PathBuf,
    /// The host paths of the slots and every workspace mount source: no
    /// project mount source may equal, lie under or contain one.
    #[command(flatten)]
    pub host_paths: WorkspaceHostPaths,
    /// The image of wipe and check containers, `sha256:<64 hex>`. Without
    /// it the runner uses its own image.
    #[arg(long)]
    pub wipe_image: Option<ImageId>,
    /// Optional image ID (`sha256:<64 hex>`) for persistent interactive
    /// workspace workers (`workspace/1`, Step 4b). Empty or omitted disables
    /// interactive workspace attach.
    #[arg(long, default_value = "")]
    pub workspace_image: String,
    /// Where the runner itself sees the floor file, when it runs in a
    /// container and the host path is not visible to it (the Compose file
    /// mounts the file at `/run/floor/floor.md`). The checks run there; the
    /// mount source stays `--workspace-floor-file`. Ignored when that is
    /// empty.
    #[arg(long, default_value = "")]
    pub workspace_floor_check_path: String,
    /// `/etc/hosts` entries for workspace workers, `name:ip`, where `ip` is an
    /// IPv4 loopback address (`127.0.0.0/8`); repeat the flag or separate
    /// entries with commas. Empty entries are ignored.
    #[arg(
        long = "workspace-extra-host",
        value_name = "NAME:IP",
        value_delimiter = ','
    )]
    pub workspace_extra_hosts: Vec<String>,
    /// Opt-in: Container Device Interface devices given to every workspace
    /// worker, each a fully qualified name `vendor.tld/class=name` (for
    /// example `nvidia.com/gpu=0`); repeat the flag or separate names with
    /// commas. Empty entries are ignored, and none (the default) gives no
    /// device. Sent as `HostConfig.DeviceRequests` with driver `cdi`; never
    /// jobs. See [`crate::cdi`].
    #[arg(long = "workspace-gpu", value_name = "CDI_NAME", value_delimiter = ',')]
    pub workspace_gpus: Vec<String>,
    /// Workspace worker CPUs, whole CPUs (still capped by `--max-cpus`).
    #[arg(long, default_value_t = 4)]
    pub workspace_cpus: u32,
    /// Workspace worker memory, bytes (still capped by `--max-memory-bytes`).
    #[arg(long, default_value_t = 4_294_967_296)]
    pub workspace_memory_bytes: u64,
    /// Workspace worker processes (still capped by `--max-pids`).
    #[arg(long, default_value_t = 512)]
    pub workspace_pids: u64,
    /// Workspace worker `/tmp`, bytes (still capped by `--max-tmp-bytes`).
    #[arg(long, default_value_t = 536_870_912)]
    pub workspace_tmp_bytes: u64,
    /// Workspace worker `/home/stratum` tmpfs, bytes.
    #[arg(long, default_value_t = 134_217_728)]
    pub workspace_home_bytes: u64,
    /// Workspace worker open-file limit; 0 keeps the daemon's.
    #[arg(long, default_value_t = 0)]
    pub workspace_nofile: u64,
    /// Optional project mounts file, as the runner sees it (under Compose,
    /// `deploy/tenant-compose.projects.yml` binds it read-only at
    /// `/run/project-mounts/project-mounts.toml`): host directories bound
    /// into one member's workspace worker each (D17). Read once at start;
    /// any fault refuses the start. Empty for none.
    #[arg(long, default_value = "")]
    pub project_mounts_file: String,
    /// The project mounts file's host path (under Compose,
    /// `STRATUM_PROJECT_MOUNTS_FILE`). Required with
    /// `--project-mounts-file`: no source may equal, lie under or contain
    /// the file or its directory.
    #[arg(long, default_value = "")]
    pub project_mounts_host_file: String,
}

/// The host paths the runner gives the tenant daemon as bind sources: the
/// slot root and every workspace socket, directory and file. Shared by
/// `serve` and `check-project-mounts`, so both keep project mount sources
/// clear of the same paths.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct WorkspaceHostPaths {
    /// The workspace root as the tenant daemon resolves it (the host
    /// path), used only to build bind sources. Required with `--slots`.
    #[arg(long)]
    pub workspace_source: Option<String>,
    /// Optional host path to the allowlisting `stratum-egress-proxy` Unix
    /// socket, bind-mounted into `workspace/1` containers at
    /// `/run/egress/egress.sock` while keeping `network_mode: none`.
    #[arg(long, default_value = "")]
    pub workspace_egress_socket: String,
    /// Optional host directory holding per-tenant memory MCP Unix sockets
    /// (`<dir>/<owner_hex>/memory.sock`), bind-mounted exclusively into that
    /// owner's `workspace/1` container at `/run/memory/memory.sock`.
    #[arg(long, default_value = "")]
    pub workspace_memory_dir: String,
    /// Optional host directory holding per-member model gateway Unix
    /// sockets (`<dir>/<owner_hex>/gateway.sock`, made by `stratum-gateway`),
    /// bind-mounted exclusively into that owner's `workspace/1` container
    /// at `/run/gateway/gateway.sock`. Never mounted in a job.
    #[arg(long, default_value = "")]
    pub workspace_gateway_dir: String,
    /// Optional host directory holding federated hardware telemetry JSON
    /// snapshots (`<host>.json`), bind-mounted read-only into `workspace/1`
    /// containers at `/run/telemetry` for `systemscape --federation`.
    #[arg(long, default_value = "")]
    pub workspace_telemetry_dir: String,
    /// Optional host directory of sidecar relay sockets
    /// (`<name>-<port>.sock`), bind-mounted into `workspace/1` containers at
    /// `/run/sidecars`.
    #[arg(long, default_value = "")]
    pub workspace_sidecar_dir: String,
    /// Optional host path to the node's skill store, bind-mounted read-only
    /// into `workspace/1` containers at `/run/skills`.
    #[arg(long, default_value = "")]
    pub workspace_skills_dir: String,
    /// Operator-managed per-owner stores and private pod sockets under
    /// `ROOT/<owner-hex>/{skills,sockets}`. Replaces `--workspace-skills-dir`.
    #[arg(long, default_value = "")]
    pub workspace_bindings_root: String,
    /// Optional host path to the floor instruction file: one regular file,
    /// not a symlink, not empty, at most 64 KiB, not writable by group or
    /// others. Bind-mounted read-only into `workspace/1` containers (never
    /// jobs) at `/etc/claude-code/CLAUDE.md` and `/etc/stratum/floor.md`.
    #[arg(long, default_value = "")]
    pub workspace_floor_file: String,
    /// Optional host directory holding one cache directory per slot
    /// (`<root>/<slot>`, made in advance by root and owned by the
    /// tenant-mapped 65532), bind-mounted at `/cache`.
    #[arg(long, default_value = "")]
    pub workspace_cache_root: String,
    /// Optional host directory holding one credential directory per slot
    /// (`<root>/<slot>`, made in advance by root, owned by the tenant-mapped
    /// 65532, mode 0700), mounted over `/workspace/.stratum-auth` in
    /// workspace workers only. Without it, harness logins live in the slot,
    /// where a job granted that slot can read them.
    #[arg(long, default_value = "")]
    pub workspace_auth_root: String,
    /// Optional host directory holding one member skill store per slot
    /// (`<root>/<slot>`, made in advance by root, owned by the tenant-mapped
    /// 65532, mode 0700), mounted read-write at
    /// `/var/lib/stratum-skills-member` in that slot's workspace worker
    /// (never a job), which also gets `STRATUM_SKILLS_MEMBER_STORE` naming
    /// that path. Nothing limits its size.
    #[arg(long, default_value = "")]
    pub workspace_member_skills_root: String,
}

impl WorkspaceHostPaths {
    /// The workspace host paths that equal, contain or lie inside a bridge
    /// (`--lease-bridge`, `--egress-bridge`), each as a message.
    ///
    /// Every job and workspace container on the tenant daemon runs as the
    /// same mapped UID, and that UID holds an access entry on the egress
    /// bridge's lease directories (and the lease bridge's), so what keeps one
    /// lease's socket from another job is that no container is given the
    /// bridge, only its own lease's directory. A workspace flag that names a
    /// bridge, its parent or something inside it would break that, so the
    /// runner refuses to start on one.
    ///
    /// How each flag is mounted decides what is compared. Only
    /// `--workspace-egress-socket` names a socket file whose *parent
    /// directory* is bind-mounted (`socket_dir_mount`), so its parent is
    /// compared as well, unless the parent is `/`, where the runner mounts
    /// the file itself. Every other flag is compared as given: the memory and
    /// gateway flags are directories of which only `<dir>/<owner>` is
    /// mounted, the floor file is mounted as a file, and the rest are
    /// directories or roots with a directory per slot beneath them. A path
    /// apart from a bridge has everything under it apart too.
    ///
    /// The runner bridge (`<parent of --lease-bridge>/runner`, the layout the
    /// Compose files require) is compared with the other two, since it holds
    /// the runner socket. Paths are compared as given, lexically (`.`, `..`
    /// and repeated `/` resolved, no symlinks followed): the paths are the
    /// tenant daemon's, which the runner cannot see, so a symlink, a bind
    /// mount or another route to the same directory is not detected. Relative
    /// and empty paths name nothing here.
    pub fn bridge_overlaps(&self, lease_bridge: &str, egress_bridge: &str) -> Vec<String> {
        let mut bridges: Vec<(&str, PathBuf)> = [
            ("--lease-bridge", lease_bridge),
            ("--egress-bridge", egress_bridge),
        ]
        .into_iter()
        .filter_map(|(flag, value)| lexical_absolute(value).map(|path| (flag, path)))
        .collect();
        let runner = bridges
            .first()
            .filter(|(flag, _)| *flag == "--lease-bridge")
            .and_then(|(_, lease)| lease.parent())
            .filter(|parent| *parent != Path::new("/"))
            .map(|parent| parent.join("runner"));
        if let Some(runner) = runner {
            bridges.push(("the runner bridge beside --lease-bridge", runner));
        }
        let mut problems = Vec::new();
        for (flag, value) in self.mounted() {
            let Some(path) = lexical_absolute(value) else {
                continue;
            };
            let mut candidates = vec![path.clone()];
            if flag == "--workspace-egress-socket" {
                candidates.extend(
                    path.parent()
                        .filter(|parent| *parent != Path::new("/"))
                        .map(Path::to_path_buf),
                );
            }
            for (bridge_flag, bridge) in &bridges {
                if candidates
                    .iter()
                    .any(|c| c.starts_with(bridge) || bridge.starts_with(c))
                {
                    problems.push(format!(
                        "{flag} {value} equals, contains or lies inside {bridge_flag} {}",
                        bridge.display()
                    ));
                }
            }
        }
        problems
    }

    // Never let another mount expose a different owner's sockets or profile.
    // The daemon sees the host filesystem, so these checks are lexical.
    fn check_bindings_root(&self) -> anyhow::Result<()> {
        let Some(root) = lexical_absolute(&self.workspace_bindings_root) else {
            return Ok(());
        };
        if root == Path::new("/") || !self.workspace_skills_dir.is_empty() {
            bail!("--workspace-bindings-root needs a dedicated directory and replaces --workspace-skills-dir");
        }
        for (flag, value) in self.mounted() {
            if flag == "--workspace-bindings-root" {
                continue;
            }
            let Some(mut other) = lexical_absolute(value) else {
                continue;
            };
            if flag == "--workspace-egress-socket"
                && other.parent().is_some_and(|dir| dir != Path::new("/"))
            {
                other.pop();
            }
            if root.starts_with(&other) || other.starts_with(&root) {
                bail!("--workspace-bindings-root overlaps {flag}");
            }
        }
        Ok(())
    }

    /// Every workspace flag that names a host path, with its value.
    fn mounted(&self) -> [(&'static str, &str); 12] {
        [
            (
                "--workspace-source",
                self.workspace_source.as_deref().unwrap_or(""),
            ),
            ("--workspace-egress-socket", &self.workspace_egress_socket),
            ("--workspace-memory-dir", &self.workspace_memory_dir),
            ("--workspace-gateway-dir", &self.workspace_gateway_dir),
            ("--workspace-telemetry-dir", &self.workspace_telemetry_dir),
            ("--workspace-sidecar-dir", &self.workspace_sidecar_dir),
            ("--workspace-skills-dir", &self.workspace_skills_dir),
            ("--workspace-bindings-root", &self.workspace_bindings_root),
            ("--workspace-floor-file", &self.workspace_floor_file),
            ("--workspace-cache-root", &self.workspace_cache_root),
            ("--workspace-auth-root", &self.workspace_auth_root),
            (
                "--workspace-member-skills-root",
                &self.workspace_member_skills_root,
            ),
        ]
    }

    /// The paths no project mount's source may equal, lie under or
    /// contain: the lease bridge and the project bridge directory that
    /// holds it (and the runner bridge), the slot root, every workspace
    /// socket and directory, the floor file and each member directory
    /// root. Empty flags name nothing.
    pub fn protected(&self, lease_bridge: Option<&str>) -> Vec<ProtectedPath> {
        self.protected_with(lease_bridge, None)
    }

    /// [`protected`](Self::protected) with the egress bridge too.
    pub fn protected_with(
        &self,
        lease_bridge: Option<&str>,
        egress_bridge: Option<&str>,
    ) -> Vec<ProtectedPath> {
        let mut paths = Vec::new();
        if let Some(bridge) = lease_bridge.filter(|bridge| bridge.starts_with('/')) {
            paths.push(ProtectedPath::new("--lease-bridge", bridge));
            if let Some(parent) = Path::new(bridge.trim_end_matches('/')).parent() {
                let parent = parent.to_string_lossy();
                if parent.len() > 1 {
                    paths.push(ProtectedPath::new(
                        "the bridge directory holding --lease-bridge",
                        &parent,
                    ));
                }
            }
        }
        if let Some(bridge) = egress_bridge.filter(|bridge| bridge.starts_with('/')) {
            paths.push(ProtectedPath::new("--egress-bridge", bridge));
        }
        let flags: [(&'static str, Option<&str>); 12] = [
            ("--workspace-source", self.workspace_source.as_deref()),
            (
                "--workspace-egress-socket",
                Some(&self.workspace_egress_socket),
            ),
            ("--workspace-memory-dir", Some(&self.workspace_memory_dir)),
            ("--workspace-gateway-dir", Some(&self.workspace_gateway_dir)),
            (
                "--workspace-telemetry-dir",
                Some(&self.workspace_telemetry_dir),
            ),
            ("--workspace-sidecar-dir", Some(&self.workspace_sidecar_dir)),
            ("--workspace-skills-dir", Some(&self.workspace_skills_dir)),
            (
                "--workspace-bindings-root",
                Some(&self.workspace_bindings_root),
            ),
            ("--workspace-floor-file", Some(&self.workspace_floor_file)),
            ("--workspace-cache-root", Some(&self.workspace_cache_root)),
            ("--workspace-auth-root", Some(&self.workspace_auth_root)),
            (
                "--workspace-member-skills-root",
                Some(&self.workspace_member_skills_root),
            ),
        ];
        paths.extend(
            flags
                .into_iter()
                .filter_map(|(flag, value)| value.filter(|v| v.starts_with('/')).map(|v| (flag, v)))
                .map(|(flag, value)| ProtectedPath::new(flag, value)),
        );
        paths
    }
}

impl ServeArgs {
    /// Reads the four ceilings.
    ///
    /// # Errors
    ///
    /// When `--max-cpus` overflows millicpus, or a ceiling is zero.
    pub fn ceilings(&self) -> anyhow::Result<Ceilings> {
        let cpus_milli = self
            .max_cpus
            .checked_mul(1000)
            .context("--max-cpus is too large")?;
        let ceilings = Ceilings {
            cpus_milli,
            memory_bytes: self.max_memory_bytes,
            pids: self.max_pids,
            tmp_bytes: self.max_tmp_bytes,
        };
        if ceilings.cpus_milli == 0
            || ceilings.memory_bytes == 0
            || ceilings.pids == 0
            || ceilings.tmp_bytes == 0
        {
            bail!("every ceiling must be above zero");
        }
        Ok(ceilings)
    }

    /// Reads the workspace-worker additions. Every flag left at its default
    /// gives [`WorkspaceExtras::default`], so the worker is created exactly
    /// as without them.
    ///
    /// # Errors
    ///
    /// When a path is not absolute, an `/etc/hosts` entry is malformed, its
    /// address is not IPv4 loopback or a name repeats, a `--workspace-gpu`
    /// entry is refused ([`crate::cdi::parse_cdi_devices`]), a size is zero, or
    /// the floor file is missing, is not a regular file, is a symlink, is
    /// empty, is over 64 KiB or is writable by group or others.
    pub fn workspace_extras(&self) -> anyhow::Result<WorkspaceExtras> {
        let path = |flag: &str, value: &str| -> anyhow::Result<Option<String>> {
            if value.is_empty() {
                return Ok(None);
            }
            if !value.starts_with('/') || value.contains("/../") || value.ends_with("/..") {
                bail!("--{flag} must be an absolute path without `..`: {value}");
            }
            Ok(Some(value.trim_end_matches('/').to_owned()))
        };
        let floor_file = path(
            "workspace-floor-file",
            &self.host_paths.workspace_floor_file,
        )?;
        if let Some(ref file) = floor_file {
            let seen = path(
                "workspace-floor-check-path",
                &self.workspace_floor_check_path,
            )?;
            check_floor_file(file, seen.as_deref().unwrap_or(file))?;
        }
        let mut names = std::collections::BTreeSet::new();
        let mut extra_hosts = Vec::with_capacity(self.workspace_extra_hosts.len());
        for entry in self.workspace_extra_hosts.iter().filter(|e| !e.is_empty()) {
            let (name, ip) = entry
                .split_once(':')
                .with_context(|| format!("--workspace-extra-host {entry}: expected NAME:IP"))?;
            let name_ok = !name.is_empty()
                && name.len() <= 63
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && !name.starts_with('-');
            if !name_ok {
                bail!("--workspace-extra-host {entry}: the name must be a single DNS label");
            }
            let addr: std::net::Ipv4Addr = ip
                .parse()
                .with_context(|| format!("--workspace-extra-host {entry}: not an IPv4 address"))?;
            if !addr.is_loopback() {
                bail!("--workspace-extra-host {entry}: the address must be in 127.0.0.0/8");
            }
            if !names.insert(name.to_ascii_lowercase()) {
                bail!("--workspace-extra-host {entry}: {name} is named twice");
            }
            extra_hosts.push(format!("{name}:{addr}"));
        }
        let cdi_devices = crate::cdi::parse_cdi_devices(&self.workspace_gpus)?;
        let cpus_milli = self
            .workspace_cpus
            .checked_mul(1000)
            .context("--workspace-cpus is too large")?;
        if cpus_milli == 0
            || self.workspace_memory_bytes == 0
            || self.workspace_pids == 0
            || self.workspace_tmp_bytes == 0
            || self.workspace_home_bytes == 0
        {
            bail!("every workspace size must be above zero");
        }
        self.host_paths.check_bindings_root()?;
        Ok(WorkspaceExtras {
            sidecar_dir: path(
                "workspace-sidecar-dir",
                &self.host_paths.workspace_sidecar_dir,
            )?,
            bindings_root: path(
                "workspace-bindings-root",
                &self.host_paths.workspace_bindings_root,
            )?,
            skills_dir: path(
                "workspace-skills-dir",
                &self.host_paths.workspace_skills_dir,
            )?,
            floor_file,
            cache_root: path(
                "workspace-cache-root",
                &self.host_paths.workspace_cache_root,
            )?,
            auth_root: path("workspace-auth-root", &self.host_paths.workspace_auth_root)?,
            member_skills_root: path(
                "workspace-member-skills-root",
                &self.host_paths.workspace_member_skills_root,
            )?,
            extra_hosts,
            cdi_devices,
            sizing: WorkspaceSizing {
                cpus_milli,
                memory_bytes: self.workspace_memory_bytes,
                pids: self.workspace_pids,
                tmp_bytes: self.workspace_tmp_bytes,
                home_bytes: self.workspace_home_bytes,
                nofile: (self.workspace_nofile > 0).then_some(self.workspace_nofile),
            },
        })
    }

    /// The host paths this runner is configured with, which no project
    /// mount's source may equal, lie under or contain:
    /// [`WorkspaceHostPaths::protected`] with the lease bridge, and the
    /// project mounts file and its directory
    /// ([`projects::file_protected`]). Empty flags name nothing.
    pub fn protected_host_paths(&self) -> Vec<ProtectedPath> {
        let mut paths = self
            .host_paths
            .protected_with(Some(&self.lease_bridge), Some(&self.egress_bridge));
        if self.project_mounts_host_file.starts_with('/') {
            paths.extend(projects::file_protected(&self.project_mounts_host_file));
        }
        paths
    }

    /// Reads the project mounts file named by `--project-mounts-file`; none
    /// when it is empty.
    ///
    /// # Errors
    ///
    /// When `--project-mounts-host-file` is missing or not absolute; when
    /// the file is refused ([`ProjectMounts::load`]), the message naming
    /// the file and the entry; or when its owner, as the runner sees it,
    /// may not be root ([`projects::check_seen_owner`]).
    pub fn project_mounts(&self) -> anyhow::Result<ProjectMounts> {
        if self.project_mounts_file.is_empty() {
            return Ok(ProjectMounts::default());
        }
        if self.project_mounts_host_file.is_empty() {
            bail!(
                "--project-mounts-file needs --project-mounts-host-file, the file's host path, \
                 so no source can contain it"
            );
        }
        if !self.project_mounts_host_file.starts_with('/') {
            bail!(
                "--project-mounts-host-file {}: is not absolute",
                self.project_mounts_host_file
            );
        }
        let path = Path::new(&self.project_mounts_file);
        let mounts = ProjectMounts::load(path, &self.protected_host_paths())?;
        // An unreadable map is no evidence of the identity map. Read as
        // empty, it accepts only the overflow uid, never uid 0, which under
        // a rootless daemon is the tenant user (PM28).
        let uid_map = std::fs::read_to_string("/proc/self/uid_map").unwrap_or_else(|err| {
            tracing::warn!(
                error = %err,
                "/proc/self/uid_map is unreadable; accepting only an unmapped file owner"
            );
            String::new()
        });
        let overflow_uid = std::fs::read_to_string("/proc/sys/kernel/overflowuid")
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(DEFAULT_OVERFLOW_UID);
        projects::check_file_seen_owner(path, &uid_map, overflow_uid)?;
        Ok(mounts)
    }

    /// Reads the slot flags.
    ///
    /// # Errors
    ///
    /// When a slot name is malformed or repeated, `--workspace-source` is
    /// missing while a slot is named, or a path is not absolute and
    /// normalised.
    pub fn slots_config(&self) -> anyhow::Result<SlotsConfig> {
        SlotsConfig::from_flags(
            &self.slots,
            &self.workspace_root,
            self.host_paths.workspace_source.as_deref(),
            self.wipe_image.clone(),
        )
        .context("the workspace slot flags are refused")
    }
}

/// How `serve` reads a slot's filesystem facts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProbeKind {
    /// From the filesystem under the workspace root: the shipped runner.
    Filesystem,
    /// From one facts file per slot in this directory
    /// (`--fake-slot-facts`): `stratum-runner-fake-slots` only.
    #[cfg(any(test, feature = "fake"))]
    FakeFacts(PathBuf),
}

/// The most a floor file may hold: it is a short operating contract, and
/// the harness loads all of it into every session.
const FLOOR_FILE_MAX_BYTES: u64 = 64 * 1024;

/// Refuses a floor file that a member or a stray edit could turn into
/// something other than the node's own text. The content is never read, so
/// it cannot reach a log or an error.
///
/// `host` is the path that is mounted and named in errors; `seen` is where
/// this process can examine it (the same path unless it runs in a container).
/// Through a bind mount a symlink on the host is already resolved, so the
/// symlink refusal holds only when `seen` is the host path itself.
fn check_floor_file(host: &str, seen: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = if host == seen {
        host.to_owned()
    } else {
        format!("{host} (seen by the runner at {seen})")
    };
    let path = path.as_str();
    // `symlink_metadata` so a symlink is seen as one, not followed.
    let meta = std::fs::symlink_metadata(seen)
        .with_context(|| format!("--workspace-floor-file {path}: cannot be examined"))?;
    if meta.file_type().is_symlink() {
        bail!("--workspace-floor-file {path}: is a symlink; name the file itself");
    }
    if !meta.is_file() {
        bail!("--workspace-floor-file {path}: is not a regular file");
    }
    if meta.len() == 0 {
        bail!("--workspace-floor-file {path}: is empty");
    }
    if meta.len() > FLOOR_FILE_MAX_BYTES {
        bail!(
            "--workspace-floor-file {path}: is {} bytes, over the 64 KiB limit",
            meta.len()
        );
    }
    if meta.permissions().mode() & 0o022 != 0 {
        bail!(
            "--workspace-floor-file {path}: is writable by group or others; run chmod go-w on it"
        );
    }
    Ok(())
}

/// Turns a subcommand's result into the process's exit code, writing an
/// error and its causes to standard error.
pub fn exit_code(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // Nothing more can be done if standard error is closed.
            let _ = writeln!(io::stderr(), "Error: {err:?}");
            ExitCode::FAILURE
        }
    }
}

/// The flags of `check-project-mounts`: the file, and the runner's own
/// host path flags, by the same names, for the sources to be kept clear
/// of them as the runner keeps them.
#[derive(Debug, Clone, clap::Args)]
pub struct CheckProjectMountsArgs {
    /// The project mounts file, by its host path.
    #[arg(long)]
    pub file: PathBuf,
    /// The runner's `--lease-bridge`, if it is to be protected.
    #[arg(long)]
    pub lease_bridge: Option<String>,
    /// The runner's host path flags.
    #[command(flatten)]
    pub host_paths: WorkspaceHostPaths,
    /// The tenant user's home (`STRATUM_TENANT_HOME`, or the home `getent
    /// passwd <tenant user>` gives), which no source may equal, lie under
    /// or contain.
    #[arg(long)]
    pub tenant_home: Option<String>,
}

impl CheckProjectMountsArgs {
    /// The paths no source may equal, lie under or contain:
    /// [`WorkspaceHostPaths::protected`], as the runner computes it from
    /// the same flags; the file and its directory, both as given and, when
    /// it resolves, as the canonical path behind any link; the host
    /// daemons' data roots ([`projects::host_daemon_protected`]); and the
    /// tenant user's home, if given, as given and as its canonical path
    /// ([`projects::tenant_home_protected`]).
    pub fn protected(&self) -> Vec<ProtectedPath> {
        let mut paths = self.host_paths.protected(self.lease_bridge.as_deref());
        paths.extend(projects::file_protected(&self.file.to_string_lossy()));
        // The host sees host paths, so it can resolve links the runner in
        // its container cannot: a source naming the directory behind a
        // link to the file's directory is refused too.
        if let Ok(canonical) = std::fs::canonicalize(&self.file) {
            if canonical != self.file {
                paths.extend(projects::file_protected(&canonical.to_string_lossy()));
            }
        }
        paths.extend(projects::host_daemon_protected());
        if let Some(home) = &self.tenant_home {
            paths.extend(projects::tenant_home_protected(home));
            // As the file above: the home behind a link is protected too.
            if let Ok(canonical) = std::fs::canonicalize(home) {
                if canonical != std::path::Path::new(home) {
                    paths.extend(projects::tenant_home_protected(
                        &canonical.to_string_lossy(),
                    ));
                }
            }
        }
        paths
    }
}

/// `check-project-mounts`: run as root on the host, checks a project
/// mounts file as the runner will at start, against the runner's own paths
/// when its flags are given ([`CheckProjectMountsArgs::protected`]), and
/// more: the file is owned by root, every directory above it is root's
/// alone to write, and each source exists, is a directory, has no symbolic
/// link in any component and is its own canonical path. Prints each entry
/// on success.
///
/// # Errors
///
/// The first fault, naming the file and the entry; or standard output
/// cannot be written.
pub fn check_project_mounts(args: &CheckProjectMountsArgs) -> anyhow::Result<()> {
    let mounts = ProjectMounts::load(&args.file, &args.protected())?;
    projects::check_root_owned(&args.file)?;
    projects::check_ancestors(&args.file)?;
    mounts.check_sources()?;
    let mut out = io::stdout().lock();
    for entry in mounts.entries() {
        writeln!(
            out,
            "did:nostr:{}… {} -> {} {}",
            &entry.member().to_hex()[..16],
            entry.source(),
            entry.destination(),
            entry.mode()
        )
        .context("write standard output")?;
    }
    writeln!(
        out,
        "{}: {} entries for {} members; checked against {} protected paths (give the runner's \
         path flags to check against all of them; the runner also protects its daemon's data \
         root)",
        args.file.display(),
        mounts.len(),
        mounts.member_count(),
        args.protected().len()
    )
    .context("write standard output")?;
    Ok(())
}

/// `normalise-profile`: reads `docker inspect` JSON on standard input and
/// prints the normalised profile, which never includes `Config.Env`.
///
/// # Errors
///
/// When standard input is not JSON or not an inspect document, or
/// standard output cannot be written.
pub fn normalise_profile() -> anyhow::Result<()> {
    let mut input = Vec::new();
    io::stdin()
        .read_to_end(&mut input)
        .context("read standard input")?;
    // The input holds `Config.Env`; no error below quotes it.
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&input) else {
        bail!("standard input is not JSON");
    };
    let profile = normalise(&value).context("normalise the inspect document")?;
    let text = serde_json::to_string_pretty(&profile).context("write the profile")?;
    let mut out = io::stdout().lock();
    writeln!(out, "{text}").context("write standard output")?;
    Ok(())
}

/// `serve`: starts logging and the async runtime, checks the daemon and
/// serves the runner socket until SIGTERM or SIGINT.
///
/// # Errors
///
/// When a flag is refused, the runner refuses to start, or the socket
/// cannot be bound or served.
pub fn serve_blocking(args: ServeArgs, probe: ProbeKind) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_target(false)
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("start the async runtime")?;
    runtime.block_on(run(args, probe))
}

/// The directory a probe reads slot facts from, when it reads files.
fn facts_dir(probe: &ProbeKind) -> Option<&Path> {
    match probe {
        ProbeKind::Filesystem => None,
        #[cfg(any(test, feature = "fake"))]
        ProbeKind::FakeFacts(dir) => Some(dir),
    }
}

/// Checks the probe's own configuration.
fn check_probe(probe: &ProbeKind) -> anyhow::Result<()> {
    if let Some(dir) = facts_dir(probe) {
        if !dir.is_dir() {
            bail!(
                "the slot facts directory {} is not a directory",
                dir.display()
            );
        }
    }
    Ok(())
}

/// The probe `serve` reads slot facts with.
fn open_probe(kind: &ProbeKind, slots: &SlotsConfig) -> anyhow::Result<Box<dyn SlotProbe>> {
    match kind {
        ProbeKind::Filesystem => {
            let probe = FsSlotProbe::open(slots.workspace_root()).with_context(|| {
                format!(
                    "the workspace root {} is not a directory",
                    slots.workspace_root().display()
                )
            })?;
            Ok(Box::new(probe))
        }
        #[cfg(any(test, feature = "fake"))]
        ProbeKind::FakeFacts(dir) => Ok(Box::new(FakeSlotProbe::new(dir))),
    }
}

/// Opens the slots of a runner started with any: the image of one-off
/// containers (`--wipe-image`, or the runner's own, found through its
/// hostname) and the workspace root's start checks.
async fn open_slots(
    slots: SlotsConfig,
    probe: &ProbeKind,
    backend: &DockerBackend,
    node: &DidNostr,
) -> anyhow::Result<SlotStore> {
    let probe = open_probe(probe, &slots)?;
    let image = if let Some(image) = slots.wipe_image() {
        image.clone()
    } else {
        let hostname = std::fs::read_to_string(HOSTNAME_FILE)
            .with_context(|| format!("read {HOSTNAME_FILE} to find the runner's own image"))?;
        own_image(backend, node, &hostname)
            .await
            .context("the runner's own image is needed for wipe and check containers")?
    };
    SlotStore::open(slots, probe, image).context("the workspace slots are refused")
}

/// Gives the runner the project mounts at start, once the tenant daemon
/// has named its data root (PM30), and removes each workspace worker whose
/// project mounts differ from what the file grants (PM25). A stale worker
/// the daemon will not remove holds only its owner (PM32).
///
/// # Errors
///
/// A source in or over the daemon's data root; the daemon does not answer
/// its info call, or will not list this node's workspace workers (PM35).
async fn settle_project_mounts<B: RuntimeBackend, C: CgroupReader>(
    runner: Runner<B, C>,
    project_mounts: ProjectMounts,
) -> anyhow::Result<Runner<B, C>> {
    // Only the tenant daemon knows its data root; no source may lie in or
    // over it (PM30).
    let data_root = runner
        .daemon_data_root()
        .await
        .context("the runner refuses to start")?;
    project_mounts
        .check_protected(&projects::data_root_protected(data_root.as_deref()))
        .context("the project mounts are refused")?;
    let runner = runner.with_project_mounts(project_mounts);
    log_project_mounts(&runner.project_mounts);
    // A revoked or narrowed entry ends now, not at the member's next
    // attach (PM25).
    let swept = runner
        .remove_stale_workspaces()
        .await
        .context("the runner refuses to start")?;
    if swept.removed > 0 {
        tracing::warn!(
            removed = swept.removed,
            "removed workspace workers whose project mounts differed from the file; each is \
             logged above with what it lacked or held"
        );
    }
    if !swept.held.is_empty() {
        tracing::error!(
            held = ?swept.held,
            "serving, but each held worker's member is refused its workspace until the worker \
             is removed (docker rm -f it)"
        );
    }
    Ok(runner)
}

/// `path` as an absolute path with `.`, `..` and repeated `/` resolved
/// lexically; `None` for an empty or relative path. No file is touched.
fn lexical_absolute(path: &str) -> Option<PathBuf> {
    if !path.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::from("/");
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            name => out.push(name),
        }
    }
    Some(out)
}

/// Refuses an `--egress-bridge` that is not an absolute path or that is,
/// holds or lies inside `--lease-bridge`: a job's egress mount must not be
/// able to reach a lease directory, nor a lease's directory an egress
/// socket.
fn check_egress_bridge(lease_bridge: &str, egress_bridge: &str) -> anyhow::Result<()> {
    if egress_bridge.is_empty() {
        return Ok(());
    }
    if !egress_bridge.starts_with('/') {
        bail!("--egress-bridge must be an absolute path");
    }
    let lease = Path::new(lease_bridge.trim_end_matches('/'));
    let egress = Path::new(egress_bridge.trim_end_matches('/'));
    if egress.starts_with(lease) || lease.starts_with(egress) {
        bail!("--egress-bridge must be apart from --lease-bridge: neither may hold the other");
    }
    Ok(())
}

/// What the two start gate flags ask for: `None` when both are empty, an
/// error when only one is given or a path is not absolute.
fn check_start_gate_flags(shim: &str, dir: &str) -> anyhow::Result<Option<()>> {
    match (shim.is_empty(), dir.is_empty()) {
        (true, true) => Ok(None),
        (false, false) => {
            if !shim.starts_with('/') || !dir.starts_with('/') {
                bail!("--start-gate and --start-gate-dir must be absolute paths");
            }
            Ok(Some(()))
        }
        _ => bail!("--start-gate and --start-gate-dir are given together or not at all"),
    }
}

/// The start gate the runner was started with, checked as the runner sees
/// it: `None` without `--start-gate`.
fn start_gate_of(args: &ServeArgs) -> anyhow::Result<Option<crate::start_gate::StartGate>> {
    if check_start_gate_flags(&args.start_gate, &args.start_gate_dir)?.is_none() {
        return Ok(None);
    }
    let gate =
        crate::start_gate::StartGate::new(args.start_gate.clone(), args.start_gate_dir.clone());
    gate.check()
        .map_err(|fault| anyhow::anyhow!("the start gate is refused: {}", fault.message()))?;
    Ok(Some(gate))
}

/// The egress bridge the runner was started with, checked as the runner
/// sees it: `None` without `--egress-bridge`.
fn egress_bridge_of(args: &ServeArgs) -> anyhow::Result<Option<crate::egress_dir::EgressBridge>> {
    if args.egress_bridge.is_empty() {
        return Ok(None);
    }
    let bridge = crate::egress_dir::EgressBridge::new(
        args.egress_bridge.clone(),
        args.egress_bridge_dir.clone(),
    );
    bridge.check().map_err(|fault| {
        anyhow::anyhow!(
            "the egress bridge {} is refused: {}",
            args.egress_bridge_dir.display(),
            fault.message()
        )
    })?;
    Ok(Some(bridge))
}

async fn run(args: ServeArgs, probe: ProbeKind) -> anyhow::Result<()> {
    let ceilings = args.ceilings()?;
    let slots = args.slots_config()?;
    let workspace_extras = args.workspace_extras()?;
    let project_mounts = args
        .project_mounts()
        .context("the project mounts are refused")?;
    check_probe(&probe)?;
    if !args.cgroup_root.is_dir() {
        bail!(
            "the cgroup slice mount {} is not a directory",
            args.cgroup_root.display()
        );
    }
    check_egress_bridge(&args.lease_bridge, &args.egress_bridge)?;
    let overlaps = args
        .host_paths
        .bridge_overlaps(&args.lease_bridge, &args.egress_bridge);
    if !overlaps.is_empty() {
        bail!(
            "a workspace host path reaches a bridge: {}",
            overlaps.join("; ")
        );
    }
    let egress_bridge = egress_bridge_of(&args)?;
    let start_gate = start_gate_of(&args)?;
    let backend = DockerBackend::connect(&args.docker_socket)
        .context("the tenant daemon socket is missing")?;
    let config = RunnerConfig {
        node: args.node,
        lease_bridge: args.lease_bridge,
        ceilings,
    };
    let workspace_image = if args.workspace_image.is_empty() {
        None
    } else {
        Some(
            args.workspace_image
                .parse::<ImageId>()
                .context("--workspace-image must be sha256:<64 lower-case hex>")?,
        )
    };
    let cgroup = FsCgroupReader::new(args.cgroup_root);
    let runner = if slots.is_empty() {
        Runner::start(config, backend, cgroup).await
    } else {
        let store = open_slots(slots, &probe, &backend, &config.node).await?;
        Runner::start_with_slots(config, backend, cgroup, store).await
    }
    .context("the runner refuses to start")?
    .with_workspace_image(workspace_image)
    .with_egress_bridge(egress_bridge)
    .with_start_gate(start_gate)
    .with_workspace_egress_socket(if args.host_paths.workspace_egress_socket.is_empty() {
        None
    } else {
        Some(args.host_paths.workspace_egress_socket)
    })
    .with_workspace_memory_dir(if args.host_paths.workspace_memory_dir.is_empty() {
        None
    } else {
        Some(args.host_paths.workspace_memory_dir)
    })
    .with_workspace_gateway_dir(if args.host_paths.workspace_gateway_dir.is_empty() {
        None
    } else {
        Some(args.host_paths.workspace_gateway_dir)
    })
    .with_workspace_telemetry_dir(if args.host_paths.workspace_telemetry_dir.is_empty() {
        None
    } else {
        Some(args.host_paths.workspace_telemetry_dir)
    })
    .with_workspace_extras(workspace_extras);
    let runner = settle_project_mounts(runner, project_mounts).await?;
    let runner = Arc::new(runner);
    // Installed before the socket is bound and "runner serving" is logged, not
    // when `serve` first polls the shutdown future: a stop at any time after
    // this point is held and leads to the clean stop below.
    let mut stop = StopSignals::install()?;
    let listener =
        bind_socket(&args.socket).with_context(|| format!("bind {}", args.socket.display()))?;
    tracing::info!(
        node = %runner.node(),
        boot = %runner.boot(),
        socket = %args.socket.display(),
        slots = %args.slots,
        "runner serving"
    );
    let ours = SocketIdentity::of(&args.socket).context("identify the bound runner socket")?;
    let served = serve(listener, runner, async move { stop.wait().await })
        .await
        .context("serve the runner socket");
    // A clean stop leaves no socket in the bridge, so the host's `undo` finds
    // the directory empty. A kill still leaves one; the next bind replaces it.
    match unlink_if_ours(&args.socket, ours) {
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not remove the runner socket"),
    }
    served?;
    tracing::info!("runner stopped");
    Ok(())
}

/// Logs each project mount the runner loaded, and what was not checked.
fn log_project_mounts(mounts: &ProjectMounts) {
    for entry in mounts.entries() {
        tracing::info!(
            member = %entry.member().to_hex(),
            source = entry.source(),
            destination = entry.destination(),
            mode = %entry.mode(),
            "project mount loaded"
        );
    }
    if !mounts.is_empty() {
        tracing::info!(
            entries = mounts.len(),
            members = mounts.member_count(),
            "project mounts loaded; the runner cannot see host paths, so whether each source \
             exists, is a directory and has no symlink was checked only if check-project-mounts \
             was run on the host"
        );
    }
}

/// SIGTERM and SIGINT, with their handlers already installed when it is made.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn install() -> anyhow::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate()).context("install the SIGTERM handler")?,
            interrupt: signal(SignalKind::interrupt()).context("install the SIGINT handler")?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser;

    use super::{check_egress_bridge, check_probe, check_start_gate_flags, ProbeKind, ServeArgs};
    use crate::slots::DEFAULT_WORKSPACE_ROOT;

    const NODE: &str = "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    /// SJ95: the egress bridge is empty (no egress) or an absolute path
    /// apart from the lease bridge, neither holding the other.
    #[test]
    fn g129_the_start_gate_flags_come_together_and_are_absolute() {
        assert_eq!(check_start_gate_flags("", "").expect("off"), None, "off");
        assert!(
            check_start_gate_flags("/opt/gate", "/run/gate").is_ok(),
            "both"
        );
        for (shim, dir) in [
            ("/opt/gate", ""),
            ("", "/run/gate"),
            ("gate", "/run/gate"),
            ("/opt/gate", "gate"),
        ] {
            assert!(
                check_start_gate_flags(shim, dir).is_err(),
                "{shim:?} {dir:?} is refused"
            );
        }
    }

    #[test]
    fn sj95_the_egress_bridge_is_absolute_and_apart_from_the_lease_bridge() {
        assert!(check_egress_bridge("/srv/bridge/lease", "").is_ok(), "none");
        assert!(check_egress_bridge("/srv/bridge/lease", "/srv/bridge/egress").is_ok());
        for refused in [
            "relative/egress",
            "/srv/bridge/lease",
            "/srv/bridge/lease/",
            "/srv/bridge/lease/egress",
            "/srv/bridge",
            "/",
        ] {
            assert!(
                check_egress_bridge("/srv/bridge/lease", refused).is_err(),
                "{refused}"
            );
        }
    }

    #[derive(Debug, Parser)]
    struct Harness {
        #[command(flatten)]
        serve: ServeArgs,
    }

    fn parse(extra: &[&str]) -> Result<ServeArgs, clap::Error> {
        let mut args = vec!["runner", "--node", NODE, "--lease-bridge", "/srv/bridge"];
        args.extend_from_slice(extra);
        Harness::try_parse_from(args).map(|harness| harness.serve)
    }

    fn no_problems() -> Vec<String> {
        Vec::new()
    }

    /// A workspace host path that equals, contains or lies inside a bridge is
    /// refused, in each direction and for each bridge; the egress socket flag is
    /// compared by its parent directory too; paths are compared lexically.
    #[test]
    fn a_workspace_path_that_reaches_a_bridge_is_refused() {
        let lease = "/srv/b/stratum/lease";
        let egress = "/srv/b/stratum/egress";
        for bridge in [lease, egress] {
            let inside = format!("{bridge}/slot");
            let cases = [
                ("--workspace-sidecar-dir", bridge.to_owned()),
                ("--workspace-sidecar-dir", format!("{bridge}/")),
                ("--workspace-skills-dir", inside.clone()),
                ("--workspace-bindings-root", inside.clone()),
                ("--workspace-sidecar-dir", "/srv/b/stratum".to_owned()),
                ("--workspace-skills-dir", "/".to_owned()),
                ("--workspace-sidecar-dir", format!("{bridge}/x/..")),
                (
                    "--workspace-sidecar-dir",
                    format!(
                        "/srv//b/./stratum/../stratum/{}",
                        bridge.rsplit('/').next().unwrap_or_default()
                    ),
                ),
                ("--workspace-egress-socket", format!("{bridge}/egress.sock")),
                (
                    "--workspace-egress-socket",
                    format!("{bridge}/x/y/egress.sock"),
                ),
                ("--workspace-memory-dir", bridge.to_owned()),
                ("--workspace-memory-dir", format!("{bridge}/memory")),
                ("--workspace-gateway-dir", "/srv/b/stratum".to_owned()),
                ("--workspace-gateway-dir", format!("{bridge}/gateway")),
                // The socket flag's parent is what is mounted.
                (
                    "--workspace-egress-socket",
                    "/srv/b/stratum/egress.sock".to_owned(),
                ),
            ];
            for (flag, value) in cases {
                let flag_arg = format!("{flag}={value}");
                let args = parse(&[&flag_arg]).expect("parses");
                let found = args.host_paths.bridge_overlaps(lease, egress);
                assert!(
                    !found.is_empty(),
                    "{flag} {value} was not refused against {bridge}"
                );
            }
        }
        // The runner bridge sits beside the lease bridge.
        for value in ["/srv/b/stratum/runner", "/srv/b/stratum/runner/x"] {
            let flag = format!("--workspace-sidecar-dir={value}");
            let args = parse(&[&flag]).expect("parses");
            assert_ne!(
                args.host_paths.bridge_overlaps(lease, egress),
                no_problems(),
                "{value} was not refused against the runner bridge"
            );
        }
        // The slot source as given, also the one flag that is an Option.
        let args = parse(&["--workspace-source", egress]).expect("parses");
        assert_ne!(
            args.host_paths.bridge_overlaps(lease, egress),
            no_problems()
        );
    }

    /// Paths apart from both bridges, a sibling with a shared name prefix,
    /// empty flags and an unset egress bridge are accepted.
    #[test]
    fn workspace_paths_apart_from_the_bridges_are_accepted() {
        let args = parse(&[
            "--workspace-source=/srv/w/slots",
            "--workspace-egress-socket=/srv/w/sockets/egress/egress.sock",
            "--workspace-memory-dir=/srv/b/stratum-memory",
            "--workspace-gateway-dir=/srv/b/stratum-gateway",
            "--workspace-sidecar-dir=/srv/b/stratum/egress-other",
            "--workspace-skills-dir=/srv/b/stratum/lease2",
        ])
        .expect("parses");
        let host = &args.host_paths;
        assert_eq!(
            host.bridge_overlaps("/srv/b/stratum/lease", "/srv/b/stratum/egress"),
            no_problems()
        );
        assert_eq!(
            host.bridge_overlaps("/srv/b/stratum/lease", ""),
            no_problems()
        );
        let none = parse(&[]).expect("no flags");
        assert_eq!(
            none.host_paths
                .bridge_overlaps("/srv/b/stratum/lease", "/srv/b/stratum/egress"),
            no_problems()
        );
    }

    /// A socket directly under `/` is mounted as the file, never `/`, so it
    /// is not refused for its parent.
    #[test]
    fn an_egress_socket_directly_under_the_root_is_not_refused_for_its_parent() {
        let args = parse(&["--workspace-egress-socket=/egress.sock"]).expect("parses");
        assert_eq!(
            args.host_paths
                .bridge_overlaps("/srv/b/stratum/lease", "/srv/b/stratum/egress"),
            no_problems()
        );
    }

    /// The `deploy/` files are read here, so a path they ship that the runner
    /// would refuse is caught as soon as either side drifts. The flag each
    /// `STRATUM_WORKSPACE_*` variable feeds comes from the tenant Compose
    /// file; the values come from the env examples and the READMEs; each
    /// value is checked against the bridges of every env example (lease and
    /// runner as shipped, egress beside them, as the README lays it out).
    #[test]
    fn every_shipped_workspace_path_is_accepted_beside_the_shipped_bridges() {
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
        let read = |name: &str| {
            std::fs::read_to_string(deploy.join(name)).unwrap_or_else(|err| panic!("{name}: {err}"))
        };
        // variable -> flag, from the arguments the runner is started with.
        let compose = read("tenant-compose.defaults.yml");
        let mut flags: Vec<(String, String)> = Vec::new();
        let lines: Vec<&str> = compose.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            let Some(arg) = line.strip_prefix("- --workspace-") else {
                continue;
            };
            let (name, rest) = match arg.split_once('=') {
                Some((name, rest)) => (name, rest.to_owned()),
                None => (
                    arg,
                    lines.get(i + 1).copied().unwrap_or_default().to_owned(),
                ),
            };
            if let Some(var) = rest
                .split("${")
                .nth(1)
                .and_then(|r| r.split([':', '}']).next())
            {
                flags.push((var.to_owned(), format!("--workspace-{name}")));
            }
        }
        assert!(flags.len() >= 11, "the compose file names {flags:?}");

        let var = |line: &str| -> Option<(String, String)> {
            let line = line.trim_start().trim_start_matches('#').trim_start();
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (name, rest) = line.split_once('=')?;
            let value = rest.split_whitespace().next()?;
            (name.starts_with("STRATUM_") && value.starts_with('/'))
                .then(|| (name.to_owned(), value.to_owned()))
        };
        let sources = [
            "examples/tenant.env.example",
            "examples/node.env.example",
            "examples/instance.env.example",
            "examples/telemetry.example.env",
            "README.md",
            "host/README.md",
        ];
        let mut bridge_sets: Vec<(String, String)> = Vec::new();
        let mut workspace: Vec<(String, String)> = Vec::new();
        for source in sources {
            for (name, value) in read(source).lines().filter_map(var) {
                if name == "STRATUM_LEASE_BRIDGE" {
                    bridge_sets.push((value, source.to_owned()));
                } else if let Some((_, flag)) = flags.iter().find(|(v, _)| *v == name) {
                    workspace.push((format!("{flag}={value}"), source.to_owned()));
                }
            }
        }
        assert!(
            bridge_sets.len() >= 3,
            "lease bridges found: {bridge_sets:?}"
        );
        for needle in [
            "gateway-dir=/var/lib/stratum-gateway",
            "source=/var/lib/stratum-workspaces",
        ] {
            assert!(
                workspace.iter().any(|(arg, _)| arg.contains(needle)),
                "no shipped value for {needle} was read: {workspace:?}"
            );
        }
        let mut arguments: Vec<String> = workspace.iter().map(|(arg, _)| arg.clone()).collect();
        arguments.sort();
        arguments.dedup();
        // Every value together, so the combined set is also accepted.
        // (a flag shipped with several values takes the first here; each value
        // is also checked alone below).
        let mut all: Vec<&str> = Vec::new();
        for arg in &arguments {
            let flag = arg.split('=').next().unwrap_or_default();
            if !all.iter().any(|seen| seen.split('=').next() == Some(flag)) {
                all.push(arg);
            }
        }
        let combined = parse(&all).expect("every shipped value parses together");
        for (lease, source) in &bridge_sets {
            let egress = format!(
                "{}/egress",
                Path::new(lease).parent().expect("a parent").display()
            );
            assert_eq!(
                combined.host_paths.bridge_overlaps(lease, &egress),
                no_problems(),
                "the paths shipped in deploy/ are refused beside the bridges of {source}"
            );
            for arg in &arguments {
                let args = parse(&[arg]).expect("parses");
                assert_eq!(
                    args.host_paths.bridge_overlaps(lease, &egress),
                    no_problems(),
                    "{arg} is refused beside {lease} ({source})"
                );
            }
        }
    }

    #[test]
    fn workspace_extras_default_to_nothing_added() {
        let args = parse(&[]).expect("no workspace flags");
        let extras = args.workspace_extras().expect("defaults are valid");
        assert_eq!(extras.sidecar_dir, None);
        assert_eq!(extras.skills_dir, None);
        assert_eq!(extras.bindings_root, None);
        let bound = parse(&[
            "--workspace-bindings-root=/srv/bound",
            "--workspace-skills-dir=",
        ])
        .expect("compose flags");
        assert_eq!(
            bound
                .workspace_extras()
                .expect("bindings")
                .bindings_root
                .as_deref(),
            Some("/srv/bound")
        );
        assert_eq!(extras.floor_file, None);
        assert_eq!(extras.cache_root, None);
        assert_eq!(extras.auth_root, None);
        assert_eq!(extras.member_skills_root, None);
        assert_eq!(extras.extra_hosts, Vec::<String>::new());
        assert_eq!(extras.sizing, crate::profile::WorkspaceSizing::default());
        // Compose passes an empty value when the variable is unset.
        let args = parse(&["--workspace-extra-host=", "--workspace-member-skills-root="])
            .expect("empty values");
        let extras = args.workspace_extras().expect("ignored");
        assert_eq!(extras.extra_hosts, Vec::<String>::new());
        assert_eq!(extras.member_skills_root, None, "empty is off");
    }

    #[test]
    fn workspace_gpu_is_off_by_default_and_reads_cdi_names() {
        let off = parse(&[]).expect("no flags");
        assert!(off
            .workspace_extras()
            .expect("valid")
            .cdi_devices
            .is_empty());
        // Compose passes an empty value when STRATUM_WORKSPACE_GPUS is unset.
        let empty = parse(&["--workspace-gpu="]).expect("empty value");
        assert!(empty
            .workspace_extras()
            .expect("valid")
            .cdi_devices
            .is_empty());
        let one = parse(&["--workspace-gpu=nvidia.com/gpu=2"]).expect("one");
        assert_eq!(
            one.workspace_extras().expect("valid").cdi_devices,
            ["nvidia.com/gpu=2"]
        );
        let list = parse(&[
            "--workspace-gpu=nvidia.com/gpu=0,nvidia.com/gpu=1",
            "--workspace-gpu",
            "nvidia.com/gpu=2",
        ])
        .expect("list and repeat");
        assert_eq!(
            list.workspace_extras().expect("valid").cdi_devices,
            ["nvidia.com/gpu=0", "nvidia.com/gpu=1", "nvidia.com/gpu=2"]
        );
        for bad in [
            "--workspace-gpu=2",
            "--workspace-gpu=all",
            "--workspace-gpu=/dev/nvidia0",
            "--workspace-gpu=nvidia.com/gpu=0,nvidia.com/gpu=0",
            "--workspace-gpu=nvidia.com/gpu=all,nvidia.com/gpu=1",
        ] {
            let args = parse(&[bad]).expect("parses");
            assert!(args.workspace_extras().is_err(), "{bad} is refused");
        }
    }

    #[test]
    fn workspace_extras_read_every_flag() {
        let args = parse(&[
            "--workspace-sidecar-dir",
            "/var/lib/stratum-sidecars/",
            "--workspace-skills-dir",
            "/var/lib/stratum/skills",
            "--workspace-cache-root",
            "/var/lib/stratum-cache",
            "--workspace-auth-root",
            "/var/lib/stratum-auth/",
            "--workspace-member-skills-root",
            "/var/lib/stratum-skills-member/",
            "--workspace-extra-host=systemone:127.0.10.1,comfyui:127.0.10.2",
            "--workspace-extra-host",
            "loom:127.0.10.3",
            "--workspace-cpus",
            "32",
            "--workspace-memory-bytes",
            "68719476736",
            "--workspace-pids",
            "8192",
            "--workspace-tmp-bytes",
            "8589934592",
            "--workspace-home-bytes",
            "1073741824",
            "--workspace-nofile",
            "1048576",
        ])
        .expect("every flag");
        let extras = args.workspace_extras().expect("valid");
        assert_eq!(
            extras.sidecar_dir.as_deref(),
            Some("/var/lib/stratum-sidecars"),
            "trailing slash trimmed"
        );
        assert_eq!(
            extras.skills_dir.as_deref(),
            Some("/var/lib/stratum/skills")
        );
        assert_eq!(extras.cache_root.as_deref(), Some("/var/lib/stratum-cache"));
        assert_eq!(extras.auth_root.as_deref(), Some("/var/lib/stratum-auth"));
        assert_eq!(
            extras.member_skills_root.as_deref(),
            Some("/var/lib/stratum-skills-member"),
            "trailing slash trimmed"
        );
        assert_eq!(
            extras.extra_hosts,
            [
                "systemone:127.0.10.1",
                "comfyui:127.0.10.2",
                "loom:127.0.10.3"
            ]
        );
        assert_eq!(extras.sizing.cpus_milli, 32_000);
        assert_eq!(extras.sizing.memory_bytes, 64 << 30);
        assert_eq!(extras.sizing.pids, 8192);
        assert_eq!(extras.sizing.home_bytes, 1 << 30);
        assert_eq!(extras.sizing.nofile, Some(1_048_576));
    }

    #[test]
    fn workspace_extras_refuse_bad_values() {
        for bad in [
            vec!["--workspace-extra-host", "systemone:10.0.0.1"],
            vec!["--workspace-extra-host", "systemone"],
            vec!["--workspace-extra-host", "a.b:127.0.0.2"],
            vec!["--workspace-extra-host=x:127.0.0.2,X:127.0.0.3"],
            vec!["--workspace-skills-dir", "relative/path"],
            vec!["--workspace-bindings-root", "relative/path"],
            vec!["--workspace-bindings-root=/"],
            vec![
                "--workspace-bindings-root=/srv/shared/apps",
                "--workspace-sidecar-dir=/srv/shared",
            ],
            vec![
                "--workspace-bindings-root=/srv/private",
                "--workspace-egress-socket=/srv/egress.sock",
            ],
            vec![
                "--workspace-bindings-root=/srv/apps",
                "--workspace-skills-dir=/srv/skills",
            ],
            vec!["--workspace-cache-root", "/a/../b"],
            vec!["--workspace-member-skills-root", "skills-member"],
            vec!["--workspace-member-skills-root", "/var/lib/../etc"],
            vec!["--workspace-member-skills-root", "/var/lib/skills/.."],
            vec!["--workspace-pids", "0"],
        ] {
            let args = parse(&bad).expect("parses");
            assert!(args.workspace_extras().is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn e3b_28_serve_without_slot_flags_has_no_slots_and_the_default_root() {
        let args = parse(&[]).expect("the 3b-2 flags alone");
        assert_eq!(args.slots, "", "no slots");
        assert_eq!(
            args.workspace_root.to_str(),
            Some(DEFAULT_WORKSPACE_ROOT),
            "the default root"
        );
        assert_eq!(args.host_paths.workspace_source, None, "no source");
        assert_eq!(args.wipe_image, None, "no wipe image");
        let slots = args.slots_config().expect("no slots is valid");
        assert!(slots.is_empty(), "a runner as before");
        let ceilings = args.ceilings().expect("the default ceilings");
        assert_eq!(ceilings.cpus_milli, 4000, "4 CPUs");
    }

    #[test]
    fn e3b_28_serve_reads_the_four_slot_flags() {
        let image = format!("sha256:{}", "ab".repeat(32));
        let args = parse(&[
            "--slots=slot1,slot0",
            "--workspace-root",
            "/run/ws",
            "--workspace-source",
            "/srv/stratum/workspaces",
            "--wipe-image",
            &image,
        ])
        .expect("the slot flags");
        let slots = args.slots_config().expect("valid");
        assert_eq!(slots.slots(), ["slot0", "slot1"], "sorted");
        assert_eq!(slots.workspace_root().to_str(), Some("/run/ws"), "root");
        assert_eq!(
            slots.slot_source("slot1").as_deref(),
            Some("/srv/stratum/workspaces/slot1"),
            "source"
        );
        assert_eq!(
            slots.wipe_image().map(|i| i.as_str().to_owned()),
            Some(image),
            "wipe image"
        );
        // An empty value, as Compose writes it for a node without slots.
        let none = parse(&["--slots="]).expect("an empty value");
        assert!(none.slots_config().expect("valid").is_empty(), "no slots");
    }

    #[test]
    fn e3b_28_serve_refuses_malformed_slot_flags() {
        assert!(
            parse(&["--wipe-image", "runner:latest"]).is_err(),
            "the wipe image is an image ID, never a tag"
        );
        let no_source = parse(&["--slots=slot0"]).expect("parses");
        assert!(
            no_source.slots_config().is_err(),
            "a slot without --workspace-source"
        );
        let bad_name =
            parse(&["--slots=markers", "--workspace-source", "/srv/ws"]).expect("parses");
        assert!(
            bad_name.slots_config().is_err(),
            "a name outside the grammar"
        );
        let zero = parse(&["--max-pids", "0"]).expect("parses");
        assert!(zero.ceilings().is_err(), "a zero ceiling");
    }

    #[test]
    fn e3b_28_the_fake_facts_directory_must_exist() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(check_probe(&ProbeKind::Filesystem).is_ok(), "filesystem");
        assert!(
            check_probe(&ProbeKind::FakeFacts(dir.path().to_path_buf())).is_ok(),
            "an existing directory"
        );
        assert!(
            check_probe(&ProbeKind::FakeFacts(dir.path().join("missing"))).is_err(),
            "a missing directory"
        );
    }

    /// A scratch directory for floor-file cases.
    fn floor_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("scratch directory")
    }

    fn floor_file(dir: &tempfile::TempDir, name: &str, bytes: &[u8], mode: u32) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
        path.to_str().expect("utf-8").to_owned()
    }

    fn floor_error(path: &str) -> String {
        let args = parse(&["--workspace-floor-file", path]).expect("parses");
        format!("{:#}", args.workspace_extras().expect_err("refused"))
    }

    #[test]
    fn a_valid_floor_file_is_accepted() {
        let dir = floor_dir();
        for mode in [0o644, 0o640 & !0o070, 0o600, 0o444] {
            let path = floor_file(&dir, "floor.md", b"floor\n", mode);
            let args = parse(&["--workspace-floor-file", &path]).expect("parses");
            let extras = args.workspace_extras().expect("valid");
            assert_eq!(
                extras.floor_file.as_deref(),
                Some(path.as_str()),
                "{mode:o}"
            );
        }
        // The size limit is inclusive.
        let path = floor_file(&dir, "max.md", &vec![b'a'; 64 * 1024], 0o644);
        let args = parse(&["--workspace-floor-file", &path]).expect("parses");
        assert!(args.workspace_extras().is_ok());
        // Compose passes an empty value when the variable is unset.
        let args = parse(&["--workspace-floor-file="]).expect("empty");
        assert_eq!(args.workspace_extras().expect("off").floor_file, None);
    }

    #[test]
    fn the_floor_file_is_refused_unless_it_is_a_safe_regular_file() {
        use std::os::unix::fs::symlink;
        let dir = floor_dir();
        let good = floor_file(&dir, "good.md", b"secret-floor-text", 0o644);
        let link = dir.path().join("link.md");
        symlink(&good, &link).expect("symlink");
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).expect("dir");
        let cases = [
            ("relative/floor.md".to_owned(), "absolute"),
            (format!("{}/missing.md", dir.path().display()), "missing"),
            (sub.to_str().expect("utf-8").to_owned(), "regular file"),
            (link.to_str().expect("utf-8").to_owned(), "symlink"),
            (floor_file(&dir, "empty.md", b"", 0o644), "empty"),
            (
                floor_file(&dir, "big.md", &vec![b'a'; 64 * 1024 + 1], 0o644),
                "64 KiB",
            ),
            (
                floor_file(&dir, "g.md", b"x", 0o664),
                "writable by group or others",
            ),
            (
                floor_file(&dir, "o.md", b"x", 0o646),
                "writable by group or others",
            ),
        ];
        for (path, expect) in cases {
            let message = floor_error(&path);
            assert!(message.contains(expect), "{path}: {message}");
            assert!(
                !message.contains("secret-floor-text"),
                "the content never appears in an error"
            );
        }
    }

    #[test]
    fn the_check_path_is_examined_while_the_floor_path_is_mounted() {
        let dir = floor_dir();
        let seen = floor_file(&dir, "seen.md", b"floor\n", 0o644);
        let args = parse(&[
            "--workspace-floor-file",
            "/etc/stratum/not-visible-here.md",
            "--workspace-floor-check-path",
            &seen,
        ])
        .expect("parses");
        let extras = args.workspace_extras().expect("checked at the check path");
        assert_eq!(
            extras.floor_file.as_deref(),
            Some("/etc/stratum/not-visible-here.md"),
            "the mount source stays the floor path"
        );
    }

    #[test]
    fn a_check_path_is_ignored_when_the_floor_file_is_empty() {
        for check in ["/dev/null", "/missing/nowhere.md", "relative"] {
            let args = parse(&["--workspace-floor-check-path", check]).expect("parses");
            let extras = args.workspace_extras().expect("ignored");
            assert_eq!(extras.floor_file, None, "{check}");
            let args = parse(&[
                "--workspace-floor-file=",
                "--workspace-floor-check-path",
                check,
            ])
            .expect("parses");
            assert_eq!(args.workspace_extras().expect("ignored").floor_file, None);
        }
    }

    #[test]
    fn a_refusal_through_the_check_path_names_both_paths() {
        let dir = floor_dir();
        let seen = floor_file(&dir, "bad.md", b"", 0o644);
        let args = parse(&[
            "--workspace-floor-file",
            "/etc/stratum/host-floor.md",
            "--workspace-floor-check-path",
            &seen,
        ])
        .expect("parses");
        let message = format!("{:#}", args.workspace_extras().expect_err("empty"));
        assert!(message.contains("--workspace-floor-file /etc/stratum/host-floor.md"));
        assert!(
            message.contains(&format!("(seen by the runner at {seen})")),
            "{message}"
        );
        assert!(message.contains("is empty"));
        // Same path: no parenthetical.
        let message = floor_error(&seen);
        assert!(!message.contains("seen by the runner"), "{message}");
        // A relative check path is refused too.
        let args = parse(&[
            "--workspace-floor-file",
            "/etc/stratum/host-floor.md",
            "--workspace-floor-check-path",
            "rel/x",
        ])
        .expect("parses");
        assert!(args.workspace_extras().is_err());
    }
}
