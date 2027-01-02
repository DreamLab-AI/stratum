//! Server start-up, shared state and shutdown.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, SignedEvent};
use stratum_signer::wire::{CreateKeyRequest, LeaseId};
use stratum_store::{Actor, ConfirmedKeyState, KeyConfirmation, NewAppKey, Store};
use tokio::sync::{broadcast, watch, Notify};
use tokio::task::JoinHandle;

use crate::backup::BackupStage;
use crate::backups::BackupDeleteStage;
use crate::boot::{self, BootError, OverrideScope, Runtime};
use crate::clock::{Clock, SystemClock};
use crate::control;
use crate::directory::{Directory, DRAIN_TIMEOUT};
use crate::listener::{
    Connection, Limited, MAX_CONNECTIONS, REQUEST_BODY_TIMEOUT, REQUEST_HEAD_TIMEOUT,
};
use crate::pod::{FreeSpace, PodClient, StatvfsFreeSpace};
use crate::proxyview::ProxyView;
use crate::quota::{Measurer, MEASURE_INTERVAL};
use crate::runner_client::{RunnerError, RunnerHandle};
use crate::signer_client::{SignerBridge, SignerBridgeError};
use crate::sockets::{self, GATE_SOCKET_NAME, PROXY_SOCKET_NAME, TENANT_SOCKET_NAME};
use crate::statelock::StateLock;
use crate::work::parts::EnforceState;
use crate::work::runner::WorkState;
use crate::work::slots::SlotShared;
use crate::work::{OwnerLocks, WorkHandles};

/// Most connections served at once on each controller socket: 64.
pub const MAX_SOCKET_CONNECTIONS: usize = 64;

/// How often the free space of the pod data volume is read.
pub const FREE_SPACE_INTERVAL: Duration = Duration::from_secs(10);

/// The first provisioning retry delay; it doubles after each failure up to
/// [`PROVISION_RETRY_CAP`].
pub const PROVISION_RETRY_BASE: Duration = Duration::from_secs(1);

/// The longest provisioning retry delay (E2.6).
pub const PROVISION_RETRY_CAP: Duration = Duration::from_secs(60);

/// The first delay before the key sync worker retries a failed reconcile
/// with the signer; it doubles after each failure up to 30 seconds
/// (review S01).
pub const SIGNER_RETRY_BASE: Duration = Duration::from_secs(1);

/// A point in the application key fixture at which a test can stop it, to
/// show that a crash there is repaired at the next start (E3b.4, review
/// S32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AppKeyFault {
    /// After the signer created the key, before the store records it:
    /// [`ServerHandle::create_and_enable_app_key`] returns
    /// [`SignerBridgeError::InjectedFault`] as a crashed process would
    /// leave things.
    AfterSignerCreate,
}

/// A point in the reconciler at which a test can stop it, to show that a
/// crash there is repaired at the next start (E2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProvisionFault {
    /// After the pod server accepted a provisioning call, before the store
    /// records it: the reconciler stops as a crashed process would.
    AfterPodCall,
}

/// Where a node runs isolated work (Step 3b-2): the runner's socket and the
/// directory the controller binds `proxy.sock` in (`stratumd serve
/// --runner-socket --proxy-socket-dir`). Work needs pods, so these are set
/// through [`PodOptions::with_work`]; without them the node runs no work,
/// binds no `proxy.sock`, and its workers return at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkOptions {
    runner_socket: PathBuf,
    proxy_socket_dir: PathBuf,
    egress_socket_dir: Option<PathBuf>,
}

impl WorkOptions {
    /// Groups the two settings. `runner_socket` is the runner's
    /// `runner.sock` (in Compose, `/run/runner/runner.sock` on a read-only
    /// bind); it need not exist at start, and an unreachable runner never
    /// refuses the start. `proxy_socket_dir` is the directory shared
    /// read-only with the proxy (in Compose, the `proxy-run` volume at
    /// `/run/proxy`): `proxy.sock` is bound there alone, with mode `0600`,
    /// and the start is refused if it is, holds, or lies inside the run
    /// directory, the control directory or the state directory.
    pub fn new(runner_socket: impl Into<PathBuf>, proxy_socket_dir: impl Into<PathBuf>) -> Self {
        Self {
            runner_socket: runner_socket.into(),
            proxy_socket_dir: proxy_socket_dir.into(),
            egress_socket_dir: None,
        }
    }

    /// Serves an egress service (Step 4f, slice 3): `egress.sock` is
    /// bound alone in `dir` (in Compose, the `egress-run` volume at
    /// `/run/egress`), mode `0600`. The start is refused if `dir` is,
    /// holds or lies inside the run, control or state directory **or the
    /// proxy socket directory**: the pod proxy must reach no egress
    /// route and the egress service no secret-release route. Without
    /// this the node offers no egress, whatever `egress.external_enabled`
    /// says.
    #[must_use]
    pub fn with_egress(mut self, dir: impl Into<PathBuf>) -> Self {
        self.egress_socket_dir = Some(dir.into());
        self
    }

    /// Returns the directory holding `egress.sock`, if the node has an
    /// egress service.
    pub fn egress_socket_dir(&self) -> Option<&Path> {
        self.egress_socket_dir.as_deref()
    }

    /// Returns the runner socket path.
    pub fn runner_socket(&self) -> &Path {
        &self.runner_socket
    }

    /// Returns the directory holding `proxy.sock`.
    pub fn proxy_socket_dir(&self) -> &Path {
        &self.proxy_socket_dir
    }
}

/// Where a node with pods keeps its sockets, its shared control files and
/// its view of the pod server (`stratumd serve --run-dir --control-dir
/// --pod-upstream --pod-data-dir`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodOptions {
    run_dir: PathBuf,
    control_dir: PathBuf,
    pod_upstream: String,
    pod_data_dir: PathBuf,
    work: Option<WorkOptions>,
}

impl PodOptions {
    /// Groups the four settings. `pod_upstream` is `host:port`, reached
    /// over plain HTTP; `pod_data_dir` is the pod server's data directory,
    /// which the node only reads (for backups and free space).
    pub fn new(
        run_dir: impl Into<PathBuf>,
        control_dir: impl Into<PathBuf>,
        pod_upstream: impl Into<String>,
        pod_data_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            run_dir: run_dir.into(),
            control_dir: control_dir.into(),
            pod_upstream: pod_upstream.into(),
            pod_data_dir: pod_data_dir.into(),
            work: None,
        }
    }

    /// Runs isolated work too (Step 3b-2): the runner client, `proxy.sock`
    /// and the work workers. Without this the node runs no work.
    #[must_use]
    pub fn with_work(mut self, work: WorkOptions) -> Self {
        self.work = Some(work);
        self
    }

    /// Returns the work settings, if the node runs work.
    pub fn work(&self) -> Option<&WorkOptions> {
        self.work.as_ref()
    }

    /// Returns the run directory holding `tenant.sock` and `gate.sock`.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// Returns the control directory holding `admin-key` and
    /// `canonical-origin`.
    pub fn control_dir(&self) -> &Path {
        &self.control_dir
    }

    /// Returns the pod server's `host:port`.
    pub fn pod_upstream(&self) -> &str {
        &self.pod_upstream
    }

    /// Returns the pod data directory.
    pub fn pod_data_dir(&self) -> &Path {
        &self.pod_data_dir
    }
}

/// What a test injects into backups: a failure at one stage
/// ([`ServeOptions::with_backup_fault`]) and a callback at every stage
/// ([`ServeOptions::with_backup_hook`]). Both are absent in `stratumd`.
#[derive(Debug, Clone, Default)]
pub(crate) struct BackupTesting {
    pub(crate) fault: Option<BackupStage>,
    pub(crate) hook: Option<BackupHook>,
    pub(crate) delete_fault: crate::backups::DeleteFault,
    pub(crate) delete_hook: Option<DeleteHook>,
}

impl BackupTesting {
    /// The hook as the backup builder takes it.
    pub(crate) fn hook(&self) -> Option<&(dyn Fn(BackupStage) + Send + Sync)> {
        self.hook.as_ref().map(|hook| &*hook.0)
    }
}

/// A test's callback for each stage a backup deletion reaches; see
/// [`ServeOptions::with_backup_delete_hook`].
#[derive(Clone)]
pub(crate) struct DeleteHook(pub(crate) Arc<dyn Fn(BackupDeleteStage) + Send + Sync>);

impl std::fmt::Debug for DeleteHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeleteHook")
    }
}

/// A test's callback for each stage a backup reaches; see
/// [`ServeOptions::with_backup_hook`].
#[derive(Clone)]
pub(crate) struct BackupHook(Arc<dyn Fn(BackupStage) + Send + Sync>);

impl std::fmt::Debug for BackupHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BackupHook")
    }
}

/// Options for [`start`].
#[derive(Debug, Clone)]
pub struct ServeOptions {
    state_dir: PathBuf,
    signer_admin_socket: PathBuf,
    listen: Option<SocketAddr>,
    override_scope: OverrideScope,
    clock: Arc<dyn Clock>,
    image_digests: Option<BTreeMap<String, String>>,
    backup_testing: BackupTesting,
    head_timeout: Duration,
    body_timeout: Duration,
    pods: Option<PodOptions>,
    free_space: Arc<dyn FreeSpace>,
    free_space_interval: Duration,
    drain_timeout: Duration,
    provision_retry_base: Duration,
    provision_fault: Option<ProvisionFault>,
    measure_interval: Duration,
    signer_retry_base: Duration,
    app_key_fault: Option<AppKeyFault>,
    enforce_scan_failures: u32,
    federation_ca_file: Option<PathBuf>,
    memory_grant_dir: Option<PathBuf>,
    memory_read_timeout: Duration,
    memory_prune_interval: Duration,
    host_addresses: Vec<stratum_node_core::Cidr>,
    provider_socket: Option<PathBuf>,
    provider_attestation_key: Option<PathBuf>,
    checkpoint_dir: Option<PathBuf>,
    checkpoint_poll: Duration,
    pub(crate) session_voice: Option<SessionVoice>,
}

/// Operator pins for a private speech broker. Each ID names one approved application.
#[derive(Clone, Debug)]
pub struct SessionVoice {
    pub(crate) revision: std::num::NonZeroU64,
    pub(crate) speech: stratum_node_core::ApplicationId,
    pub(crate) transcription: stratum_node_core::ApplicationId,
}

impl std::str::FromStr for SessionVoice {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let invalid = "expected revision:speech-application:transcription-application";
        let mut parts = raw.split(':');
        let revision = parts.next().and_then(|v| v.parse().ok()).ok_or(invalid)?;
        let speech = parts.next().and_then(|v| v.parse().ok()).ok_or(invalid)?;
        let transcription = parts.next().and_then(|v| v.parse().ok()).ok_or(invalid)?;
        if parts.next().is_some() || speech == transcription {
            return Err(invalid);
        }
        Ok(Self {
            revision,
            speech,
            transcription,
        })
    }
}

impl ServeOptions {
    /// Serves the state directory `state_dir` using the signer's
    /// administration socket `signer_admin_socket`, with the system clock,
    /// the configured (or default) listen address and no image digests.
    pub fn new(state_dir: impl Into<PathBuf>, signer_admin_socket: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            signer_admin_socket: signer_admin_socket.into(),
            listen: None,
            override_scope: OverrideScope::LoopbackOnly,
            clock: Arc::new(SystemClock),
            image_digests: None,
            backup_testing: BackupTesting::default(),
            head_timeout: REQUEST_HEAD_TIMEOUT,
            body_timeout: REQUEST_BODY_TIMEOUT,
            pods: None,
            free_space: Arc::new(StatvfsFreeSpace),
            free_space_interval: FREE_SPACE_INTERVAL,
            drain_timeout: DRAIN_TIMEOUT,
            provision_retry_base: PROVISION_RETRY_BASE,
            provision_fault: None,
            measure_interval: MEASURE_INTERVAL,
            signer_retry_base: SIGNER_RETRY_BASE,
            app_key_fault: None,
            enforce_scan_failures: 0,
            federation_ca_file: None,
            memory_grant_dir: None,
            memory_read_timeout: crate::memory::MEMORY_READ_TIMEOUT,
            memory_prune_interval: crate::memory::MEMORY_PRUNE_INTERVAL,
            host_addresses: Vec::new(),
            provider_socket: None,
            provider_attestation_key: None,
            checkpoint_dir: None,
            checkpoint_poll: crate::checkpoints::CHECKPOINT_POLL,
            session_voice: None,
        }
    }

    /// Enable the session voice adapter. Requires a separate provider socket.
    #[must_use]
    pub fn with_session_voice(mut self, voice: SessionVoice) -> Self {
        self.session_voice = Some(voice);
        self
    }

    /// Enable member-signed shared tools via a private operator broker.
    #[must_use]
    pub fn with_provider_socket(mut self, path: PathBuf) -> Self {
        self.provider_socket = Some(path);
        self
    }

    /// Sign each provider dispatch with the secret key in `path` (an
    /// owner-only file holding 64 hex digits or an nsec), adding an
    /// `attestation` to the frame sent over the provider socket, so that a
    /// service behind the broker can check the actor, generation, dispatch
    /// and operation against this key. Without it the frame is unchanged.
    #[must_use]
    pub fn with_provider_attestation_key(mut self, path: PathBuf) -> Self {
        self.provider_attestation_key = Some(path);
        self
    }

    /// Writes a signed checkpoint of the audit log's end into `dir` once a
    /// day (UTC), as `audit-checkpoint-<YYYY-MM-DD>.json`. `dir` must
    /// exist: a missing one is reported and not created, since it is meant
    /// to be a mount of another machine's storage. Without it none is
    /// written.
    #[must_use]
    pub fn with_audit_checkpoint_dir(mut self, dir: PathBuf) -> Self {
        self.checkpoint_dir = Some(dir);
        self
    }

    /// Replaces how often the node looks whether the day's checkpoint is
    /// written, ten minutes by default. For tests.
    #[must_use]
    pub fn with_audit_checkpoint_poll(mut self, interval: Duration) -> Self {
        self.checkpoint_poll = interval;
        self
    }

    /// Tells the controller the node host's own addresses (the same list
    /// the egress service is given as `STRATUM_EGRESS_HOST_ADDRESSES`): a
    /// configuration change whose `egress.lan_cidrs` covers one is
    /// refused, so that the egress service is never asked to reach the
    /// host. Without any, no such check is made here; the egress service
    /// itself fails closed.
    #[must_use]
    pub fn with_host_addresses(mut self, addresses: Vec<stratum_node_core::Cidr>) -> Self {
        self.host_addresses = addresses;
        self
    }

    /// Enables memory grants (Step 4e): the directory under which each
    /// member's read-only memory grant socket is
    /// `<dir>/<member hex>/memory-grant.sock`. Without it, grant creation
    /// is refused and every federated memory request answers
    /// `unavailable`. The directory must be at most
    /// [`MAX_GRANT_DIR_BYTES`](crate::MAX_GRANT_DIR_BYTES) (24) bytes long,
    /// such as `/run/stratum-mg`, so the socket path fits a Unix socket
    /// address; [`start`] refuses a longer one.
    #[must_use]
    pub fn with_memory_grant_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.memory_grant_dir = Some(dir.into());
        self
    }

    /// Replaces the deadline of one read through a grant socket,
    /// [`MEMORY_READ_TIMEOUT`](crate::MEMORY_READ_TIMEOUT) (10 s) by
    /// default. For tests, which would otherwise wait ten seconds; the
    /// `stratumd` binary always uses the default.
    #[must_use]
    pub fn with_memory_read_timeout(mut self, timeout: Duration) -> Self {
        self.memory_read_timeout = timeout;
        self
    }

    /// Replaces how often the memory records (executed federated requests,
    /// and remote requests with their answers) are pruned, every minute
    /// by default. For tests, which would otherwise wait a minute; the
    /// `stratumd` binary always uses the default.
    #[doc(hidden)]
    #[must_use]
    pub fn with_memory_prune_interval(mut self, interval: Duration) -> Self {
        self.memory_prune_interval = interval;
        self
    }

    /// Configures the CA certificate bundle (PEM) trusted for TLS 1.3 LAN
    /// federation relay connections (Step 4a).
    #[must_use]
    pub fn with_federation_ca_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.federation_ca_file = Some(path.into());
        self
    }

    /// Replaces the first delay of the key sync worker's retries,
    /// [`SIGNER_RETRY_BASE`] by default. The cap stays 30 seconds. For
    /// tests.
    #[must_use]
    pub fn with_signer_retry_base(mut self, base: Duration) -> Self {
        self.signer_retry_base = base;
        self
    }

    /// Stops the application key fixture at `fault`, as a crash would. For
    /// the crash test of E3b.4 only.
    #[must_use]
    pub fn with_app_key_fault(mut self, fault: AppKeyFault) -> Self {
        self.app_key_fault = Some(fault);
        self
    }

    /// Makes the enforcement worker's first `count` full scans of the store
    /// fail as a store read error would. For the retry test of the lost
    /// rescan only.
    #[doc(hidden)]
    #[must_use]
    pub fn with_enforce_scan_failures(mut self, count: u32) -> Self {
        self.enforce_scan_failures = count;
        self
    }

    /// Replaces the pause between quota measuring rounds,
    /// [`MEASURE_INTERVAL`](crate::MEASURE_INTERVAL) (60 s) by default. For
    /// tests, which would otherwise wait a minute between rounds.
    #[must_use]
    pub fn with_measure_interval(mut self, interval: Duration) -> Self {
        self.measure_interval = interval;
        self
    }

    /// Runs the node with pods: the tenant and gate sockets, the pod admin
    /// key, the reconciler, the directory and pod-aware backups. Without
    /// this the node behaves as in Step 1.
    #[must_use]
    pub fn with_pods(mut self, pods: PodOptions) -> Self {
        self.pods = Some(pods);
        self
    }

    /// Replaces the free-space source (for tests of E2.20).
    #[must_use]
    pub fn with_free_space(mut self, source: impl FreeSpace + 'static) -> Self {
        self.free_space = Arc::new(source);
        self
    }

    /// Replaces how often free space is read,
    /// [`FREE_SPACE_INTERVAL`] by default. For tests.
    #[must_use]
    pub fn with_free_space_interval(mut self, interval: Duration) -> Self {
        self.free_space_interval = interval;
        self
    }

    /// Replaces how long a backup waits for the gate to drain,
    /// [`DRAIN_TIMEOUT`](crate::DRAIN_TIMEOUT) (90 s) by default. For tests,
    /// which would otherwise wait 90 seconds.
    #[must_use]
    pub fn with_drain_timeout(mut self, timeout: Duration) -> Self {
        self.drain_timeout = timeout;
        self
    }

    /// Replaces the first provisioning retry delay,
    /// [`PROVISION_RETRY_BASE`] by default. The cap stays
    /// [`PROVISION_RETRY_CAP`]. For tests.
    #[must_use]
    pub fn with_provision_retry_base(mut self, base: Duration) -> Self {
        self.provision_retry_base = base;
        self
    }

    /// Stops the reconciler at `fault`, as a crash would. For the kill-point
    /// test only (E2.7).
    #[must_use]
    pub fn with_provision_fault(mut self, fault: ProvisionFault) -> Self {
        self.provision_fault = Some(fault);
        self
    }

    /// Overrides the listen address (for tests and port forwarding). It must
    /// still be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_listen(mut self, addr: SocketAddr) -> Self {
        self.listen = Some(addr);
        self
    }

    /// Asserts that the network namespace is private, so that the address
    /// given to [`with_listen`](Self::with_listen) may be a non-loopback
    /// address, such as the node's address on one container network. Off by
    /// default.
    ///
    /// This exists for containers: a port published by the container runtime
    /// is forwarded to the container's own interface, never to its loopback
    /// address, so a daemon bound to loopback inside the container cannot be
    /// reached. Set it only where the port is not reachable from other
    /// machines, for example a container whose port is published on the
    /// host's loopback address alone (`127.0.0.1:7460:7460`).
    ///
    /// It does not make the listener safe on a namespace that other services
    /// share: the `Host` check cannot tell peers apart, and a listener on an
    /// unspecified address (`0.0.0.0`, `[::]`) answers every service on every
    /// network of the namespace. Bind the address of the one network that
    /// carries the published port instead; an unspecified address is logged
    /// at `warn` level.
    ///
    /// It changes nothing else. The `Host` header must still be a loopback
    /// name or literal, `Origin` must still match it, and the security
    /// headers, body cap and authentication are unchanged. It has no effect
    /// without a [`with_listen`](Self::with_listen) override: the configured
    /// `listen.address` is always required to be loopback. A non-loopback
    /// bind is logged at `warn` level when the server starts.
    #[must_use]
    pub fn with_bind_private_network(mut self) -> Self {
        self.override_scope = OverrideScope::PrivateNetwork;
        self
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Sets the image digests `/readyz` reports; `None` reports `null`.
    #[must_use]
    pub fn with_image_digests(mut self, digests: Option<BTreeMap<String, String>>) -> Self {
        self.image_digests = digests;
        self
    }

    /// Makes every backup fail at `stage`. For tests of the interrupted-run
    /// guarantee only.
    #[must_use]
    pub fn with_backup_fault(mut self, stage: BackupStage) -> Self {
        self.backup_testing.fault = Some(stage);
        self
    }

    /// Makes the next backup deletion stop at `stage`, once, as a crash
    /// would. For tests of the deletion's crash behaviour only.
    #[must_use]
    pub fn with_backup_delete_fault(self, stage: BackupDeleteStage) -> Self {
        if let Ok(mut armed) = self.backup_testing.delete_fault.lock() {
            *armed = Some(stage);
        }
        self
    }

    /// Calls `hook` with each [`BackupDeleteStage`] a backup deletion
    /// reaches (after the rename, after the record, before the commit),
    /// before the injected fault of
    /// [`with_backup_delete_fault`](Self::with_backup_delete_fault) would
    /// fire there. For tests that must hold a deletion at a known point;
    /// the hook runs on the deletion's blocking thread.
    #[must_use]
    pub fn with_backup_delete_hook(
        mut self,
        hook: impl Fn(BackupDeleteStage) + Send + Sync + 'static,
    ) -> Self {
        self.backup_testing.delete_hook = Some(DeleteHook(Arc::new(hook)));
        self
    }

    /// Calls `hook` with each [`BackupStage`] a backup reaches, before the
    /// injected fault of [`with_backup_fault`](Self::with_backup_fault)
    /// would fire there. For tests that must act at a known point of a
    /// backup, such as a gate report arriving after the pod archive is
    /// built; the hook runs on the backup's blocking thread.
    #[must_use]
    pub fn with_backup_hook(mut self, hook: impl Fn(BackupStage) + Send + Sync + 'static) -> Self {
        self.backup_testing.hook = Some(BackupHook(Arc::new(hook)));
        self
    }

    /// Replaces the deadlines for reading a request head and a request body,
    /// [`REQUEST_HEAD_TIMEOUT`](crate::REQUEST_HEAD_TIMEOUT) and
    /// [`REQUEST_BODY_TIMEOUT`](crate::REQUEST_BODY_TIMEOUT) by default. For
    /// tests of the deadlines, which would otherwise wait ten seconds; the
    /// `stratumd` binary always uses the defaults.
    #[must_use]
    pub fn with_read_timeouts(mut self, head: Duration, body: Duration) -> Self {
        self.head_timeout = head;
        self.body_timeout = body;
        self
    }

    /// Returns the state directory.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Returns the signer administration socket path.
    pub fn signer_admin_socket(&self) -> &Path {
        &self.signer_admin_socket
    }
}

/// The store and runtime state, guarded together so every request sees one
/// consistent view.
#[derive(Debug)]
pub(crate) struct Core {
    pub(crate) store: Store,
    pub(crate) runtime: Runtime,
}

/// What a node with pods holds beside the store.
#[derive(Debug)]
pub(crate) struct Pods {
    pub(crate) client: PodClient,
    pub(crate) directory: Directory,
    /// The writer lock (E2.22): held by the reconciler for each provisioning
    /// call, by repair and cancel, and by a backup for its whole run. It is
    /// always taken before the core lock, never while holding it.
    pub(crate) writer: Arc<tokio::sync::Mutex<()>>,
    /// Set while a backup or an archive runs: they share the write pause,
    /// so either refuses while the other runs (E2.22, E3a.16).
    pub(crate) backup_running: AtomicBool,
    /// Pods waiting to be measured outside a round (E3a.21).
    pub(crate) measurer: Measurer,
    /// The pause between measuring rounds.
    pub(crate) measure_interval: Duration,
    /// Wakes the reconciler after a redemption or at start.
    pub(crate) reconcile: Notify,
    pub(crate) control_dir: PathBuf,
    pub(crate) pod_data_dir: PathBuf,
    pub(crate) free_space: Arc<dyn FreeSpace>,
    pub(crate) free_space_interval: Duration,
    pub(crate) drain_timeout: Duration,
    pub(crate) retry_base: Duration,
    pub(crate) fault: Option<ProvisionFault>,
}

/// State shared by every request handler.
#[derive(Debug)]
pub(crate) struct AppInner {
    core: Mutex<Core>,
    pub(crate) signer: SignerBridge,
    pub(crate) node_did: DidNostr,
    pub(crate) state_dir: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) image_digests: Option<BTreeMap<String, String>>,
    /// Where the daily audit checkpoint is written, if anywhere.
    pub(crate) checkpoint_dir: Option<PathBuf>,
    pub(crate) checkpoint_poll: Duration,
    pub(crate) backup_testing: BackupTesting,
    /// The names of the backups being deleted now: one deletion of a name
    /// at a time, on every kind of node (see `api::backups`).
    pub(crate) deleting: Mutex<std::collections::HashSet<String>>,
    pub(crate) max_body: usize,
    /// Deadline for reading a request body before authentication.
    pub(crate) body_timeout: Duration,
    /// Present when the node runs with pods.
    pub(crate) pods: Option<Pods>,
    /// The key sync worker's first retry delay.
    pub(crate) signer_retry_base: Duration,
    /// A test's injected stop in the application key fixture.
    pub(crate) app_key_fault: Option<AppKeyFault>,
    /// The runner client; `None` when the node runs no work (read it
    /// through `App::runner`).
    pub(crate) runner: Option<RunnerHandle>,
    /// The per-owner locks (lock order position 1; see `crate::work`).
    pub(crate) owners: OwnerLocks,
    /// The proxy's lease view tracker (engineer E's `proxyview.rs`).
    pub(crate) proxy_view: ProxyView,
    /// The egress service's tracker (Step 4f, slice 3).
    pub(crate) egress: crate::egress::EgressTracker,
    /// The node host's own addresses, for refusing a LAN range that covers
    /// one when a configuration is applied. Empty when none were given.
    pub(crate) host_addresses: Vec<stratum_node_core::Cidr>,
    pub(crate) provider_socket: Option<PathBuf>,
    /// The key that signs provider dispatch attestations, if configured.
    pub(crate) provider_attestation: Option<Arc<stratum_node_core::NostrSecretKey>>,
    pub(crate) session_voice: Option<SessionVoice>,
    /// The three work workers' wake-ups.
    pub(crate) work: WorkHandles,
    /// The work engine's in-memory facts for this start: leases launching
    /// in this process and earlier leases shown settled
    /// (`work::runner::state`).
    pub(crate) work_state: Arc<WorkState>,
    /// The enforcement worker's in-memory facts for this start: proofs of
    /// `stopped` and revision floors (`work::parts::state`).
    pub(crate) enforce_state: Arc<EnforceState>,
    /// Workspace slot state for this start (Step 3b-3): the runner's slots
    /// as last read, the slot lock and the set of slots being wiped. Read
    /// each through `App::slots`, `App::slot_lock` and `App::wiping`; the
    /// lock order is in `crate::work::slots`.
    pub(crate) slot_state: SlotShared,
    /// Single-use interactive workspace attach tickets (Step 4b).
    pub(crate) attach_tickets: crate::api::sessions::TicketStore,
    /// NIP-98 event IDs already used on the session attach and stream routes.
    pub(crate) attach_replays: crate::api::sessions::ReplaySet,
    /// Inbound federation messages refused, counted per sender and recorded
    /// at most once a minute each.
    pub(crate) federation_rejections: crate::memory::tally::SenderTally,
    /// Broadcast of member DIDs whose live interactive sessions must close
    /// immediately (suspension, removal, cancellation).
    pub(crate) session_revocations: broadcast::Sender<DidNostr>,
    /// TLS 1.3 client configuration for federation relays (`None` when
    /// `--federation-ca-file` was not passed).
    pub(crate) federation_tls: Option<Arc<rustls::ClientConfig>>,
    /// Wakes the federation outbox/subscription worker on peer or outbox changes.
    pub(crate) federation_wake: Arc<Notify>,
    /// Memory grants (Step 4e): the grant sockets and their limits.
    pub(crate) memory: crate::memory::Memory,
    /// Becomes `true` once shutdown starts; background tasks, long polls
    /// and drain waits watch it.
    pub(crate) shutdown: watch::Sender<bool>,
    /// The state directory's exclusive lock, held while the server runs and
    /// released by [`ServerHandle::wait`] once every listener and
    /// background task has stopped.
    state_lock: Mutex<Option<StateLock>>,
}

/// Cheap handle on [`AppInner`].
#[derive(Debug, Clone)]
pub(crate) struct App(pub(crate) Arc<AppInner>);

impl App {
    /// Locks the core. A panic while holding the lock cannot leave the store
    /// inconsistent (every write is one SQLite transaction), so a poisoned
    /// lock is taken over.
    /// The egress service's tracker (Step 4f, slice 3).
    pub(crate) fn egress(&self) -> &crate::egress::EgressTracker {
        &self.0.egress
    }

    pub(crate) fn core(&self) -> MutexGuard<'_, Core> {
        self.0.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Announces a committed change the gate must see; nothing without pods.
    pub(crate) fn directory_changed(&self) {
        if let Some(pods) = &self.0.pods {
            pods.directory.bump();
        }
    }

    /// Invalidates pending attach tickets and signals all live interactive
    /// workspace sessions for `owner` to close immediately.
    pub(crate) fn revoke_sessions(&self, owner: DidNostr) {
        self.0.attach_tickets.revoke_owner(owner);
        let _ = self.0.session_revocations.send(owner);
    }

    /// The running canonical origin, or `None` while it is not set.
    pub(crate) fn canonical_origin(&self) -> Option<String> {
        self.core()
            .runtime
            .running
            .config()
            .canonical_origin()
            .map(str::to_owned)
    }
}

impl std::ops::Deref for App {
    type Target = AppInner;

    fn deref(&self) -> &AppInner {
        &self.0
    }
}

/// Why the server stopped with an error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The HTTP server failed.
    #[error("http server failed")]
    Io(#[source] std::io::Error),
    /// The server task ended abnormally.
    #[error("server task ended abnormally")]
    Task,
}

/// A running server.
#[derive(Debug)]
pub struct ServerHandle {
    addr: SocketAddr,
    node_did: DidNostr,
    app: App,
    task: JoinHandle<std::io::Result<()>>,
    background: Vec<JoinHandle<std::io::Result<()>>>,
}

impl ServerHandle {
    /// Returns the address the listener is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns this node's DID.
    pub fn node_did(&self) -> DidNostr {
        self.node_did
    }

    /// How many directory long polls on `gate.sock` are parked now,
    /// waiting for a change: zero for a node without pods. For tests and
    /// diagnostics, so a test can wait until a poll has really parked
    /// rather than sleeping and hoping it has.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(handle: stratum_controller::ServerHandle) {
    /// assert_eq!(handle.parked_gate_polls(), 0);
    /// # }
    /// ```
    pub fn parked_gate_polls(&self) -> usize {
        self.app
            .pods
            .as_ref()
            .map_or(0, |pods| pods.directory.parked())
    }

    /// Returns the signer administration socket path.
    pub fn signer_admin_socket(&self) -> &Path {
        self.app.signer.socket()
    }

    /// Returns the runner socket path, or `None` when the node runs no
    /// work (Step 3b-2).
    pub fn runner_socket(&self) -> Option<&Path> {
        self.app.runner().map(RunnerHandle::socket)
    }

    /// Hands one inbound federation gift wrap to the node exactly as its
    /// relay subscription would, and returns once it is committed and, if
    /// it carries a memory request (Step 4e), once that request is answered
    /// or dropped. The node needs no relay or federation CA for this: it is
    /// the seam the two-node tests use in place of a relay.
    #[doc(hidden)]
    pub async fn receive_federation_wrap(&self, wrap: SignedEvent) {
        if let Some(work) = crate::federation::receive(&self.app, wrap).await {
            work.run(&self.app).await;
        }
    }

    /// Queues the delivery receipts that are due now (D07), as each pass of
    /// the outbox worker does. The worker itself runs only with
    /// `--federation-ca-file`; this is the same step, for tests without a
    /// relay.
    #[doc(hidden)]
    pub async fn queue_federation_receipts_now(&self) {
        crate::federation::queue_due_receipts(&self.app).await;
    }

    /// Runs one pass of the federation worker's hourly prune now, at the
    /// node's clock: delivered and received messages past retention. The
    /// worker itself runs only with `--federation-ca-file`; this is the
    /// same pass, for tests that drive the clock by hand.
    #[doc(hidden)]
    pub async fn prune_federation_now(&self) {
        crate::federation::prune_pass(&self.app).await;
    }

    /// Runs one pass of the memory prune now, at the node's clock:
    /// executed memory request records older than an hour, and remote
    /// memory requests unchanged for ten minutes. The node runs the same
    /// pass every minute, with or without `--federation-ca-file`; this is
    /// for tests that drive the clock by hand.
    #[doc(hidden)]
    pub async fn prune_memory_now(&self) {
        crate::federation::prune_memory(&self.app).await;
    }

    /// Asks the runner for `GET /v1/info` through the controller's own
    /// runner handle (Step 3b-2), or `None` when the node runs no work. For
    /// diagnostics and tests.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] inside the `Some` when the runner refused, could not
    /// be reached or answered malformed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(handle: stratum_controller::ServerHandle) {
    /// match handle.runner_info().await {
    ///     None => println!("no work on this node"),
    ///     Some(Ok(info)) => println!("runner boot {}", info.boot),
    ///     Some(Err(err)) => println!("runner unavailable: {err}"),
    /// }
    /// # }
    /// ```
    pub async fn runner_info(
        &self,
    ) -> Option<Result<stratum_work_wire::runner::Info, RunnerError>> {
        let runner = self.app.runner()?.clone();
        Some(runner.info().await)
    }

    /// Step 3b-1 fixture helper: creates an application key through the
    /// signer, records and enables it in the store, confirms it enabled at
    /// the signer, and announces a directory revision so `app_keys` lists it.
    ///
    /// # Errors
    ///
    /// [`SignerBridgeError`] when the signer or store refuses.
    pub fn create_and_enable_app_key(
        &self,
        installation: impl Into<String>,
        owner: DidNostr,
        generation: u64,
        origin: impl Into<String>,
    ) -> Result<DidNostr, SignerBridgeError> {
        let installation = installation.into();
        let origin = origin.into();
        let created = self.app.signer.create_key(&CreateKeyRequest {
            installation: installation.clone(),
            owner,
            generation,
            origin: origin.clone(),
        })?;
        if self.app.app_key_fault == Some(AppKeyFault::AfterSignerCreate) {
            return Err(SignerBridgeError::InjectedFault);
        }
        let now = self.app.clock.now();
        let mut core = self.app.core();
        core.store.record_app_key(
            Actor::Principal(owner),
            &NewAppKey {
                pk: created.pk,
                installation_id: installation,
                owner,
                generation,
                origin,
            },
            None,
            now,
        )?;
        let enabled = core.store.enable_app_key(
            Actor::Principal(owner),
            created.pk,
            generation,
            None,
            now,
        )?;
        let resp = stratum_signer::client::AdminClient::new(self.app.signer.socket())
            .enable(&created.pk, enabled.key_rev())?;
        core.store.record_app_key_confirmation(
            created.pk,
            &KeyConfirmation {
                state: ConfirmedKeyState::Enabled,
                rev: resp.rev,
                boot: resp.boot.to_hex(),
            },
        )?;
        self.app.directory_changed();
        drop(core);
        Ok(created.pk)
    }

    /// Step 3b-1 helper: opens a signing window on the signer and tracks it in
    /// the controller so a signer restart reopens it (E3b.2).
    ///
    /// # Errors
    ///
    /// [`SignerBridgeError`] when the signer refuses.
    pub fn open_app_window(
        &self,
        pk: &DidNostr,
        lease: LeaseId,
        until: u64,
    ) -> Result<(), SignerBridgeError> {
        self.app.signer.open_window(pk, lease, until)?;
        self.reconcile_if_new_boot()
    }

    /// After a window call: if its answer carried a new signer boot
    /// identifier, reconciles now, so the other remembered windows are
    /// reopened and keys listed again before this returns (review S04, D2).
    /// The key sync worker was woken as well and does it if this cannot.
    fn reconcile_if_new_boot(&self) -> Result<(), SignerBridgeError> {
        if self.app.signer.is_reconciled() {
            return Ok(());
        }
        let now = self.app.clock.now();
        crate::keysync::reconcile_now(&self.app, now, crate::keysync::WriterLock::Wait)?;
        Ok(())
    }

    /// Step 3b-1 helper: closes a signing window on the signer and stops
    /// tracking it.
    ///
    /// # Errors
    ///
    /// [`SignerBridgeError`] when the signer refuses.
    pub fn close_app_window(&self, pk: &DidNostr, lease: LeaseId) -> Result<(), SignerBridgeError> {
        self.app.signer.close_window(pk, lease)?;
        self.reconcile_if_new_boot()
    }

    /// Reconciles keys and windows with the signer immediately (used after a
    /// signer restart in E3b.2 tests).
    ///
    /// # Errors
    ///
    /// [`SignerBridgeError`] when the signer or store fails.
    pub fn reconcile_signer_keys(&self) -> Result<(), SignerBridgeError> {
        let now = self.app.clock.now();
        crate::keysync::reconcile_now(&self.app, now, crate::keysync::WriterLock::Wait)?;
        self.app.directory_changed();
        Ok(())
    }

    /// Whether the controller's bridge counts as reconciled with the signer
    /// for the signer's current boot identifier (review D2). For tests and
    /// diagnostics.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(handle: &stratum_controller::ServerHandle) {
    /// if !handle.signer_reconciled() {
    ///     println!("a key reconcile with the signer is pending");
    /// }
    /// # }
    /// ```
    pub fn signer_reconciled(&self) -> bool {
        self.app.signer.is_reconciled()
    }

    /// Stops accepting connections on every listener, stops the reconciler
    /// and the free-space monitor, wakes every long poll and drain wait,
    /// lets in-flight requests finish and waits for everything to stop.
    ///
    /// # Errors
    ///
    /// [`ServeError`] when the server had failed.
    pub async fn shutdown(self) -> Result<(), ServeError> {
        begin_shutdown(&self.app);
        self.wait().await
    }

    /// Waits for the loopback server to stop on its own, then stops the
    /// rest, and releases the state directory's lock once everything has
    /// stopped, so `restore` or `purge` may run as soon as this returns.
    ///
    /// # Errors
    ///
    /// [`ServeError`] when the server failed.
    pub async fn wait(self) -> Result<(), ServeError> {
        let main = self.task.await;
        begin_shutdown(&self.app);
        let mut failure = None;
        for task in self.background {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => failure = failure.or(Some(ServeError::Io(err))),
                Err(_) => failure = failure.or(Some(ServeError::Task)),
            }
        }
        drop(
            self.app
                .state_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        match main {
            Ok(Ok(())) => failure.map_or(Ok(()), Err),
            Ok(Err(err)) => Err(ServeError::Io(err)),
            Err(_) => Err(ServeError::Task),
        }
    }
}

/// Signals shutdown to every task and wakes every waiter.
fn begin_shutdown(app: &App) {
    app.shutdown.send_replace(true);
    app.federation_wake.notify_waiters();
    if let Some(pods) = &app.pods {
        pods.directory.wake_all();
        pods.reconcile.notify_one();
    }
}

/// Logs, at warn, a store write whose failure the caller cannot act on
/// (`what` names the operation; the error text of the store carries no
/// secret or member content). Returns the value of a successful write.
pub(crate) fn note_store_error<T, E: std::fmt::Display>(
    what: &str,
    result: Result<T, E>,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(operation = what, error = %err, "store write failed");
            None
        }
    }
}

/// Resolves once `shutdown` becomes `true`.
pub(crate) async fn until_shutdown(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopping| *stopping).await;
}

/// Boots the state directory and starts serving on loopback (or, with
/// [`ServeOptions::with_bind_private_network`], on the given override
/// address).
///
/// The boot sequence runs on a blocking thread; the listener is bound only
/// after it succeeds, so a refused start binds nothing.
///
/// # Errors
///
/// A [`BootError`] naming the step that refused.
#[expect(
    clippy::too_many_lines,
    reason = "one boot sequence, ending in the application assembled in place"
)]
pub async fn start(options: ServeOptions) -> Result<ServerHandle, BootError> {
    let now = options.clock.now();
    let state_dir = options.state_dir.clone();
    let signer_admin_socket = options.signer_admin_socket.clone();
    let listen = options.listen;
    let scope = options.override_scope;
    let (state_lock, booted) = tokio::task::spawn_blocking(move || {
        let lock = lock_state_dir(&state_dir, listen, scope)?;
        boot::boot(&state_dir, &signer_admin_socket, listen, scope, now)
            .map(|booted| (lock, booted))
    })
    .await
    .map_err(|_| BootError::Interrupted)??;
    // Read after the state directory's lock is held: a controller still
    // draining under the lock cannot accept a session request after this.
    let started = options.clock.now();
    let attach_replays = crate::api::sessions::ReplaySet::open(&options.state_dir, started);
    let pod_setup = setup_pods(&options, &booted).await?;
    let max_body =
        usize::try_from(booted.runtime.running.config().max_body_bytes()).unwrap_or(usize::MAX);
    let node_did = booted.signer.node_did();
    // Issue #57: `apply`, `claim` and `preview` refuse a LAN range that holds
    // one of the host's addresses, but a configuration stored before that
    // check existed (or before the host gained the address) still loads. It
    // is not refused here, since that would stop a node that ran before the
    // upgrade; the egress service refuses those tunnels itself. The operator
    // is told at every start until the range is changed.
    if let Some(index) = stratum_node_core::first_overlap(
        booted.runtime.running.config().egress_lan_cidrs(),
        &options.host_addresses,
    ) {
        tracing::warn!(
            entry = index + 1,
            "the stored egress.lan_cidrs holds an address of the node's host; the egress service refuses those tunnels, and a new configuration with this range would be refused: change the range"
        );
    }
    let listener = tokio::net::TcpListener::bind(booted.listen)
        .await
        .map_err(BootError::Bind)?;
    let addr = listener.local_addr().map_err(BootError::Bind)?;
    if addr.ip().is_unspecified() {
        tracing::warn!(
            %addr,
            "listening on every network of this namespace (unspecified address); bind the alias of the one network that carries the published port instead"
        );
    }
    if !addr.ip().is_loopback() {
        tracing::warn!(
            %addr,
            "listening on a non-loopback address; the caller has asserted that the network is private and the port is published only on the host's loopback address"
        );
    }
    let federation_tls = load_federation_tls(options.federation_ca_file.as_deref())?;
    let provider_attestation = options
        .provider_attestation_key
        .as_deref()
        .map(load_provider_attestation_key)
        .transpose()?;
    if let Some(dir) = &options.memory_grant_dir {
        if !crate::memory::sidecar::grant_dir_fits(dir) {
            return Err(BootError::MemoryGrantDirTooLong);
        }
    }
    let (shutdown, _) = watch::channel(false);
    let (runner, proxy_view) = work_state(&options)?;
    let egress = egress_tracker(&options);
    let (pods, sockets) = pod_setup
        .map(|setup| assemble_pods(setup, &options))
        .transpose()?
        .unzip();
    let app = App(Arc::new(AppInner {
        core: Mutex::new(Core {
            store: booted.store,
            runtime: booted.runtime,
        }),
        signer: booted.signer,
        node_did,
        state_dir: options.state_dir,
        clock: options.clock,
        image_digests: options.image_digests,
        checkpoint_dir: options.checkpoint_dir,
        checkpoint_poll: options.checkpoint_poll,
        backup_testing: options.backup_testing,
        deleting: Mutex::default(),
        max_body,
        body_timeout: options.body_timeout,
        pods,
        signer_retry_base: options.signer_retry_base,
        app_key_fault: options.app_key_fault,
        runner,
        owners: OwnerLocks::new(stratum_work_wire::lease::MonoNanos::now()),
        proxy_view,
        egress,
        host_addresses: options.host_addresses.clone(),
        provider_socket: options.provider_socket.clone(),
        provider_attestation,
        session_voice: options.session_voice.clone(),
        work: WorkHandles::default(),
        work_state: Arc::default(),
        enforce_state: Arc::new(EnforceState::failing_scans(options.enforce_scan_failures)),
        slot_state: SlotShared::default(),
        attach_tickets: crate::api::sessions::TicketStore::default(),
        attach_replays,
        federation_rejections: crate::memory::tally::SenderTally::default(),
        session_revocations: broadcast::channel(64).0,
        federation_tls,
        federation_wake: Arc::new(Notify::new()),
        memory: crate::memory::Memory::new(
            options.memory_grant_dir.clone(),
            options.memory_read_timeout,
            options.memory_prune_interval,
        ),
        shutdown,
        state_lock: Mutex::new(Some(state_lock)),
    }));
    let router =
        crate::api::router(app.clone()).into_make_service_with_connect_info::<Connection>();
    let listener = Limited::new(listener, MAX_CONNECTIONS, options.head_timeout);
    let stop = app.shutdown.subscribe();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(until_shutdown(stop))
            .await
    });
    let background = spawn_background(&app, sockets, options.head_timeout);
    tracing::info!(%addr, node = %node_did, "stratumd listening");
    Ok(ServerHandle {
        addr,
        node_did,
        app,
        task,
        background,
    })
}

async fn setup_pods(
    options: &ServeOptions,
    booted: &boot::Booted,
) -> Result<Option<PodSetup>, BootError> {
    let Some(pod_options) = options.pods.clone() else {
        return Ok(None);
    };
    let backup_dir = booted.runtime.running.config().backup_dir().to_path_buf();
    let origin = booted
        .runtime
        .running
        .config()
        .canonical_origin()
        .map(str::to_owned);
    let state_dir = options.state_dir.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_pods(&pod_options, &backup_dir, &state_dir, origin.as_deref())
    })
    .await
    .map_err(|_| BootError::Interrupted)??;
    Ok(Some(prepared))
}

/// Reads the provider attestation key: an owner-only regular file, not a
/// symbolic link, holding one secret key as 64 hex digits or an nsec.
fn load_provider_attestation_key(
    path: &Path,
) -> Result<Arc<stratum_node_core::NostrSecretKey>, BootError> {
    let rules = crate::fsutil::ReadRules {
        owner_only: true,
        max_len: 128,
    };
    let bytes = zeroize::Zeroizing::new(
        crate::fsutil::read_regular(path, rules)
            .map_err(|err| BootError::ProviderAttestationKey(err.to_string()))?,
    );
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| BootError::ProviderAttestationKey("not text".into()))?
        .trim();
    stratum_node_core::NostrSecretKey::from_hex(text)
        .or_else(|_| stratum_node_core::NostrSecretKey::from_nsec(text))
        .map(Arc::new)
        .map_err(|_| BootError::ProviderAttestationKey("not a secret key".into()))
}

fn load_federation_tls(
    ca_file: Option<&Path>,
) -> Result<Option<Arc<rustls::ClientConfig>>, BootError> {
    ca_file
        .map(|path| {
            stratum_federation::client_config(path)
                .map_err(|err| BootError::FederationTls(err.to_string()))
        })
        .transpose()
}

/// Takes the state directory's exclusive lock (E3a.18) before boot touches
/// anything, creating the state directory's parent if it is missing. A
/// `--listen` override that is not loopback is refused first, as before.
fn lock_state_dir(
    state_dir: &Path,
    listen: Option<SocketAddr>,
    scope: OverrideScope,
) -> Result<StateLock, BootError> {
    if let (Some(addr), OverrideScope::LoopbackOnly) = (listen, scope) {
        boot::require_loopback(addr)?;
    }
    if let Some(parent) = state_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::fsutil::create_dir_all(parent).map_err(BootError::StateDir)?;
    }
    StateLock::acquire(state_dir).map_err(BootError::StateLocked)
}

/// The work state built before the server state (Step 3b-2): the runner
/// handle on a node with work, and the lease view tracker with a fresh
/// epoch and the start on the controller's monotonic clock.
fn work_state(options: &ServeOptions) -> Result<(Option<RunnerHandle>, ProxyView), BootError> {
    let runner = options
        .pods
        .as_ref()
        .and_then(PodOptions::work)
        .map(|work| RunnerHandle::new(&work.runner_socket));
    let epoch = stratum_work_wire::Epoch::generate().map_err(|_| {
        BootError::Socket(std::io::Error::other(
            "no random source for the lease view epoch",
        ))
    })?;
    Ok((runner, ProxyView::new(epoch, options.clock.monotonic())))
}

/// The egress service's tracker: with a service when the node has an egress
/// socket directory, without otherwise (the node then offers no egress).
fn egress_tracker(options: &ServeOptions) -> crate::egress::EgressTracker {
    let has_service = options
        .pods
        .as_ref()
        .and_then(PodOptions::work)
        .is_some_and(|work| work.egress_socket_dir.is_some());
    if has_service {
        crate::egress::EgressTracker::with_service()
    } else {
        crate::egress::EgressTracker::without_service()
    }
}

/// Starts every background task: the pod sockets and tasks on a node with
/// pods, the key sync worker, the work workers, the federation worker and
/// the memory prune.
fn spawn_background(
    app: &App,
    sockets: Option<PodSockets>,
    head_timeout: Duration,
) -> Vec<JoinHandle<std::io::Result<()>>> {
    let mut background = match sockets {
        Some(sockets) => spawn_pod_tasks(app, sockets, head_timeout),
        None => Vec::new(),
    };
    let key_sync = app.clone();
    background.push(tokio::spawn(async move {
        crate::keysync::run(key_sync).await;
        Ok(())
    }));
    background.push(spawn_finish_unkeyed(app));
    background.extend(spawn_work_workers(app));
    let fed_app = app.clone();
    background.push(tokio::spawn(async move {
        crate::federation::run(fed_app).await;
        Ok(())
    }));
    let checkpoint_app = app.clone();
    background.push(tokio::spawn(async move {
        crate::checkpoints::run(checkpoint_app).await;
        Ok(())
    }));
    let memory_app = app.clone();
    background.push(tokio::spawn(async move {
        crate::federation::run_memory_prune(memory_app).await;
        Ok(())
    }));
    background
}

/// Finishes, once at start, every installation the previous process left
/// without a key (contract "Installation": a restart finishes a row that
/// has no key). Boot reconciled the keys with the signer before the server
/// state existed, so a key the crashed process made but never recorded is
/// already destroyed. Runs on a blocking thread, taking each owner's lock
/// and then the writer lock as the routes do; a row the signer still
/// cannot finish is left for its member's next create resend, list or
/// show. Nothing happens on a node without pods or without a canonical
/// origin. The handle joins the other background tasks, so the state lock
/// is held until it ends.
fn spawn_finish_unkeyed(app: &App) -> JoinHandle<std::io::Result<()>> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(origin) = app.canonical_origin() {
            crate::api::finish_unkeyed(&app, None, &origin, app.clock.now());
        }
        Ok(())
    })
}

/// Starts the three work workers (Step 3b-2). Each returns at once on a
/// node without a runner, and stops when shutdown begins.
fn spawn_work_workers(app: &App) -> Vec<JoinHandle<std::io::Result<()>>> {
    let scheduler = app.clone();
    let reconcile = app.clone();
    let enforce = app.clone();
    vec![
        tokio::spawn(async move {
            crate::work::scheduler::run(scheduler).await;
            Ok(())
        }),
        tokio::spawn(async move {
            crate::work::reconcile::run(reconcile).await;
            Ok(())
        }),
        tokio::spawn(async move {
            crate::work::enforce::run(enforce).await;
            Ok(())
        }),
    ]
}

/// Serves `router` on `listener` until shutdown.
fn serve_socket(
    app: &App,
    listener: tokio::net::UnixListener,
    router: axum::Router,
    head_timeout: Duration,
) -> JoinHandle<std::io::Result<()>> {
    let router = router.into_make_service_with_connect_info::<Connection>();
    let listener = Limited::new(listener, MAX_SOCKET_CONNECTIONS, head_timeout);
    let stop = app.shutdown.subscribe();
    tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(until_shutdown(stop))
            .await
    })
}

/// Serves the tenant and gate sockets (and `proxy.sock` on a node with
/// work) and starts the reconciler and the free-space monitor; every task
/// stops when shutdown begins.
fn spawn_pod_tasks(
    app: &App,
    sockets: PodSockets,
    head_timeout: Duration,
) -> Vec<JoinHandle<std::io::Result<()>>> {
    let PodSockets {
        tenant,
        gate,
        proxy,
        egress,
    } = sockets;
    let mut background = Vec::new();
    if let Some(egress) = egress {
        background.push(serve_socket(
            app,
            egress,
            crate::api::egress_router(app.clone()),
            head_timeout,
        ));
    }
    if let Some(proxy) = proxy {
        background.push(serve_socket(
            app,
            proxy,
            crate::api::proxy_router(app.clone()),
            head_timeout,
        ));
    }
    background.push(serve_socket(
        app,
        tenant,
        crate::api::tenant_router(app.clone()),
        head_timeout,
    ));
    background.push(serve_socket(
        app,
        gate,
        crate::api::gate_router(app.clone()),
        head_timeout,
    ));
    let reconciler = app.clone();
    background.push(tokio::spawn(async move {
        crate::reconcile::run(reconciler).await;
        Ok(())
    }));
    let monitor = app.clone();
    background.push(tokio::spawn(async move {
        crate::reconcile::monitor_free_space(monitor).await;
        Ok(())
    }));
    let measurer = app.clone();
    background.push(tokio::spawn(async move {
        crate::quota::run(measurer).await;
        Ok(())
    }));
    background
}

/// The listeners of a node with pods.
struct PodSockets {
    tenant: tokio::net::UnixListener,
    gate: tokio::net::UnixListener,
    /// `proxy.sock`, on a node with work.
    proxy: Option<tokio::net::UnixListener>,
    /// `egress.sock`, on a node with work and an egress service.
    egress: Option<tokio::net::UnixListener>,
}

/// Builds the state of a node with pods from what [`prepare_pods`] set up;
/// returns it with its listeners.
fn assemble_pods(setup: PodSetup, options: &ServeOptions) -> Result<(Pods, PodSockets), BootError> {
    let pods = Pods {
        client: setup.client,
        directory: Directory::new(options.clock.monotonic()).map_err(BootError::Socket)?,
        writer: Arc::new(tokio::sync::Mutex::new(())),
        backup_running: AtomicBool::new(false),
        measurer: Measurer::default(),
        measure_interval: options.measure_interval,
        reconcile: Notify::new(),
        control_dir: setup.control_dir,
        pod_data_dir: setup.pod_data_dir,
        free_space: Arc::clone(&options.free_space),
        free_space_interval: options.free_space_interval,
        drain_timeout: options.drain_timeout,
        retry_base: options.provision_retry_base,
        fault: options.provision_fault,
    };
    let sockets = PodSockets {
        tenant: setup.tenant,
        gate: setup.gate,
        proxy: setup.proxy,
        egress: setup.egress,
    };
    Ok((pods, sockets))
}

/// What [`prepare_pods`] set up before the server state exists.
struct PodSetup {
    client: PodClient,
    tenant: tokio::net::UnixListener,
    gate: tokio::net::UnixListener,
    proxy: Option<tokio::net::UnixListener>,
    egress: Option<tokio::net::UnixListener>,
    control_dir: PathBuf,
    pod_data_dir: PathBuf,
}

/// Prepares a node with pods: refuses a control directory the pod archive
/// or a backup would contain, creates or loads the pod admin key, writes
/// the canonical origin, and binds both sockets, and `proxy.sock` in its
/// own directory on a node with work.
fn prepare_pods(
    options: &PodOptions,
    backup_dir: &Path,
    state_dir: &Path,
    origin: Option<&str>,
) -> Result<PodSetup, BootError> {
    crate::fsutil::create_dir_all(&options.control_dir).map_err(BootError::StateDir)?;
    let control_dir = std::fs::canonicalize(&options.control_dir).map_err(BootError::StateDir)?;
    let pod_data_dir = std::fs::canonicalize(&options.pod_data_dir).map_err(BootError::StateDir)?;
    let inside_backups =
        std::fs::canonicalize(backup_dir).is_ok_and(|backups| control_dir.starts_with(&backups));
    if control_dir.starts_with(&pod_data_dir) || inside_backups {
        return Err(BootError::ControlDirExposed);
    }
    let key = control::prepare_admin_key(&control_dir).map_err(BootError::Control)?;
    if let Some(origin) = origin {
        control::write_canonical_origin(&control_dir, origin).map_err(BootError::StateDir)?;
    }
    let tenant = sockets::bind(&options.run_dir, TENANT_SOCKET_NAME).map_err(BootError::Socket)?;
    let gate = sockets::bind(&options.run_dir, GATE_SOCKET_NAME).map_err(BootError::Socket)?;
    let proxy = match &options.work {
        Some(work) => Some(bind_proxy_socket(
            &work.proxy_socket_dir,
            &[&options.run_dir, &control_dir, state_dir],
        )?),
        None => None,
    };
    let egress = match &options.work {
        Some(WorkOptions {
            egress_socket_dir: Some(dir),
            proxy_socket_dir,
            ..
        }) => Some(bind_egress_socket(
            dir,
            &[&options.run_dir, &control_dir, state_dir, proxy_socket_dir],
        )?),
        _ => None,
    };
    Ok(PodSetup {
        client: PodClient::new(&options.pod_upstream, key),
        tenant,
        gate,
        proxy,
        egress,
        control_dir,
        pod_data_dir,
    })
}

/// Binds `egress.sock` in `dir` (Step 4f, slice 3), as `proxy.sock` is
/// bound: its own directory, refused when it is, holds or lies inside any
/// of `private`, which here also includes the proxy socket directory, so
/// that neither service's mount reaches the other's socket.
fn bind_egress_socket(
    dir: &Path,
    private: &[&Path],
) -> Result<tokio::net::UnixListener, BootError> {
    let existed = dir.exists();
    crate::fsutil::create_dir_all(dir).map_err(BootError::Socket)?;
    let shared = std::fs::canonicalize(dir).map_err(BootError::Socket)?;
    for other in private {
        let Ok(other) = std::fs::canonicalize(other) else {
            continue;
        };
        if shared.starts_with(&other) || other.starts_with(&shared) {
            // A refused start leaves no empty directory in what another
            // service mounts.
            if !existed {
                let _ = std::fs::remove_dir(&shared);
            }
            return Err(BootError::Socket(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the egress socket directory must be its own directory, apart from the run, control, state and proxy socket directories",
            )));
        }
    }
    sockets::bind(&shared, crate::sockets::EGRESS_SOCKET_NAME).map_err(BootError::Socket)
}

/// Binds `proxy.sock` in `dir` (Step 3b-2, plan §3.8): created if missing,
/// bound as the other sockets are (temporary name, mode `0600`, rename; a
/// stale socket is replaced, any other file refuses). The proxy mounts
/// `dir`, so the start is refused when `dir` is, holds or lies inside any
/// of `private` (the run, control and state directories): the proxy must
/// not reach `gate.sock`, `tenant.sock`, the pod admin key or the store.
fn bind_proxy_socket(dir: &Path, private: &[&Path]) -> Result<tokio::net::UnixListener, BootError> {
    crate::fsutil::create_dir_all(dir).map_err(BootError::Socket)?;
    let shared = std::fs::canonicalize(dir).map_err(BootError::Socket)?;
    for other in private {
        let Ok(other) = std::fs::canonicalize(other) else {
            continue;
        };
        if shared.starts_with(&other) || other.starts_with(&shared) {
            return Err(BootError::Socket(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the proxy socket directory must be its own directory, apart from the run, control and state directories",
            )));
        }
    }
    sockets::bind(&shared, PROXY_SOCKET_NAME).map_err(BootError::Socket)
}

#[cfg(test)]
mod note_store_error_tests {
    use super::note_store_error;

    #[test]
    fn a_failed_write_is_dropped_and_a_good_one_passes_through() {
        assert_eq!(note_store_error("op", Ok::<_, String>(3)), Some(3));
        assert_eq!(note_store_error("op", Err::<u8, _>("disk full")), None);
    }
}
