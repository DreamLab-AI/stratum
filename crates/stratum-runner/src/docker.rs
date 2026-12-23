//! [`DockerBackend`]: the [`RuntimeBackend`] on the tenant daemon's Engine
//! API, through bollard. This module is the only code in the workspace
//! that names bollard (E3b.34).
//!
//! # The Docker API calls it makes
//!
//! Every request goes to the Unix socket given at [`DockerBackend::connect`],
//! with the API version pinned to [`DOCKER_API_VERSION`], so every path
//! starts `/v1.47`. bollard sends `Content-Type: application/json` on every
//! request. No other call is ever made; `stratum-fake-docker` serves
//! exactly this list and answers 501 to anything else.
//!
//! | Backend method | Method and path | Sent | Read from the answer |
//! |---|---|---|---|
//! | `info` | `GET /v1.47/info` | — | `ServerVersion`, `CgroupVersion` (`"1"` or `"2"`), `CgroupDriver`, `LiveRestoreEnabled`, `SecurityOptions` |
//! | `images` | `GET /v1.47/images/json` (no query) | — | each entry's `Id`; bollard's model also requires `ParentId`, `RepoTags`, `RepoDigests`, `Created`, `Size`, `SharedSize`, `Labels`, `Containers` to be present |
//! | `image` | `GET /v1.47/images/sha256:<hex>/json` | — | `Id` (must equal the asked ID, else treated as absent) and `Config.Volumes` (object; its keys). 404 means absent |
//! | `create` | `POST /v1.47/containers/create?name=<name>&platform=` | body below | `Id` (64 lower-case hex), `Warnings` |
//! | `start` | `POST /v1.47/containers/<full id>/start` | — | status only (204, or 304 if already started) |
//! | `inspect` | `GET /v1.47/containers/<name or id>/json` | — | see below; 404 means absent |
//! | `list` | `GET /v1.47/containers/json?all=true&size=false&filters={"label":["org.stratum.node=<node did>"]}` (the `filters` value URL-encoded JSON) | — | each entry's `Id`; then `inspect` by that ID for each (an entry gone by then, 404, is skipped) |
//! | `stop` | `POST /v1.47/containers/<full id>/stop?signal=SIGTERM&t=10` (SIGTERM named, so an image's `STOPSIGNAL` cannot replace it) | — | status only (204, 304 if not running, 404 if gone: all success) |
//! | `kill` | `POST /v1.47/containers/<full id>/kill` (no query: SIGKILL) | — | status only (204; 409 not running and 404 gone are success) |
//! | `remove` | `DELETE /v1.47/containers/<full id>` (no query: no force) | — | status only (204; 404 gone is success; 409 while running is a refusal) |
//!
//! **The create body** (members bollard omits when `None` are never sent):
//!
//! ```text
//! { "User": "65532:65532",
//!   "Env": ["STRATUM_LEASE_SECRET=<64 hex>", "STRATUM_LEASE_DEADLINE=<secs>", "STRATUM_POD=/pods/<owner>/",
//!           "STRATUM_INSTALLATION=<32 hex>", "STRATUM_PERIOD=<n>" (, "STRATUM_PERIOD_START=<secs>", "STRATUM_PERIOD_END=<secs>")],
//!   "Image": "sha256:<64 hex>",
//!   "Labels": { "org.stratum.node": "did:nostr:<hex>", "org.stratum.owner": "<64 hex>", "org.stratum.generation": "<n>",
//!               "org.stratum.installation": "<32 hex>", "org.stratum.lease": "<32 hex>", "org.stratum.profile": "job/1" },
//!   "HostConfig": {
//!     "Memory": <bytes>, "MemorySwap": <same bytes>, "NanoCpus": <millicpus × 10^6>, "PidsLimit": <n>,
//!     "LogConfig": { "Type": "none" }, "NetworkMode": "none", "RestartPolicy": { "Name": "no" },
//!     "Mounts": [ { "Target": "/run/stratum", "Source": "<lease bridge>/<lease>", "Type": "bind", "ReadOnly": true } ],
//!     "CapDrop": ["ALL"], "CgroupnsMode": "private", "IpcMode": "private", "PidMode": "",
//!     "Privileged": false, "ReadonlyRootfs": true, "SecurityOpt": ["no-new-privileges"],
//!     "Tmpfs": { "/tmp": "size=<tmp bytes>,noexec,nosuid,nodev" } } }
//! ```
//!
//! `HostConfig.Binds` and `HostConfig.StorageOpt` are never sent.
//!
//! A job with a workspace has a second mount,
//! `{ "Target": "/workspace", "Source": "<workspace source>/<slot>", "Type": "bind", "ReadOnly": <mode is read> }`,
//! and the label `"org.stratum.slot": "<slot>"`.
//!
//! **A one-off container's create body** (a wipe or a check on one slot)
//! differs from a job's in these members only: `"Cmd": ["wipe-slot"]` or
//! `["check-slot"]` (a job's body has no `Cmd`); `"Env": []`; the labels
//! `org.stratum.node`, `org.stratum.role` (`wipe` or `check`),
//! `org.stratum.slot` and `"org.stratum.profile": "wipe/1"`, and no owner,
//! generation, installation or lease label; exactly two mounts,
//! `<workspace source>/<slot>` at `/workspace` (`"ReadOnly": true` for a
//! check, which only reads; `false` for a wipe) and
//! `<workspace source>/markers/reports/<slot>.json` at
//! `/run/stratum-wipe/report.json` (read-write); `"Tmpfs": {}`; and fixed limits (1 CPU,
//! 256 MiB with no swap, 64 processes).
//!
//! A runner configured with member directories (`--workspace-auth-root`,
//! `--workspace-cache-root`, `--workspace-member-skills-root`) gives a wipe
//! container, and the check container of a reserve, one more mount for
//! each: `<root>/<slot>` at `/run/stratum-wipe/member/auth`,
//! `/run/stratum-wipe/member/cache` or
//! `/run/stratum-wipe/member/member-skills`, in that order, with the
//! slot's `"ReadOnly"`; and the command becomes
//! `["wipe-slot", "--member-dirs", "<names, comma-separated>"]` (or
//! `check-slot`). Nothing else differs, and with none configured the body
//! is the one above, byte for byte. The check container that compares the
//! daemon's view of a slot before a job mounts it never has them.
//!
//! **`DeviceRequests`** is sent only for a workspace worker on a runner
//! given `--workspace-gpu` ([`crate::cdi`]): exactly one entry,
//! `{ "Driver": "cdi", "DeviceIDs": ["<vendor.tld/class=name>", ...] }`,
//! as `docker run --device <cdi name>` sends it. No other body ever has it.
//!
//! **The inspect answer** is read for `Id`, `Name` (a leading `/` is
//! dropped), `Image`, `State.Status` (`created`; `running`, `paused`,
//! `restarting`, `stopping`; `exited`, `stopped`, `dead`, `removing`), `State.ExitCode`,
//! `State.StartedAt` (RFC 3339; `0001-01-01T00:00:00Z` means never
//! started), `Config.User`, `Config.Labels`, `Config.Image`,
//! `ResolvConfPath`, `HostnamePath`, `HostsPath`, the top-level `Mounts`
//! (`Type`, `Source`, `Destination`, `RW`) and `HostConfig`'s `ReadonlyRootfs`,
//! `CapAdd`, `CapDrop`, `SecurityOpt`, `Privileged`, `Devices`,
//! `DeviceRequests`, `NetworkMode`, `PidMode`, `IpcMode`, `CgroupnsMode`, `Mounts`, `Binds`,
//! `StorageOpt`, `Tmpfs`, `Memory`, `MemorySwap`, `PidsLimit`, `NanoCpus`,
//! `LogConfig.Type` and `RestartPolicy.Name`. `Config.Env` is dropped as
//! soon as the answer is parsed.
//!
//! Daemon error messages are never kept: a failure becomes a
//! [`BackendError`] with the HTTP status at most, because a daemon message
//! could echo part of the request.
//!
//! bollard logs request and response bodies through the `log` crate at
//! `debug` and `trace` level. The runner installs no `log` logger and no
//! `tracing-log` bridge, so those records go nowhere; adding either would
//! write the lease secret to the log.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bollard::errors::Error as BollardError;
use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use bollard::models::{
    ContainerCreateBody, ContainerInspectResponse, ContainerStateStatusEnum, DeviceRequest,
    HostConfig, HostConfigCgroupnsModeEnum, HostConfigLogConfig, Mount, MountBindOptions,
    MountBindOptionsPropagationEnum, MountType, ResourcesUlimits, RestartPolicy,
    RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptions, InspectContainerOptions, InspectImageOptions, KillContainerOptions,
    ListContainersOptions, ListImagesOptions, RemoveContainerOptions, StartContainerOptions,
    StopContainerOptions,
};
use bollard::{ClientVersion, Docker};
use futures_util::StreamExt as _;
use stratum_node_core::{DidNostr, ImageId};
use stratum_work_wire::runner::{
    ContainerState, DaemonInfo, ImageFacts, LABEL_NODE, LABEL_ROLE, ROLE_WORKSPACE,
};

use crate::backend::{
    BackendError, BindOptions, ContainerFacts, ContainerHandle, ContainerId, ContainerSpec,
    ExecSpec, ListedWorker, PtySession, RuntimeBackend,
};
use crate::profile::normalise;
use crate::time::parse_rfc3339;

/// The Engine API version every request names. Docker 29 accepts 1.44 and
/// later; 1.47 (Docker 27) has every member the runner sends and reads.
pub const DOCKER_API_VERSION: ClientVersion = ClientVersion {
    major_version: 1,
    minor_version: 47,
};

/// The per-request timeout given to bollard, in seconds. A stop waits up to
/// the 10 s grace, so this is well above it.
const REQUEST_TIMEOUT_SECS: u64 = 60;

/// The [`RuntimeBackend`] on a Docker Engine API Unix socket.
#[derive(Clone)]
pub struct DockerBackend {
    docker: Docker,
    socket: PathBuf,
}

impl fmt::Debug for DockerBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DockerBackend")
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

impl DockerBackend {
    /// A backend on the daemon socket at `socket`. Nothing is sent until the
    /// first call.
    ///
    /// # Errors
    ///
    /// [`BackendError::Unreachable`] if the socket path does not exist.
    pub fn connect(socket: &Path) -> Result<Self, BackendError> {
        let path = socket.to_str().ok_or(BackendError::Unreachable)?;
        let docker = Docker::connect_with_unix(path, REQUEST_TIMEOUT_SECS, &DOCKER_API_VERSION)
            .map_err(|_| BackendError::Unreachable)?;
        Ok(Self {
            docker,
            socket: socket.to_path_buf(),
        })
    }

    /// The daemon socket path.
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

/// Maps a bollard error to a category, dropping any daemon message.
fn category(err: &BollardError) -> BackendError {
    match err {
        BollardError::DockerResponseServerError { status_code, .. } => BackendError::Refused {
            status: *status_code,
        },
        BollardError::JsonDataError { .. } | BollardError::JsonSerdeError { .. } => {
            BackendError::Malformed
        }
        _ => BackendError::Unreachable,
    }
}

/// The spec's bind source a create refusal says does not exist, if it says
/// so: status 400, the daemon's "bind source path does not exist" wording,
/// and a source the spec itself holds. The daemon's text is only matched,
/// never kept or passed on. Written from the daemon's documented wording; not
/// yet run against a live daemon.
fn missing_mount_source(err: &BollardError, spec: &ContainerSpec) -> Option<String> {
    let BollardError::DockerResponseServerError {
        status_code: 400,
        message,
    } = err
    else {
        return None;
    };
    // The path is what follows the last "does not exist: "; it must equal
    // one of the spec's own sources, so a source that merely prefixes the
    // missing one is never named.
    let (_, named) = message.rsplit_once("bind source path does not exist: ")?;
    let named = named.trim();
    spec.mounts
        .iter()
        .find(|mount| mount.source == named)
        .map(|mount| mount.source.clone())
}

/// `true` for a daemon refusal with one of `statuses`.
fn refused_with(err: &BollardError, statuses: &[u16]) -> bool {
    matches!(err, BollardError::DockerResponseServerError { status_code, .. } if statuses.contains(status_code))
}

/// A bind's `BindOptions`: none for the daemon's default, so every mount
/// but a project mount is sent exactly as before; private and
/// non-recursive for a project mount. `ReadOnlyForceRecursive` is never
/// set: the daemon refuses it beside `NonRecursive`.
fn bind_options(options: BindOptions) -> Option<MountBindOptions> {
    match options {
        BindOptions::Default => None,
        BindOptions::PrivateNonRecursive => Some(MountBindOptions {
            propagation: Some(MountBindOptionsPropagationEnum::PRIVATE),
            non_recursive: Some(true),
            ..MountBindOptions::default()
        }),
    }
}

/// Translates a spec into the Engine API's create body. Every member comes
/// from the spec; nothing else is set.
pub(crate) fn create_body(spec: &ContainerSpec) -> ContainerCreateBody {
    let mounts = spec
        .mounts
        .iter()
        .map(|mount| Mount {
            target: Some(mount.target.clone()),
            source: Some(mount.source.clone()),
            typ: Some(MountType::BIND),
            read_only: Some(mount.read_only),
            bind_options: bind_options(mount.options),
            ..Mount::default()
        })
        .collect();
    let cgroupns = if spec.cgroupns_mode == "private" {
        HostConfigCgroupnsModeEnum::PRIVATE
    } else {
        HostConfigCgroupnsModeEnum::HOST
    };
    let restart = if spec.restart_policy == "no" {
        RestartPolicyNameEnum::NO
    } else {
        RestartPolicyNameEnum::EMPTY
    };
    let host_config = HostConfig {
        memory: Some(spec.memory),
        memory_swap: Some(spec.memory_swap),
        nano_cpus: Some(spec.nano_cpus),
        pids_limit: Some(spec.pids_limit),
        log_config: Some(HostConfigLogConfig {
            typ: Some(spec.log_driver.clone()),
            config: None,
        }),
        network_mode: Some(spec.network_mode.clone()),
        restart_policy: Some(RestartPolicy {
            name: Some(restart),
            maximum_retry_count: None,
        }),
        mounts: Some(mounts),
        cap_drop: Some(spec.cap_drop.clone()),
        cgroupns_mode: Some(cgroupns),
        ipc_mode: Some(spec.ipc_mode.clone()),
        pid_mode: Some(spec.pid_mode.clone()),
        privileged: Some(false),
        readonly_rootfs: Some(spec.readonly_rootfs),
        security_opt: Some(spec.security_opt.clone()),
        tmpfs: Some(
            spec.tmpfs
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        extra_hosts: (!spec.extra_hosts.is_empty()).then(|| spec.extra_hosts.clone()),
        // CDI devices go through the daemon's `cdi` driver, which resolves
        // each name against its own specification files: no host path, no
        // `Devices` entry and no capability is sent.
        device_requests: (!spec.cdi_devices.is_empty()).then(|| {
            vec![DeviceRequest {
                driver: Some(crate::cdi::CDI_DRIVER.to_owned()),
                device_ids: Some(spec.cdi_devices.clone()),
                ..DeviceRequest::default()
            }]
        }),
        ulimits: spec.nofile.map(|n| {
            vec![ResourcesUlimits {
                name: Some("nofile".to_owned()),
                soft: Some(n),
                hard: Some(n),
            }]
        }),
        ..HostConfig::default()
    };
    ContainerCreateBody {
        user: Some(spec.user.clone()),
        env: Some(
            spec.env
                .expose()
                .iter()
                .map(|var| var.as_str().to_owned())
                .collect(),
        ),
        image: Some(spec.image.as_str().to_owned()),
        // Sent only for a one-off container: without it the image's own
        // command runs, as a job's must.
        cmd: (!spec.cmd.is_empty()).then(|| spec.cmd.clone()),
        // Sent only for a held job: the start gate shim.
        entrypoint: (!spec.entrypoint.is_empty()).then(|| spec.entrypoint.clone()),
        labels: Some(
            spec.labels
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        // Disable any HEALTHCHECK baked into the image: Docker passes the
        // container's environment (including STRATUM_LEASE_SECRET) to health
        // checks and keeps their output in inspectable health history even
        // when the log driver is `none`.
        healthcheck: Some(bollard::models::HealthConfig {
            test: Some(vec!["NONE".to_owned()]),
            ..bollard::models::HealthConfig::default()
        }),
        host_config: Some(host_config),
        ..ContainerCreateBody::default()
    }
}

/// Reads the facts the runner needs from an inspect answer, dropping
/// `Config.Env` first.
fn facts(mut inspect: ContainerInspectResponse) -> Result<ContainerFacts, BackendError> {
    if let Some(config) = inspect.config.as_mut() {
        config.env = None;
    }
    let id = inspect
        .id
        .as_deref()
        .and_then(ContainerId::parse)
        .ok_or(BackendError::Malformed)?;
    let name = inspect
        .name
        .as_deref()
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_owned();
    let labels: BTreeMap<String, String> = inspect
        .config
        .as_ref()
        .and_then(|config| config.labels.clone())
        .unwrap_or_default()
        .into_iter()
        .collect();
    let status = inspect.state.as_ref().and_then(|state| state.status);
    let state = match status {
        Some(ContainerStateStatusEnum::CREATED) => ContainerState::Created,
        Some(
            ContainerStateStatusEnum::RUNNING
            | ContainerStateStatusEnum::PAUSED
            | ContainerStateStatusEnum::RESTARTING
            | ContainerStateStatusEnum::STOPPING,
        ) => ContainerState::Running,
        Some(
            ContainerStateStatusEnum::EXITED
            | ContainerStateStatusEnum::DEAD
            | ContainerStateStatusEnum::REMOVING
            | ContainerStateStatusEnum::STOPPED,
        ) => ContainerState::Exited,
        Some(ContainerStateStatusEnum::EMPTY) | None => return Err(BackendError::Malformed),
    };
    let exit_code = match state {
        ContainerState::Exited => inspect.state.as_ref().and_then(|s| s.exit_code),
        _ => None,
    };
    let started_at = inspect
        .state
        .as_ref()
        .and_then(|s| s.started_at.as_deref())
        .and_then(parse_rfc3339);
    let value = serde_json::to_value(&inspect).map_err(|_| BackendError::Malformed)?;
    let profile = normalise(&value).map_err(|_| BackendError::Malformed)?;
    Ok(ContainerFacts {
        id,
        name,
        labels,
        state,
        exit_code,
        started_at,
        profile,
    })
}

impl RuntimeBackend for DockerBackend {
    async fn info(&self) -> Result<DaemonInfo, BackendError> {
        let info = self.docker.info().await.map_err(|e| category(&e))?;
        let cgroup_version = info
            .cgroup_version
            .map(|v| v.to_string())
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        Ok(DaemonInfo {
            version: info.server_version.unwrap_or_default(),
            cgroup_version,
            cgroup_driver: info
                .cgroup_driver
                .map(|d| d.to_string())
                .unwrap_or_default(),
            live_restore: info.live_restore_enabled.unwrap_or(false),
            security_options: info.security_options.unwrap_or_default(),
        })
    }

    async fn data_root(&self) -> Result<Option<String>, BackendError> {
        let info = self.docker.info().await.map_err(|e| category(&e))?;
        Ok(info.docker_root_dir.filter(|root| !root.is_empty()))
    }

    async fn image(&self, id: &ImageId) -> Result<Option<ImageFacts>, BackendError> {
        match self
            .docker
            .inspect_image(id.as_str(), None::<InspectImageOptions>)
            .await
        {
            Ok(image) => {
                if image.id.as_deref() != Some(id.as_str()) {
                    return Ok(None);
                }
                let config = image.config.unwrap_or_default();
                let mut volumes = config.volumes.unwrap_or_default();
                volumes.sort();
                // Docker answers `null` for an image with neither.
                let entrypoint = config.entrypoint.unwrap_or_default();
                let cmd = config.cmd.unwrap_or_default();
                Ok(Some(ImageFacts {
                    image_id: id.clone(),
                    volumes,
                    entrypoint,
                    cmd,
                }))
            }
            Err(err) if refused_with(&err, &[404]) => Ok(None),
            Err(err) => Err(category(&err)),
        }
    }

    async fn images(&self) -> Result<Vec<ImageId>, BackendError> {
        let images = self
            .docker
            .list_images(None::<ListImagesOptions>)
            .await
            .map_err(|e| category(&e))?;
        let mut ids: Vec<ImageId> = images
            .iter()
            .filter_map(|image| image.id.parse::<ImageId>().ok())
            .collect();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids.dedup();
        Ok(ids)
    }

    async fn create(&self, spec: &ContainerSpec) -> Result<ContainerHandle, BackendError> {
        let options = CreateContainerOptions {
            name: Some(spec.name.clone()),
            platform: String::new(),
        };
        let created = self
            .docker
            .create_container(Some(options), create_body(spec))
            .await
            .map_err(|e| {
                missing_mount_source(&e, spec).map_or_else(
                    || category(&e),
                    |host_path| BackendError::MountSourceMissing { host_path },
                )
            })?;
        let id = ContainerId::parse(&created.id).ok_or(BackendError::Malformed)?;
        Ok(ContainerHandle { id })
    }

    async fn start(&self, id: &ContainerId) -> Result<(), BackendError> {
        self.docker
            .start_container(id.as_str(), None::<StartContainerOptions>)
            .await
            .map(|_| ())
            .map_err(|e| category(&e))
    }

    async fn inspect(&self, name: &str) -> Result<Option<ContainerFacts>, BackendError> {
        match self
            .docker
            .inspect_container(name, None::<InspectContainerOptions>)
            .await
        {
            Ok(inspect) => facts(inspect).map(Some),
            Err(err) if refused_with(&err, &[404]) => Ok(None),
            Err(err) => Err(category(&err)),
        }
    }

    async fn list(&self, node: &DidNostr) -> Result<Vec<ContainerFacts>, BackendError> {
        let filters = HashMap::from([("label".to_owned(), vec![format!("{LABEL_NODE}={node}")])]);
        let options = ListContainersOptions {
            all: true,
            limit: None,
            size: false,
            filters: Some(filters),
        };
        let summaries = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|e| category(&e))?;
        let mut out = Vec::with_capacity(summaries.len());
        for summary in summaries {
            let Some(id) = summary.id.as_deref().and_then(ContainerId::parse) else {
                return Err(BackendError::Malformed);
            };
            if let Some(found) = self.inspect(id.as_str()).await? {
                out.push(found);
            }
        }
        Ok(out)
    }

    async fn list_workspaces(&self, node: &DidNostr) -> Result<Vec<ListedWorker>, BackendError> {
        // Two `label` values: the daemon answers only containers carrying
        // both, so a job, a one-off or another node's container is never
        // inspected here.
        let filters = HashMap::from([(
            "label".to_owned(),
            vec![
                format!("{LABEL_NODE}={node}"),
                format!("{LABEL_ROLE}={ROLE_WORKSPACE}"),
            ],
        )]);
        let options = ListContainersOptions {
            all: true,
            limit: None,
            size: false,
            filters: Some(filters),
        };
        let summaries = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(|e| category(&e))?;
        let mut out = Vec::with_capacity(summaries.len());
        for summary in summaries {
            let Some(id) = summary.id.as_deref().and_then(ContainerId::parse) else {
                return Err(BackendError::Malformed);
            };
            match self.inspect(id.as_str()).await {
                Ok(Some(found)) => out.push(ListedWorker::Read(Box::new(found))),
                Ok(None) => {}
                Err(_) => out.push(ListedWorker::Unreadable {
                    name: summary
                        .names
                        .as_ref()
                        .and_then(|names| names.first())
                        .map(|name| name.trim_start_matches('/').to_owned())
                        .unwrap_or_default(),
                    labels: summary.labels.unwrap_or_default().into_iter().collect(),
                    id,
                }),
            }
        }
        Ok(out)
    }

    async fn stop(&self, id: &ContainerId, grace: Duration) -> Result<(), BackendError> {
        let options = StopContainerOptions {
            signal: Some("SIGTERM".to_owned()),
            t: Some(i32::try_from(grace.as_secs()).unwrap_or(i32::MAX)),
        };
        match self.docker.stop_container(id.as_str(), Some(options)).await {
            Ok(_) => Ok(()),
            Err(err) if refused_with(&err, &[404]) => Ok(()),
            Err(err) => Err(category(&err)),
        }
    }

    async fn kill(&self, id: &ContainerId) -> Result<(), BackendError> {
        match self
            .docker
            .kill_container(id.as_str(), None::<KillContainerOptions>)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if refused_with(&err, &[404, 409]) => Ok(()),
            Err(err) => Err(category(&err)),
        }
    }

    async fn remove(&self, id: &ContainerId) -> Result<(), BackendError> {
        match self
            .docker
            .remove_container(id.as_str(), None::<RemoveContainerOptions>)
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if refused_with(&err, &[404]) => Ok(()),
            Err(err) => Err(category(&err)),
        }
    }

    async fn force_remove(&self, id: &ContainerId) -> Result<(), BackendError> {
        let options = RemoveContainerOptions {
            force: true,
            ..RemoveContainerOptions::default()
        };
        match self
            .docker
            .remove_container(id.as_str(), Some(options))
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if refused_with(&err, &[404]) => Ok(()),
            Err(err) => Err(category(&err)),
        }
    }

    async fn exec_pty(
        &self,
        id: &ContainerId,
        spec: &ExecSpec,
    ) -> Result<PtySession, BackendError> {
        let created = self
            .docker
            .create_exec(
                id.as_str(),
                CreateExecOptions {
                    attach_stdin: Some(true),
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    tty: Some(true),
                    user: Some(spec.user.clone()),
                    working_dir: Some(spec.working_dir.clone()),
                    env: Some(spec.env.clone()),
                    cmd: Some(spec.cmd.clone()),
                    privileged: Some(false),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| category(&e))?;
        let started = self
            .docker
            .start_exec(
                &created.id,
                Some(StartExecOptions {
                    detach: false,
                    tty: true,
                    output_capacity: None,
                }),
            )
            .await
            .map_err(|e| category(&e))?;
        match started {
            StartExecResults::Attached { output, input } => {
                let output = output.map(|item| match item {
                    Ok(chunk) => Ok(chunk.into_bytes().to_vec()),
                    Err(err) => Err(category(&err)),
                });
                Ok(PtySession {
                    exec_id: created.id,
                    output: Box::pin(output),
                    input,
                })
            }
            StartExecResults::Detached => Err(BackendError::Malformed),
        }
    }

    async fn resize_exec(&self, exec_id: &str, cols: u16, rows: u16) -> Result<(), BackendError> {
        self.docker
            .resize_exec(
                exec_id,
                ResizeExecOptions {
                    width: cols,
                    height: rows,
                },
            )
            .await
            .map_err(|e| category(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BindMount, BindOptions, SpecEnv};

    #[test]
    fn a_missing_bind_source_is_named_only_from_the_specs_own_mounts() {
        let spec = spec();
        let refusal = |status_code, message: &str| BollardError::DockerResponseServerError {
            status_code,
            message: message.to_owned(),
        };
        let said = "invalid mount config for type \"bind\": bind source path does not exist: /bridge/lease";
        assert_eq!(
            missing_mount_source(&refusal(400, said), &spec).as_deref(),
            Some("/bridge/lease")
        );
        // Another status, other wording, or a path the spec does not hold.
        assert_eq!(missing_mount_source(&refusal(500, said), &spec), None);
        assert_eq!(missing_mount_source(&refusal(400, "bad"), &spec), None);
        // A source that only prefixes the missing path is not the one named.
        assert_eq!(
            missing_mount_source(
                &refusal(400, "bind source path does not exist: /bridge/lease/sub"),
                &spec
            ),
            None
        );
        assert_eq!(
            missing_mount_source(
                &refusal(400, "bind source path does not exist: /elsewhere"),
                &spec
            ),
            None
        );
    }

    fn spec() -> ContainerSpec {
        ContainerSpec {
            name: "stratum-x".to_owned(),
            image: format!("sha256:{}", "ab".repeat(32))
                .parse()
                .expect("an image id"),
            labels: BTreeMap::from([("org.stratum.lease".to_owned(), "1".to_owned())]),
            env: SpecEnv::new(vec![zeroize::Zeroizing::new("STRATUM_PERIOD=1".to_owned())]),
            cmd: Vec::new(),
            entrypoint: Vec::new(),
            user: "65532:65532".to_owned(),
            readonly_rootfs: true,
            cap_drop: vec!["ALL".to_owned()],
            security_opt: vec!["no-new-privileges".to_owned()],
            network_mode: "none".to_owned(),
            ipc_mode: "private".to_owned(),
            pid_mode: String::new(),
            cgroupns_mode: "private".to_owned(),
            mounts: vec![BindMount {
                source: "/bridge/lease".to_owned(),
                target: "/run/stratum".to_owned(),
                read_only: true,
                options: BindOptions::Default,
            }],
            tmpfs: BTreeMap::from([("/tmp".to_owned(), "size=1,noexec,nosuid,nodev".to_owned())]),
            memory: 1024,
            memory_swap: 1024,
            pids_limit: 8,
            nano_cpus: 1_000_000_000,
            log_driver: "none".to_owned(),
            restart_policy: "no".to_owned(),
            extra_hosts: Vec::new(),
            nofile: None,
            cdi_devices: Vec::new(),
        }
    }

    #[test]
    fn e3b_13_the_create_body_uses_mounts_of_type_bind_and_never_binds_or_storage_opt() {
        let body = serde_json::to_value(create_body(&spec())).expect("serialises");
        let host = &body["HostConfig"];
        assert!(host.get("Binds").is_none(), "Binds is never sent: {host}");
        assert!(host.get("StorageOpt").is_none(), "StorageOpt is never sent");
        assert_eq!(host["Mounts"][0]["Type"], "bind", "a bind mount");
        assert_eq!(host["Mounts"][0]["ReadOnly"], true, "read-only");
        assert_eq!(
            host["Mounts"].as_array().map(Vec::len),
            Some(1),
            "one mount"
        );
        assert_eq!(host["LogConfig"]["Type"], "none", "logging off");
        assert_eq!(host["NetworkMode"], "none", "no network");
        assert_eq!(host["RestartPolicy"]["Name"], "no", "no restart policy");
        assert_eq!(host["MemorySwap"], host["Memory"], "no swap");
        assert_eq!(body["User"], "65532:65532", "the fixed user");
        assert_eq!(
            body["Healthcheck"]["Test"],
            serde_json::json!(["NONE"]),
            "image healthcheck disabled so lease secret cannot leak into inspect history"
        );
    }

    /// PM13: a project bind is sent with `BindOptions` private and
    /// non-recursive and `ReadOnly` from its mode; every other mount is sent
    /// without `BindOptions`, as before.
    #[test]
    fn pm13_a_project_bind_carries_private_non_recursive_bind_options() {
        let mut spec = spec();
        for (source, target, read_only) in [
            ("/srv/projects/example", "/srv/projects/example", true),
            ("/srv/projects/tools", "/mnt/tools", false),
        ] {
            spec.mounts.push(BindMount {
                source: source.to_owned(),
                target: target.to_owned(),
                read_only,
                options: BindOptions::PrivateNonRecursive,
            });
        }
        let body = serde_json::to_value(create_body(&spec)).expect("serialises");
        assert_eq!(
            body["HostConfig"]["Mounts"],
            serde_json::json!([
                {"Target": "/run/stratum", "Source": "/bridge/lease", "Type": "bind",
                 "ReadOnly": true},
                {"Target": "/srv/projects/example", "Source": "/srv/projects/example",
                 "Type": "bind", "ReadOnly": true,
                 "BindOptions": {"Propagation": "private", "NonRecursive": true}},
                {"Target": "/mnt/tools", "Source": "/srv/projects/tools", "Type": "bind",
                 "ReadOnly": false,
                 "BindOptions": {"Propagation": "private", "NonRecursive": true}},
            ])
        );
    }

    #[test]
    fn e3b_29_the_create_body_names_a_command_only_for_a_one_off_container() {
        let job = serde_json::to_value(create_body(&spec())).expect("serialises");
        assert!(
            job.get("Cmd").is_none(),
            "a job's body has no Cmd, so the image's own command runs: {job}"
        );
        assert!(
            job.get("Entrypoint").is_none(),
            "an ungated job's body has no Entrypoint either: {job}"
        );
        let mut oneoff = spec();
        oneoff.cmd = vec!["wipe-slot".to_owned()];
        let body = serde_json::to_value(create_body(&oneoff)).expect("serialises");
        assert_eq!(
            body["Cmd"],
            serde_json::json!(["wipe-slot"]),
            "a one-off container runs the runner's subcommand"
        );
        assert!(
            body.get("Entrypoint").is_none(),
            "the image's entry point is never replaced"
        );
        // Issue 129, on purpose: a held job's body carries both, the gate as
        // the entrypoint and the image's own command as its arguments.
        let mut gated = spec();
        gated.entrypoint = vec!["/.stratum/gate".to_owned()];
        gated.cmd = vec!["/app/run".to_owned(), "--serve".to_owned()];
        let body = serde_json::to_value(create_body(&gated)).expect("serialises");
        assert_eq!(
            body["Entrypoint"],
            serde_json::json!(["/.stratum/gate"]),
            "the gate is the entrypoint"
        );
        assert_eq!(
            body["Cmd"],
            serde_json::json!(["/app/run", "--serve"]),
            "the image's own command follows"
        );
    }

    /// The create body of a one-off container, as canonical JSON (members
    /// in name order), so two bodies can be compared byte for byte.
    fn canonical_body(spec: &ContainerSpec) -> String {
        serde_json::to_value(create_body(spec))
            .expect("serialises")
            .to_string()
    }

    fn oneoff(
        role: stratum_work_wire::runner::SlotRole,
        member_dirs: &[(crate::wipe::MemberDir, String)],
    ) -> ContainerSpec {
        let image: stratum_node_core::ImageId = format!("sha256:{}", "09".repeat(32))
            .parse()
            .expect("an image id");
        let sources = crate::profile::OneOffSources {
            slot: "/srv/stratum/workspaces/slot1",
            report: "/srv/stratum/workspaces/markers/reports/slot1.json",
            member_dirs,
        };
        crate::profile::oneoff_spec(&crate::tests::node(), role, "slot1", &image, sources)
    }

    /// The bodies below were recorded from the runner as it was before a
    /// wipe knew of member directories. A runner configured with none must
    /// go on sending exactly them.
    #[test]
    fn e3b_29_a_one_off_container_without_member_directories_has_the_create_body_of_before() {
        use stratum_work_wire::runner::SlotRole;

        const WIPE: &str = r#"{"Cmd":["wipe-slot"],"Env":[],"Healthcheck":{"Test":["NONE"]},"HostConfig":{"CapDrop":["ALL"],"CgroupnsMode":"private","IpcMode":"private","LogConfig":{"Type":"none"},"Memory":268435456,"MemorySwap":268435456,"Mounts":[{"ReadOnly":false,"Source":"/srv/stratum/workspaces/slot1","Target":"/workspace","Type":"bind"},{"ReadOnly":false,"Source":"/srv/stratum/workspaces/markers/reports/slot1.json","Target":"/run/stratum-wipe/report.json","Type":"bind"}],"NanoCpus":1000000000,"NetworkMode":"none","PidMode":"","PidsLimit":64,"Privileged":false,"ReadonlyRootfs":true,"RestartPolicy":{"Name":"no"},"SecurityOpt":["no-new-privileges"],"Tmpfs":{}},"Image":"sha256:0909090909090909090909090909090909090909090909090909090909090909","Labels":{"org.stratum.node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","org.stratum.profile":"wipe/1","org.stratum.role":"wipe","org.stratum.slot":"slot1"},"User":"65532:65532"}"#;
        const CHECK: &str = r#"{"Cmd":["check-slot"],"Env":[],"Healthcheck":{"Test":["NONE"]},"HostConfig":{"CapDrop":["ALL"],"CgroupnsMode":"private","IpcMode":"private","LogConfig":{"Type":"none"},"Memory":268435456,"MemorySwap":268435456,"Mounts":[{"ReadOnly":true,"Source":"/srv/stratum/workspaces/slot1","Target":"/workspace","Type":"bind"},{"ReadOnly":false,"Source":"/srv/stratum/workspaces/markers/reports/slot1.json","Target":"/run/stratum-wipe/report.json","Type":"bind"}],"NanoCpus":1000000000,"NetworkMode":"none","PidMode":"","PidsLimit":64,"Privileged":false,"ReadonlyRootfs":true,"RestartPolicy":{"Name":"no"},"SecurityOpt":["no-new-privileges"],"Tmpfs":{}},"Image":"sha256:0909090909090909090909090909090909090909090909090909090909090909","Labels":{"org.stratum.node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","org.stratum.profile":"wipe/1","org.stratum.role":"check","org.stratum.slot":"slot1"},"User":"65532:65532"}"#;
        assert_eq!(
            canonical_body(&oneoff(SlotRole::Wipe, &[])),
            WIPE,
            "the wipe container"
        );
        assert_eq!(
            canonical_body(&oneoff(SlotRole::Check, &[])),
            CHECK,
            "the check container"
        );
    }

    /// With member directories the body differs from that one in two
    /// members only: the command names them, and each is one more mount.
    #[test]
    fn e3b_29_member_directories_add_only_their_mounts_and_their_names_to_the_command() {
        use stratum_work_wire::runner::SlotRole;

        use crate::wipe::MemberDir;

        let dirs = [
            (MemberDir::Auth, "/var/lib/stratum-auth/slot1".to_owned()),
            (
                MemberDir::MemberSkills,
                "/var/lib/stratum-skills-member/slot1".to_owned(),
            ),
        ];
        for (role, command, read_only) in [
            (SlotRole::Wipe, "wipe-slot", false),
            (SlotRole::Check, "check-slot", true),
        ] {
            let plain = serde_json::to_value(create_body(&oneoff(role, &[]))).expect("serialises");
            let with = serde_json::to_value(create_body(&oneoff(role, &dirs))).expect("serialises");
            assert_eq!(
                with["Cmd"],
                serde_json::json!([command, "--member-dirs", "auth,member-skills"]),
                "{command}: told which directories it was given"
            );
            let mounts = with["HostConfig"]["Mounts"].as_array().expect("mounts");
            assert_eq!(
                mounts[..2],
                plain["HostConfig"]["Mounts"].as_array().expect("mounts")[..],
                "{command}: the slot and the report first, as before"
            );
            assert_eq!(
                mounts[2..],
                [
                    serde_json::json!({ "Type": "bind", "ReadOnly": read_only,
                        "Source": "/var/lib/stratum-auth/slot1",
                        "Target": "/run/stratum-wipe/member/auth" }),
                    serde_json::json!({ "Type": "bind", "ReadOnly": read_only,
                        "Source": "/var/lib/stratum-skills-member/slot1",
                        "Target": "/run/stratum-wipe/member/member-skills" }),
                ],
                "{command}: each directory at its fixed path, written only by a wipe"
            );
            // Everything else is the body of before.
            let mut rest = with.clone();
            rest["Cmd"] = plain["Cmd"].clone();
            rest["HostConfig"]["Mounts"] = plain["HostConfig"]["Mounts"].clone();
            assert_eq!(rest, plain, "{command}: nothing else changed");
            assert!(
                with["HostConfig"].get("Binds").is_none(),
                "Binds is never sent"
            );
        }
    }
}
