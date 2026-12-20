//! The runtime boundary: what the runner asks of a container daemon.
//!
//! [`RuntimeBackend`] is the only way the runner reaches a daemon. It has
//! two implementations: [`crate::docker::DockerBackend`] (bollard, the
//! only code in the workspace that links it) and, for tests,
//! `crate::fake::FakeBackend`. A backend only translates: every
//! [`ContainerSpec`] it receives was built by [`crate::profile::build_spec`]
//! or [`crate::profile::oneoff_spec`] from a fixed profile, and no backend
//! method takes a caller-supplied Docker request.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::Stream;
use stratum_node_core::{DidNostr, ImageId, UnixTime};
use stratum_work_wire::runner::{ContainerState, DaemonInfo, ImageFacts};
use tokio::io::AsyncWrite;
use zeroize::Zeroizing;

use crate::profile::NormalisedProfile;

/// A container's full ID: 64 lower-case hex digits, as the daemon's create
/// answer gives it. The cgroup scope is found by this ID, never by name or
/// PID.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContainerId(String);

impl ContainerId {
    /// Parses a full container ID; anything but 64 lower-case hex digits is
    /// refused, so the ID can never name another path.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_runner::backend::ContainerId;
    ///
    /// assert!(ContainerId::parse(&"a1".repeat(32)).is_some());
    /// assert!(ContainerId::parse("../a1").is_none());
    /// assert!(ContainerId::parse(&"A1".repeat(32)).is_none());
    /// ```
    pub fn parse(text: &str) -> Option<Self> {
        let full = text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        full.then(|| Self(text.to_owned()))
    }

    /// Returns the ID as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ContainerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContainerId({})", self.0)
    }
}

impl fmt::Display for ContainerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The job's environment as `NAME=value` strings, zeroised on drop.
///
/// Its `Debug` prints the names only: the first value is the lease secret.
#[derive(Clone, Default)]
pub struct SpecEnv(Vec<Zeroizing<String>>);

impl SpecEnv {
    /// Wraps `NAME=value` strings.
    pub fn new(vars: Vec<Zeroizing<String>>) -> Self {
        Self(vars)
    }

    /// The variable names, in order, without their values.
    pub fn names(&self) -> Vec<&str> {
        self.0
            .iter()
            .map(|var| var.split_once('=').map_or(var.as_str(), |(name, _)| name))
            .collect()
    }

    /// The `NAME=value` strings, for the backend to hand to the daemon.
    /// This is the one way to read the values.
    pub fn expose(&self) -> &[Zeroizing<String>] {
        &self.0
    }
}

impl fmt::Debug for SpecEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SpecEnv").field(&self.names()).finish()
    }
}

/// One bind mount from the host, as the daemon sees the source path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BindMount {
    /// The host path, as the tenant daemon resolves it.
    pub source: String,
    /// The path inside the container.
    pub target: String,
    /// Whether the mount is read-only.
    pub read_only: bool,
    /// How the bind treats mounts beneath its source and later mount
    /// events.
    pub options: BindOptions,
}

/// A bind mount's propagation and recursion, as `HostConfig.Mounts[].BindOptions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum BindOptions {
    /// The daemon's default (recursive, `rprivate`), sent with no
    /// `BindOptions` at all, so the create body is the one the runner has
    /// always sent.
    #[default]
    Default,
    /// `Propagation: private` and `NonRecursive: true`: the source's own
    /// mount only, never a filesystem mounted beneath it, and no mount event
    /// crosses in either direction. A project mount ([`crate::projects`]).
    PrivateNonRecursive,
}

/// Everything a backend needs to create one container. Built only by
/// [`crate::profile::build_spec`] (a job) and
/// [`crate::profile::oneoff_spec`] (a wipe or check container on one
/// slot); a backend translates it field by field and adds nothing.
#[derive(Debug, Clone)]
pub struct ContainerSpec {
    /// The container name, `stratum-<node tag>-<lease>`.
    pub name: String,
    /// The image, by ID.
    pub image: ImageId,
    /// The `org.stratum.*` labels.
    pub labels: BTreeMap<String, String>,
    /// The job's environment; its `Debug` hides the values.
    pub env: SpecEnv,
    /// `Config.Cmd`. Empty for a job, so the image's own command runs; a
    /// one-off container names the runner's subcommand here.
    pub cmd: Vec<String>,
    /// `Config.Entrypoint`. Empty for every container but a held job, so no
    /// `Entrypoint` is sent and the image's own runs; a held job names the
    /// start gate shim here and carries the image's entrypoint and command
    /// in `cmd`.
    pub entrypoint: Vec<String>,
    /// `User`, overriding the image's.
    pub user: String,
    /// `HostConfig.ReadonlyRootfs`.
    pub readonly_rootfs: bool,
    /// `HostConfig.CapDrop`.
    pub cap_drop: Vec<String>,
    /// `HostConfig.SecurityOpt`.
    pub security_opt: Vec<String>,
    /// `HostConfig.NetworkMode`.
    pub network_mode: String,
    /// `HostConfig.IpcMode`.
    pub ipc_mode: String,
    /// `HostConfig.PidMode`; empty means a private PID namespace.
    pub pid_mode: String,
    /// `HostConfig.CgroupnsMode`.
    pub cgroupns_mode: String,
    /// `HostConfig.Mounts`, each of type `bind`. `HostConfig.Binds` is
    /// never set.
    pub mounts: Vec<BindMount>,
    /// `HostConfig.Tmpfs`: target to options.
    pub tmpfs: BTreeMap<String, String>,
    /// `HostConfig.Memory`, bytes.
    pub memory: i64,
    /// `HostConfig.MemorySwap`, bytes; equal to `memory`, so no swap.
    pub memory_swap: i64,
    /// `HostConfig.PidsLimit`.
    pub pids_limit: i64,
    /// `HostConfig.NanoCpus`.
    pub nano_cpus: i64,
    /// `HostConfig.LogConfig.Type`.
    pub log_driver: String,
    /// `HostConfig.RestartPolicy.Name`.
    pub restart_policy: String,
    /// `HostConfig.ExtraHosts`, each `name:ip`; empty sends none. Only a
    /// workspace worker given sidecars has any: each sidecar name maps to
    /// its own loopback address inside the container.
    pub extra_hosts: Vec<String>,
    /// `HostConfig.Ulimits` `nofile` (soft and hard); `None` sends none and
    /// the daemon's default applies.
    pub nofile: Option<i64>,
    /// Container Device Interface names (`vendor.tld/class=name`), sent as
    /// one `HostConfig.DeviceRequests` entry with driver `cdi`; empty sends
    /// none. Only a workspace worker on a node whose operator set
    /// `--workspace-gpu` has any ([`crate::cdi`]); a job never does.
    pub cdi_devices: Vec<String>,
}

/// What a create answers: the daemon's full ID for the new container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerHandle {
    /// The full container ID.
    pub id: ContainerId,
}

/// What the runner reads about one container. It never holds the
/// container's environment: backends drop `Config.Env` before building it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerFacts {
    /// The full container ID.
    pub id: ContainerId,
    /// The container name, without a leading `/`.
    pub name: String,
    /// The container's labels.
    pub labels: BTreeMap<String, String>,
    /// Its state.
    pub state: ContainerState,
    /// The exit code, once exited.
    pub exit_code: Option<i64>,
    /// When it started; `None` if it never started.
    pub started_at: Option<UnixTime>,
    /// The container's effective profile, normalised.
    pub profile: NormalisedProfile,
}

/// One workspace worker found by [`RuntimeBackend::list_workspaces`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListedWorker {
    /// The worker, as its inspect answer gives it.
    Read(Box<ContainerFacts>),
    /// The list named the worker, but its inspect answer could not be
    /// read: what the list itself gave. Its mounts are unknown.
    Unreadable {
        /// The full container ID.
        id: ContainerId,
        /// The container name, without a leading `/`; empty if the list
        /// gave none.
        name: String,
        /// The labels the list gave.
        labels: BTreeMap<String, String>,
    },
}

/// Why a backend call failed. It never carries the daemon's message text,
/// which could echo part of a request: only a category and a status.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BackendError {
    /// The daemon could not be reached, or the call timed out: the outcome
    /// is unknown.
    #[error("the container daemon is unreachable")]
    Unreachable,
    /// The daemon refused the call with this HTTP status.
    #[error("the container daemon refused the call with status {status}")]
    Refused {
        /// The daemon's HTTP status.
        status: u16,
    },
    /// The daemon's answer lacked a field the runner needs, or held a value
    /// it cannot read.
    #[error("the container daemon's answer is malformed")]
    Malformed,
    /// A create was refused because the host path of one of the spec's own
    /// bind mounts does not exist. `source` is taken from the spec, never
    /// from the daemon's text.
    #[error("a bind mount's host path does not exist")]
    MountSourceMissing {
        /// The host path, as the spec names it.
        host_path: String,
    },
}

/// Specification of an interactive PTY `exec` inside a running workspace
/// worker container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSpec {
    /// Numeric `uid:gid` (`65532:65532`).
    pub user: String,
    /// Working directory inside the container (`/workspace`).
    pub working_dir: String,
    /// `NAME=VALUE` environment variables (no secrets).
    pub env: Vec<String>,
    /// Command and arguments to execute.
    pub cmd: Vec<String>,
}

/// An attached interactive PTY session returned by [`RuntimeBackend::exec_pty`].
pub struct PtySession {
    /// Daemon exec identifier, used for [`RuntimeBackend::resize_exec`].
    pub exec_id: String,
    /// Stream of raw PTY output bytes from the container.
    pub output: Pin<Box<dyn Stream<Item = Result<Vec<u8>, BackendError>> + Send>>,
    /// Writable sink for raw PTY input bytes to the container.
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
}

impl fmt::Debug for PtySession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PtySession")
            .field("exec_id", &self.exec_id)
            .finish_non_exhaustive()
    }
}

/// The container daemon, as the runner uses it.
///
/// Every method is one or a few daemon calls; none relays a caller's
/// request. `inspect`, `list`, `list_workspaces`, `stop`, `kill`, `remove` and
/// `force_remove` act on whatever
/// they are given: the runner itself checks the node label before acting.
pub trait RuntimeBackend: Send + Sync + 'static {
    /// The daemon's facts, for the start checks and `GET /v1/info`.
    fn info(&self) -> impl Future<Output = Result<DaemonInfo, BackendError>> + Send;

    /// The daemon's data root (`DockerRootDir`) as a host path, if it
    /// reports one: no project mount source may lie in or over it (D17).
    fn data_root(&self) -> impl Future<Output = Result<Option<String>, BackendError>> + Send;

    /// One image's facts, or `None` if the daemon has no image with exactly
    /// this ID.
    fn image(
        &self,
        id: &ImageId,
    ) -> impl Future<Output = Result<Option<ImageFacts>, BackendError>> + Send;

    /// The IDs of the images present on the daemon.
    fn images(&self) -> impl Future<Output = Result<Vec<ImageId>, BackendError>> + Send;

    /// Creates a container from `spec`, not started.
    fn create(
        &self,
        spec: &ContainerSpec,
    ) -> impl Future<Output = Result<ContainerHandle, BackendError>> + Send;

    /// Starts a created container.
    fn start(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// The container named `name`, or `None` if there is none.
    fn inspect(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Option<ContainerFacts>, BackendError>> + Send;

    /// Every container carrying `org.stratum.node=<node>`, in any state.
    fn list(
        &self,
        node: &DidNostr,
    ) -> impl Future<Output = Result<Vec<ContainerFacts>, BackendError>> + Send;

    /// Every container carrying both `org.stratum.node=<node>` and
    /// `org.stratum.role=workspace`, in any state, filtered by the daemon.
    /// A container that is listed but will not inspect is answered as
    /// [`ListedWorker::Unreadable`], not as a failed call; one that has
    /// gone between the list and its inspect is left out.
    fn list_workspaces(
        &self,
        node: &DidNostr,
    ) -> impl Future<Output = Result<Vec<ListedWorker>, BackendError>> + Send;

    /// SIGTERM, then SIGKILL after `grace`. Stopping a container that is not
    /// running succeeds.
    fn stop(
        &self,
        id: &ContainerId,
        grace: Duration,
    ) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// SIGKILL now. Killing a container that is not running succeeds.
    fn kill(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// Removes a container that is not running. Removing one that is
    /// already gone succeeds.
    fn remove(&self, id: &ContainerId) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// Removes a container in any state, killing it first if it runs
    /// (`docker rm -f`). Removing one that is already gone succeeds.
    fn force_remove(
        &self,
        id: &ContainerId,
    ) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// Creates and starts an attached PTY `exec` inside a running container.
    fn exec_pty(
        &self,
        id: &ContainerId,
        spec: &ExecSpec,
    ) -> impl Future<Output = Result<PtySession, BackendError>> + Send;

    /// Resizes a running PTY `exec` to `cols` × `rows`.
    fn resize_exec(
        &self,
        exec_id: &str,
        cols: u16,
        rows: u16,
    ) -> impl Future<Output = Result<(), BackendError>> + Send;
}
