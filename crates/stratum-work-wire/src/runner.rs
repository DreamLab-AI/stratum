//! `runner.sock`: the runner's routes, their bodies, and a blocking client.
//!
//! | Route | Request | Answer |
//! |---|---|---|
//! | `GET /v1/info` | — | [`Info`] |
//! | `GET /v1/images/{image_id}` | — | [`ImageFacts`]; 404 `image_absent` |
//! | `POST /v1/containers` | [`CreateRequest`] | [`Created`]; 400 `bad_request` (field named, value never echoed); 409 `image_absent`, `image_has_volumes`, `container_identity_conflict`, `create_expired` |
//! | `POST /v1/containers/{lease}/stop` | — | [`Stopped`]; 404 `not_found` |
//! | `POST /v1/owners/{pk}/stop` | — | [`OwnerStopped`] |
//! | `GET /v1/containers[?owner=<pk>]` | — | [`ContainerList`]; without `owner`, every container carrying the node's label |
//! | `DELETE /v1/containers/{lease}` | — | `{}`; 409 `conflict` while running |
//!
//! Errors are `{"error":{"code","message","field"?}}` ([`WireError`]). The
//! socket speaks HTTP/1.1 with JSON bodies, one request per connection.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use stratum_node_core::{
    DidNostr, ImageId, InstallationId, JobLimits, PodPath, UnixTime, WorkspaceMode,
};
use zeroize::Zeroizing;

use crate::http;
use crate::ids::{hex_pk, BootId};
use crate::lease::{secret_serde, LeaseId, LeaseSecret, MonoNanos, LEASE_SECRET_ENV};

/// The runner socket's path inside the runner container.
pub const RUNNER_SOCKET_PATH: &str = "/run/runner/runner.sock";

/// The default time a [`RunnerClient`] allows one call.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// The label naming the node's DID; the runner acts only on containers
/// carrying its own.
pub const LABEL_NODE: &str = "org.stratum.node";
/// The label naming the owner, as 64 hex digits.
pub const LABEL_OWNER: &str = "org.stratum.owner";
/// The label naming the owner's generation.
pub const LABEL_GENERATION: &str = "org.stratum.generation";
/// The label naming the installation.
pub const LABEL_INSTALLATION: &str = "org.stratum.installation";
/// The label naming the lease.
pub const LABEL_LEASE: &str = "org.stratum.lease";
/// The label naming the profile version.
pub const LABEL_PROFILE: &str = "org.stratum.profile";
/// The versioned job profile the runner applies.
pub const PROFILE_VERSION: &str = "job/1";

/// The runner's error codes that are not in `stratum_node_core::ErrorCode`.
/// The shared ones (`image_absent`, `image_has_volumes`,
/// `container_identity_conflict`, `create_expired`) are taken from there.
pub mod codes {
    /// 400: the request breaks the grammar or the body's shape; `field`
    /// names the member, and the value is never echoed.
    pub const BAD_REQUEST: &str = "bad_request";
    /// 404: no route, or no container of this node for that lease.
    pub const NOT_FOUND: &str = "not_found";
    /// 409: the container is running and cannot be removed.
    pub const CONFLICT: &str = "conflict";
    /// 503: the tenant daemon cannot be reached. The outcome of the call
    /// is unknown; it is never evidence that a container is stopped.
    pub const DAEMON_UNAVAILABLE: &str = "daemon_unavailable";
    /// 502: the tenant daemon refused a call, or answered something the
    /// runner cannot read. As with `daemon_unavailable`, the outcome is
    /// unknown.
    pub const DAEMON_ERROR: &str = "daemon_error";
}

/// Returns the container name for `lease` on the node with key `node`:
/// `stratum-<first 16 hex of the node key>-<lease>`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::DidNostr;
/// use stratum_work_wire::lease::LeaseId;
/// use stratum_work_wire::runner::container_name;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let lease = LeaseId::from_bytes([0xab; 16]);
/// assert_eq!(container_name(&node, &lease), format!("stratum-79be667ef9dcbbac-{}", "ab".repeat(16)));
/// # Ok(())
/// # }
/// ```
pub fn container_name(node: &DidNostr, lease: &LeaseId) -> String {
    let key = node.to_hex();
    format!("stratum-{}-{}", &key[..16], lease.to_hex())
}

/// The tenant daemon's facts the runner checks at start.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DaemonInfo {
    /// The daemon's version.
    pub version: String,
    /// The cgroup version; the runner requires 2.
    pub cgroup_version: u32,
    /// The cgroup driver; the runner requires `systemd`.
    pub cgroup_driver: String,
    /// Whether `live-restore` is on; the runner requires it off.
    pub live_restore: bool,
    /// The daemon's security options; the runner requires `seccomp`.
    pub security_options: Vec<String>,
}

/// A workspace slot's marker: the owner and generation it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotMarker {
    /// The owner.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation.
    pub generation: u64,
}

/// One workspace slot (Step 3b-3; the list is empty in 3b-2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotInfo {
    /// The slot's name.
    pub slot: String,
    /// The slot's filesystem size, in bytes.
    pub total_bytes: u64,
    /// The usable size measured at reservation, in bytes.
    pub usable_bytes: Option<u64>,
    /// The slot's marker, if it has one.
    pub marker: Option<SlotMarker>,
}

/// The answer to `GET /v1/info`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::Info;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let info: Info = serde_json::from_str(&format!(
///     r#"{{"boot":"{}","node":"did:nostr:{}","daemon":{{"version":"29.0","cgroup_version":2,
///        "cgroup_driver":"systemd","live_restore":false,"security_options":["name=seccomp"]}},
///        "images":[],"slots":[]}}"#,
///     "01".repeat(16),
///     "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
/// ))?;
/// assert_eq!(info.daemon.cgroup_version, 2);
/// assert!(info.slots.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Info {
    /// The runner's boot identifier.
    pub boot: BootId,
    /// The node DID the runner was started with; the controller refuses a
    /// runner whose node differs from its own.
    pub node: DidNostr,
    /// The tenant daemon's facts.
    pub daemon: DaemonInfo,
    /// The image IDs present on the tenant daemon.
    pub images: Vec<ImageId>,
    /// The workspace slots; empty in Step 3b-2.
    pub slots: Vec<SlotInfo>,
}

/// The answer to `GET /v1/images/{image_id}`: what approval needs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageFacts {
    /// The image.
    pub image_id: ImageId,
    /// The image configuration's `Volumes` entries; approval refuses any.
    pub volumes: Vec<String>,
}

/// The limits of one create, from the manifest with defaults applied.
///
/// # Examples
///
/// ```
/// use stratum_node_core::JobLimits;
/// use stratum_work_wire::runner::RunLimits;
///
/// let limits = RunLimits::from(JobLimits::DEFAULT);
/// assert_eq!(limits.cpus_milli, 1000);
/// assert_eq!(limits.tmp_bytes, 64 * 1024 * 1024);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunLimits {
    /// CPUs, in millicpus: `NanoCpus` is this × 10⁶ and `cpu.max` is
    /// `<this × 100> 100000`.
    pub cpus_milli: u32,
    /// Memory and swap, in bytes; `memory.swap.max` must read 0.
    pub memory_bytes: u64,
    /// Processes.
    pub pids: u64,
    /// The `/tmp` tmpfs size, in bytes; below `memory_bytes`.
    pub tmp_bytes: u64,
}

impl From<JobLimits> for RunLimits {
    fn from(limits: JobLimits) -> Self {
        Self {
            cpus_milli: limits.cpus.get(),
            memory_bytes: limits.memory_bytes,
            pids: limits.pids,
            tmp_bytes: limits.tmp_bytes,
        }
    }
}

/// The job's fixed environment. On the wire it is an object with exactly
/// these upper-case names; any other name is refused by the parser, and a
/// repeated one by serde. `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END`
/// are present only for a scheduled installation.
///
/// `Debug` shows every member but the secret, which prints redacted.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, InstallationId, PodPath, UnixTime};
/// use stratum_work_wire::lease::LeaseSecret;
/// use stratum_work_wire::runner::JobEnv;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let env = JobEnv {
///     lease_secret: LeaseSecret::generate()?,
///     lease_deadline: UnixTime::from_secs(1_800_000_000),
///     pod: PodPath::pod_root(&owner),
///     installation: InstallationId::from_bytes([1; 16]),
///     period: 4,
///     period_start: None,
///     period_end: None,
/// };
/// assert!(!format!("{env:?}").contains(env.lease_secret.expose_hex().as_str()));
/// let vars = env.to_env();
/// assert_eq!(vars.len(), 5);
/// assert!(vars[0].starts_with("STRATUM_LEASE_SECRET="));
/// assert_eq!(vars[2].as_str(), format!("STRATUM_POD=/pods/{}/", owner.to_hex()));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobEnv {
    /// `STRATUM_LEASE_SECRET`.
    #[serde(rename = "STRATUM_LEASE_SECRET", with = "secret_serde")]
    pub lease_secret: LeaseSecret,
    /// `STRATUM_LEASE_DEADLINE`: the lease deadline, Unix seconds.
    #[serde(rename = "STRATUM_LEASE_DEADLINE")]
    pub lease_deadline: UnixTime,
    /// `STRATUM_POD`: the pod's root path, `/pods/<owner hex>/`.
    #[serde(rename = "STRATUM_POD")]
    pub pod: PodPath,
    /// `STRATUM_INSTALLATION`.
    #[serde(rename = "STRATUM_INSTALLATION")]
    pub installation: InstallationId,
    /// `STRATUM_PERIOD`.
    #[serde(rename = "STRATUM_PERIOD")]
    pub period: u64,
    /// `STRATUM_PERIOD_START`: the period's start, Unix seconds; only for a
    /// scheduled installation.
    #[serde(
        rename = "STRATUM_PERIOD_START",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub period_start: Option<UnixTime>,
    /// `STRATUM_PERIOD_END`: the period's end, Unix seconds; only for a
    /// scheduled installation.
    #[serde(
        rename = "STRATUM_PERIOD_END",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub period_end: Option<UnixTime>,
}

impl JobEnv {
    /// Returns the environment as `NAME=value` strings, in the order of the
    /// members, for the container's `Env`. Each string is zeroised when
    /// dropped, because the first carries the secret.
    pub fn to_env(&self) -> Vec<Zeroizing<String>> {
        let mut vars = vec![
            Zeroizing::new(format!(
                "{LEASE_SECRET_ENV}={}",
                self.lease_secret.expose_hex().as_str()
            )),
            Zeroizing::new(format!(
                "STRATUM_LEASE_DEADLINE={}",
                self.lease_deadline.as_secs()
            )),
            Zeroizing::new(format!("STRATUM_POD={}", self.pod.as_str())),
            Zeroizing::new(format!("STRATUM_INSTALLATION={}", self.installation)),
            Zeroizing::new(format!("STRATUM_PERIOD={}", self.period)),
        ];
        if let Some(start) = self.period_start {
            vars.push(Zeroizing::new(format!(
                "STRATUM_PERIOD_START={}",
                start.as_secs()
            )));
        }
        if let Some(end) = self.period_end {
            vars.push(Zeroizing::new(format!(
                "STRATUM_PERIOD_END={}",
                end.as_secs()
            )));
        }
        vars
    }
}

/// A workspace mount (Step 3b-3). In 3b-2 the controller always sends
/// `null`, and the runner refuses any other value with 400, because no slot
/// is in its list.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceMount {
    /// The slot to mount at `/workspace`.
    pub slot: String,
    /// `read` or `write`, as the consent says.
    pub mode: WorkspaceMode,
}

/// The body of `POST /v1/containers`.
///
/// It carries the lease secret, so it is never logged; its `Debug` prints
/// the secret redacted. The client zeroises the serialised body after
/// sending it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    /// The lease; it names the container and the lease directory.
    pub lease: LeaseId,
    /// The owner, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation.
    pub generation: u64,
    /// The installation.
    pub installation: InstallationId,
    /// The image to start; it must be present and declare no volume.
    pub image_id: ImageId,
    /// The limits.
    pub limits: RunLimits,
    /// The job's fixed environment.
    pub env: JobEnv,
    /// The workspace mount; always `null` in Step 3b-2.
    pub workspace: Option<WorkspaceMount>,
    /// The controller's `CLOCK_MONOTONIC` reading plus 30 s: the runner
    /// does not begin the create after it (409 `create_expired`).
    pub not_after: MonoNanos,
}

/// A container's state as the runner reports it.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::ContainerState;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(serde_json::to_string(&ContainerState::Exited)?, "\"exited\"");
/// assert!(ContainerState::Created.may_run());
/// assert!(!ContainerState::Absent.may_run());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ContainerState {
    /// Created and not started.
    Created,
    /// Running.
    Running,
    /// Exited, with an exit code.
    Exited,
    /// No container of this node for the lease.
    Absent,
}

impl ContainerState {
    /// Returns `true` for `created` and `running`: the container is not
    /// shown stopped.
    pub fn may_run(self) -> bool {
        matches!(self, Self::Created | Self::Running)
    }
}

/// The answer to `POST /v1/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Created {
    /// The container's name.
    pub name: String,
    /// The container's full ID.
    pub id: String,
    /// Its state.
    pub state: ContainerState,
    /// `true` when the runner read the four cgroup files and each matched.
    /// `false` means the runner has already killed the container: the
    /// controller fails the attempt `limits_not_applied`.
    pub limits_verified: bool,
}

/// The answer to `POST /v1/containers/{lease}/stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stopped {
    /// The container's state after the stop.
    pub state: ContainerState,
    /// Its exit code, once exited.
    pub exit_code: Option<i64>,
}

/// One container still present after an owner stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemainingContainer {
    /// The container's lease.
    pub lease: LeaseId,
    /// Its state.
    pub state: ContainerState,
}

/// The answer to `POST /v1/owners/{pk}/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OwnerStopped {
    /// The owner's containers that remain, in any state.
    pub remaining: Vec<RemainingContainer>,
}

/// One container in `GET /v1/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContainerEntry {
    /// The lease label.
    pub lease: LeaseId,
    /// The owner label, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The generation label.
    pub generation: u64,
    /// The installation label.
    pub installation: InstallationId,
    /// The state.
    pub state: ContainerState,
    /// When it started, Unix seconds; `null` if it never started. An
    /// attempt counts once this is set.
    pub started_at: Option<UnixTime>,
    /// Its exit code, once exited.
    pub exit_code: Option<i64>,
    /// The workspace slot mounted; always `null` in Step 3b-2.
    pub slot: Option<String>,
}

/// The answer to `GET /v1/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContainerList {
    /// The containers carrying the node's label (and the owner's, when
    /// asked).
    pub containers: Vec<ContainerEntry>,
}

/// The answer to `DELETE /v1/containers/{lease}`: `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Removed {}

/// An error answer on an internal socket:
/// `{"error":{"code","message","field"?}}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireError {
    /// The error.
    pub error: WireErrorBody,
}

/// The `error` member of a [`WireError`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireErrorBody {
    /// The code.
    pub code: String,
    /// A message for people; it never echoes a request value.
    pub message: String,
    /// For `bad_request`, the member that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl WireError {
    /// Builds an error answer.
    pub fn new(code: &str, message: &str, field: Option<&str>) -> Self {
        Self {
            error: WireErrorBody {
                code: code.to_owned(),
                message: message.to_owned(),
                field: field.map(str::to_owned),
            },
        }
    }
}

/// Why a client call failed. An unreachable runner is never evidence that
/// work stopped: callers keep the part at `stopping`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// The socket could not be reached, or the exchange failed or timed
    /// out.
    #[error("socket i/o failed")]
    Io(#[source] std::io::Error),
    /// The peer refused with an error answer.
    #[error("refused: {status} {code}")]
    Refused {
        /// The HTTP status.
        status: u16,
        /// The `error.code`.
        code: String,
        /// The `error.message`.
        message: String,
        /// The `error.field`, if any.
        field: Option<String>,
    },
    /// The answer is not the route's JSON shape.
    #[error("answer is malformed")]
    Protocol,
}

impl ClientError {
    /// The refusal's `error.code`, if the peer refused.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refused { code, .. } => Some(code),
            _ => None,
        }
    }
}

/// One call: send, then read a 200 as `T` or anything else as a refusal.
pub(crate) fn call<T: DeserializeOwned>(
    socket: &Path,
    timeout: Duration,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
) -> Result<T, ClientError> {
    let response =
        http::exchange(socket, timeout, method, target, body).map_err(ClientError::Io)?;
    if response.status == 200 {
        return serde_json::from_slice(&response.body).map_err(|_| ClientError::Protocol);
    }
    let error: WireError =
        serde_json::from_slice(&response.body).map_err(|_| ClientError::Protocol)?;
    Err(ClientError::Refused {
        status: response.status,
        code: error.error.code,
        message: error.error.message,
        field: error.error.field,
    })
}

/// A blocking client of `runner.sock`, for the controller.
///
/// Each call connects, sends one request, reads one answer and closes,
/// within the timeout (10 s by default). From async code, call it inside
/// `spawn_blocking`, as the controller calls the signer.
///
/// # Examples
///
/// ```no_run
/// use stratum_work_wire::runner::RunnerClient;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let runner = RunnerClient::new("/run/runner/runner.sock");
/// let info = runner.info()?;
/// println!("runner {} for {}", info.boot, info.node);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct RunnerClient {
    socket: PathBuf,
    timeout: Duration,
}

impl RunnerClient {
    /// A client of the socket at `socket`, with [`DEFAULT_TIMEOUT`].
    pub fn new(socket: impl AsRef<Path>) -> Self {
        Self {
            socket: socket.as_ref().to_path_buf(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Replaces the per-call timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Returns the socket path.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    fn get<T: DeserializeOwned>(&self, target: &str) -> Result<T, ClientError> {
        call(&self.socket, self.timeout, "GET", target, None)
    }

    fn post<T: DeserializeOwned>(
        &self,
        target: &str,
        body: Option<&[u8]>,
    ) -> Result<T, ClientError> {
        call(&self.socket, self.timeout, "POST", target, body)
    }

    /// `GET /v1/info`.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`], [`ClientError::Refused`] or
    /// [`ClientError::Protocol`].
    pub fn info(&self) -> Result<Info, ClientError> {
        self.get("/v1/info")
    }

    /// `GET /v1/images/{image_id}`: the image's declared volumes, or
    /// `None` when the runner answers 404 `image_absent`.
    ///
    /// # Errors
    ///
    /// As [`RunnerClient::info`], for any other refusal.
    pub fn image(&self, image: &ImageId) -> Result<Option<ImageFacts>, ClientError> {
        match self.get(&format!("/v1/images/{}", image.as_str())) {
            Ok(facts) => Ok(Some(facts)),
            Err(ClientError::Refused {
                status: 404,
                ref code,
                ..
            }) if code == stratum_node_core::ErrorCode::IMAGE_ABSENT.as_str() => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// `POST /v1/containers`. The serialised body, which carries the lease
    /// secret, is zeroised after the call.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `bad_request`, `image_absent`,
    /// `image_has_volumes`, `container_identity_conflict` or
    /// `create_expired`; [`ClientError::Io`] when the outcome is unknown.
    pub fn create(&self, request: &CreateRequest) -> Result<Created, ClientError> {
        let body = Zeroizing::new(serde_json::to_vec(request).map_err(|_| ClientError::Protocol)?);
        self.post("/v1/containers", Some(&body))
    }

    /// `POST /v1/containers/{lease}/stop`: SIGTERM, 10 s, then SIGKILL.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `not_found`; [`ClientError::Io`] and
    /// [`ClientError::Protocol`].
    pub fn stop(&self, lease: &LeaseId) -> Result<Stopped, ClientError> {
        self.post(&format!("/v1/containers/{lease}/stop"), None)
    }

    /// `POST /v1/owners/{pk}/stop`: stops every container of the owner.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`], [`ClientError::Refused`] or
    /// [`ClientError::Protocol`].
    pub fn stop_owner(&self, owner: &DidNostr) -> Result<OwnerStopped, ClientError> {
        self.post(&format!("/v1/owners/{}/stop", owner.to_hex()), None)
    }

    /// `GET /v1/containers`, for one owner or, with `None`, every container
    /// of the node.
    ///
    /// # Errors
    ///
    /// [`ClientError::Io`], [`ClientError::Refused`] or
    /// [`ClientError::Protocol`].
    pub fn containers(&self, owner: Option<&DidNostr>) -> Result<ContainerList, ClientError> {
        match owner {
            Some(owner) => self.get(&format!("/v1/containers?owner={}", owner.to_hex())),
            None => self.get("/v1/containers"),
        }
    }

    /// `DELETE /v1/containers/{lease}`, after the exit code has been read.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `conflict` while it runs;
    /// [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn remove(&self, lease: &LeaseId) -> Result<(), ClientError> {
        call::<Removed>(
            &self.socket,
            self.timeout,
            "DELETE",
            &format!("/v1/containers/{lease}"),
            None,
        )
        .map(|_| ())
    }
}
