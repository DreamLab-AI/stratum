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
//! | `POST /v1/slots/{slot}/reserve` | [`ReserveRequest`] | [`Reserved`]; 404 `not_found` (slot not configured); 409 `conflict` (a reserve or wipe of the slot is running); 409 `workspace_mismatch`, `field` naming the cause (`marker`, `not_empty`, `daemon_view_differs` or a [`SlotProblem`]); 409 `slot_too_small`; 503 or 502 for the daemon |
//! | `POST /v1/slots/{slot}/wipe` | [`WipeRequest`] | [`Wiped`]; 404 `not_found`; 409 `conflict`; 409 `workspace_in_use`; 409 `workspace_mismatch` (`field` `marker` or a [`SlotProblem`]); 409 `workspace_wipe_incomplete` with `blocked`; 409 `wipe_running` (the call's wait ran out; the container still runs); 500 `wipe_failed` (no valid report); 503 or 502 for the daemon |
//!
//! Errors are `{"error":{"code","message","field"?,"blocked"?}}`
//! ([`WireError`]). The socket speaks HTTP/1.1 with JSON bodies, one
//! request per connection.
//!
//! # Workspace slots (Step 3b-3)
//!
//! A slot is an ext4 filesystem the host mounted under the workspace root.
//! The runner owns each slot's marker (the owner and generation the slot
//! belongs to) and refuses any act on a slot whose marker disagrees with
//! the request. `GET /v1/info` lists every configured slot ([`SlotInfo`]);
//! a create mounts a slot at [`WORKSPACE_TARGET`] only when
//! [`CreateRequest::workspace`] names it and its marker names the create's
//! owner and generation (else 409 `workspace_mismatch`). Emptiness checks
//! and wipes run in one-off containers that carry [`LABEL_ROLE`]; they are
//! never listed by `GET /v1/containers`.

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
/// The profile of a job with approved egress (Step 4f, slice 3): `job/1`
/// and one more read-only mount, the lease's directory of the egress
/// bridge at `/run/stratum-egress`. Still no network of its own.
pub const PROFILE_VERSION_EGRESS: &str = "job/2";
/// The profile of a job held by the start gate (issue 129): `job/1`, an
/// entrypoint that is the gate, the image's own entrypoint and command as
/// its command, and two more read-only mounts ([`GATE_TARGET`] and
/// [`RELEASE_DIR_TARGET`]). `job/2` is the egress profile, so the gated
/// profiles start at `job/3`.
pub const PROFILE_VERSION_GATED: &str = "job/3";
/// The profile of a held job with approved egress: [`PROFILE_VERSION_GATED`]
/// and the egress mount of [`PROFILE_VERSION_EGRESS`].
pub const PROFILE_VERSION_GATED_EGRESS: &str = "job/4";
/// Where a held job's container sees the start gate shim: the container's
/// entrypoint.
pub const GATE_TARGET: &str = "/.stratum/gate";
/// Where a held job's container sees the lease's release directory,
/// read-only. The runner releases the job by writing [`RELEASE_MARKER`]
/// there.
pub const RELEASE_DIR_TARGET: &str = "/.stratum/release";
/// The name of the file whose presence in the release directory releases a
/// held job.
pub const RELEASE_MARKER: &str = "go";
/// The label naming the workspace slot a container mounts: on a job
/// container with a workspace, and on every wipe and check container.
pub const LABEL_SLOT: &str = "org.stratum.slot";
/// The label naming a one-off container's role, `wipe` or `check`
/// ([`SlotRole`]). A job container never carries it.
pub const LABEL_ROLE: &str = "org.stratum.role";
/// The label on the runner's own container naming the node DID; the runner
/// finds its own image through it.
pub const LABEL_RUNNER: &str = "org.stratum.runner";
/// The versioned profile of a wipe or check container.
pub const WIPE_PROFILE_VERSION: &str = "wipe/1";
/// The versioned profile of a persistent interactive workspace worker (Step 4b).
pub const WORKSPACE_PROFILE_VERSION: &str = "workspace/1";
/// Value of [`LABEL_ROLE`] on a workspace worker container.
pub const ROLE_WORKSPACE: &str = "workspace";
/// HTTP `Upgrade` protocol token spoken over `runner.sock` for
/// `GET /v1/workspaces/attach`.
pub const RUNNER_PTY_UPGRADE: &str = "stratum-pty";
/// Where a slot is mounted in a job, wipe or check container.
pub const WORKSPACE_TARGET: &str = "/workspace";
/// Where a wipe or check container's report file is mounted.
pub const WIPE_REPORT_TARGET: &str = "/run/stratum-wipe/report.json";
/// The controller's client timeout for a wipe, and the runner's bound on
/// its own wait for a wipe container: 30 minutes.
pub const WIPE_TIMEOUT: Duration = Duration::from_secs(1800);
/// The controller's client timeout for a reserve. A reserve runs one check
/// container, whose wait the runner bounds at 60 s, so it answers inside
/// this.
pub const RESERVE_TIMEOUT: Duration = Duration::from_secs(90);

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
    /// 409: a workspace worker could not be created because a host
    /// directory the node mounts for the member does not exist. `field`
    /// names the setting: `workspace_gateway_dir` (the model gateway does not
    /// list the member), `workspace_memory_dir` (the shared memory does not),
    /// `workspace_auth_root`, `workspace_cache_root` or
    /// `workspace_member_skills_root` (the per-slot directory under that
    /// root is missing; also the field of a slot reserve's check container
    /// refused for the same reason: a wipe's container still answers
    /// `daemon_error`), or `mount` (any other).
    pub const MOUNT_SOURCE_MISSING: &str = "mount_source_missing";
    /// 409: a reserve found the slot's usable size below the request's
    /// `min_usable_bytes`. No marker was written.
    pub const SLOT_TOO_SMALL: &str = "slot_too_small";
    /// 409: the wipe's wait ran out and its container still runs. Sending
    /// the wipe again attaches to it.
    pub const WIPE_RUNNING: &str = "wipe_running";
    /// 409: the create is for a held job and the image names neither an
    /// entrypoint nor a command, so the gate would have nothing to run.
    pub const IMAGE_HAS_NO_COMMAND: &str = "image_has_no_command";
    /// 409: a release was asked for a container the start gate does not
    /// hold: the runner has no gate, or the container was made without it.
    pub const NOT_GATED: &str = "not_gated";
    /// 500: the wipe container ended without a valid report. The marker
    /// still records the wipe as begun.
    pub const WIPE_FAILED: &str = "wipe_failed";
}

/// Returns `true` when `name` is a slot name: `slot` followed by one to
/// three decimal digits, the host script's grammar.
///
/// The runner refuses any other configured name, and [`RunnerClient`]
/// sends no request for one, so a slot name is always safe in a path, a
/// container name and a label.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::is_slot_name;
///
/// assert!(is_slot_name("slot0"));
/// assert!(is_slot_name("slot127"));
/// assert!(!is_slot_name("slot"));
/// assert!(!is_slot_name("slot1000"));
/// assert!(!is_slot_name("slot-1"));
/// assert!(!is_slot_name("markers"));
/// assert!(!is_slot_name("slot1/../slot2"));
/// ```
pub fn is_slot_name(name: &str) -> bool {
    name.strip_prefix("slot").is_some_and(|digits| {
        (1..=3).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// The role of a one-off container the runner starts on a slot: the value
/// of [`LABEL_ROLE`], and the middle of the container's name.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::SlotRole;
///
/// assert_eq!(SlotRole::Wipe.as_str(), "wipe");
/// assert_eq!(SlotRole::Check.as_str(), "check");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SlotRole {
    /// Deletes every entry in the slot.
    Wipe,
    /// Counts the slot's entries and reads its filesystem; changes nothing.
    Check,
}

impl SlotRole {
    /// Returns the label value and name part.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wipe => "wipe",
            Self::Check => "check",
        }
    }
}

/// Returns the name of the one-off container of `role` on `slot`, for the
/// node with key `node`: `stratum-<first 16 hex of the node key>-<role>-<slot>`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::DidNostr;
/// use stratum_work_wire::runner::{slot_container_name, SlotRole};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// assert_eq!(slot_container_name(&node, SlotRole::Wipe, "slot1"), "stratum-79be667ef9dcbbac-wipe-slot1");
/// assert_eq!(slot_container_name(&node, SlotRole::Check, "slot1"), "stratum-79be667ef9dcbbac-check-slot1");
/// # Ok(())
/// # }
/// ```
pub fn slot_container_name(node: &DidNostr, role: SlotRole, slot: &str) -> String {
    let key = node.to_hex();
    format!("stratum-{}-{}-{slot}", &key[..16], role.as_str())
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

/// What is wrong with a slot, as the runner sees it. A slot with a problem
/// is never reserved, mounted or wiped; in a 409 `workspace_mismatch` the
/// problem's name is the `field`.
///
/// The problems are evaluated in declaration order up to `SizeChanged`,
/// and the first that applies is reported.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::SlotProblem;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(serde_json::to_string(&SlotProblem::NotMounted)?, "\"not_mounted\"");
/// assert_eq!(SlotProblem::FilesystemChanged.as_str(), "filesystem_changed");
/// assert_eq!(SlotProblem::from_name("not_ext4"), Some(SlotProblem::NotExt4));
/// assert_eq!(SlotProblem::from_name("marker"), None);
/// assert!(SlotProblem::WrongOwner.is_filesystem());
/// assert!(!SlotProblem::MarkerOtherNode.is_filesystem());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SlotProblem {
    /// The slot's directory is not a mount point: the host has not mounted
    /// the slot, and a write would land on the filesystem beneath.
    NotMounted,
    /// The slot's filesystem is not ext4.
    NotExt4,
    /// The slot's root is not owned by the tenant-mapped job user.
    WrongOwner,
    /// The filesystem's size differs from the size the marker recorded.
    SizeChanged,
    /// The filesystem's identity differs from the one the marker recorded:
    /// another filesystem is mounted in the slot's place.
    FilesystemChanged,
    /// The marker exists and cannot be read as a marker.
    MarkerUnreadable,
    /// The marker was written by a runner of another node.
    MarkerOtherNode,
    /// The slot could not be examined at all.
    Unreadable,
}

impl SlotProblem {
    /// Every problem, in declaration order.
    pub const ALL: [Self; 8] = [
        Self::NotMounted,
        Self::NotExt4,
        Self::WrongOwner,
        Self::SizeChanged,
        Self::FilesystemChanged,
        Self::MarkerUnreadable,
        Self::MarkerOtherNode,
        Self::Unreadable,
    ];

    /// Returns the wire name, which is also the `field` of a
    /// `workspace_mismatch` refusal caused by the problem.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotMounted => "not_mounted",
            Self::NotExt4 => "not_ext4",
            Self::WrongOwner => "wrong_owner",
            Self::SizeChanged => "size_changed",
            Self::FilesystemChanged => "filesystem_changed",
            Self::MarkerUnreadable => "marker_unreadable",
            Self::MarkerOtherNode => "marker_other_node",
            Self::Unreadable => "unreadable",
        }
    }

    /// Returns the problem named `name`, exactly and case-sensitively: the
    /// reading of a refusal's `field`.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == name)
    }

    /// Returns `true` for the problems of the filesystem itself (not
    /// mounted, not ext4, wrong owner, size or identity changed), as
    /// opposed to those of the marker. A slot assigned to an owner whose
    /// marker still matches keeps that owner through a filesystem problem,
    /// because the host can put it right.
    pub fn is_filesystem(self) -> bool {
        matches!(
            self,
            Self::NotMounted
                | Self::NotExt4
                | Self::WrongOwner
                | Self::SizeChanged
                | Self::FilesystemChanged
        )
    }
}

impl std::fmt::Display for SlotProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One configured workspace slot, in `GET /v1/info`.
///
/// `wiping` and `problem` may be absent in an answer, and then read as
/// `false` and `null`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::{SlotInfo, SlotProblem};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let healthy: SlotInfo = serde_json::from_str(
///     r#"{"slot":"slot0","total_bytes":1182793728,"usable_bytes":1077936128,"marker":null}"#,
/// )?;
/// assert!(!healthy.wiping);
/// assert_eq!(healthy.problem, None);
/// let unmounted: SlotInfo = serde_json::from_str(
///     r#"{"slot":"slot1","total_bytes":0,"usable_bytes":null,"marker":null,"wiping":false,"problem":"not_mounted"}"#,
/// )?;
/// assert_eq!(unmounted.problem, Some(SlotProblem::NotMounted));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotInfo {
    /// The slot's name.
    pub slot: String,
    /// The slot's filesystem size now, in bytes (`f_blocks × f_frsize`);
    /// 0 when it cannot be read.
    pub total_bytes: u64,
    /// The usable size, in bytes: the marker's, measured at reservation;
    /// for a healthy slot without a marker, what is available now
    /// (`f_bavail × f_frsize`).
    pub usable_bytes: Option<u64>,
    /// The slot's marker, when it names an owner and generation.
    pub marker: Option<SlotMarker>,
    /// Whether the marker records a wipe begun, or a wipe is running.
    #[serde(default)]
    pub wiping: bool,
    /// What is wrong with the slot, if anything.
    #[serde(default)]
    pub problem: Option<SlotProblem>,
}

/// The body of `POST /v1/slots/{slot}/reserve`: who the slot is for, and
/// the least usable size it must show.
///
/// # Examples
///
/// ```
/// use stratum_node_core::DidNostr;
/// use stratum_work_wire::runner::ReserveRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let hex = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// let body = ReserveRequest { owner: DidNostr::from_hex(hex)?, generation: 3, min_usable_bytes: 1_073_741_824 };
/// assert_eq!(
///     serde_json::to_string(&body)?,
///     format!(r#"{{"owner":"{hex}","generation":3,"min_usable_bytes":1073741824}}"#),
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReserveRequest {
    /// The owner, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation.
    pub generation: u64,
    /// The node's `limits.workspace_bytes_per_tenant`: a slot whose usable
    /// size is below it is refused 409 `slot_too_small`.
    pub min_usable_bytes: u64,
}

/// The answer to a reserve: the slot now carries the owner's marker.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Reserved {
    /// The slot.
    pub slot: String,
    /// The filesystem's size, in bytes, as the marker records it.
    pub total_bytes: u64,
    /// The usable size measured while the slot was empty, in bytes, as
    /// the marker records it.
    pub usable_bytes: u64,
}

/// The body of `POST /v1/slots/{slot}/wipe`.
///
/// Without `quarantined`, the slot's marker must be absent or name
/// `expect` (with or without a wipe begun); any other marker is 409
/// `workspace_mismatch`. With `quarantined: true` any marker is accepted:
/// the administrator has read what it names.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::WipeRequest;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let body: WipeRequest = serde_json::from_str(r#"{"expect":null,"quarantined":true}"#)?;
/// assert!(body.quarantined && body.expect.is_none());
/// // `expect` is always written, so a caller cannot leave it out by mistake.
/// assert!(serde_json::from_str::<WipeRequest>(r#"{"quarantined":true}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WipeRequest {
    /// The owner and generation whose data the caller means to delete;
    /// `null` for a quarantined slot.
    #[serde(deserialize_with = "required_option")]
    pub expect: Option<SlotMarker>,
    /// Whether the slot is wiped whatever its marker names.
    #[serde(default)]
    pub quarantined: bool,
}

/// Reads a member that may be `null` but must be present.
fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// The answer to a wipe: the slot is empty and its marker is gone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Wiped {
    /// The slot.
    pub slot: String,
    /// The entries the run that finished removed.
    pub entries_removed: u64,
}

/// An entry a wipe could not remove, in a `workspace_wipe_incomplete`
/// refusal's `blocked`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockedEntry {
    /// The entry, relative to the slot's root; bytes that are not UTF-8
    /// are written `\xNN`, and the path is cut at 1024 bytes.
    pub path: String,
    /// Why the wipe stopped at it: `mount_point`, `mount_id_unavailable`,
    /// `not_owned`, `changed`, `repair_unavailable` or `sync_failed`.
    pub reason: String,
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
    /// The configured workspace slots, by name; empty on a runner started
    /// without slots.
    pub slots: Vec<SlotInfo>,
}

/// The answer to `GET /v1/images/{image_id}`: what approval needs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageFacts {
    /// The image.
    pub image_id: ImageId,
    /// The image configuration's `Volumes` entries; approval refuses any.
    pub volumes: Vec<String>,
    /// The image configuration's `Entrypoint`, empty when it has none. The
    /// runner reads it from the daemon to build a held job's command. It is
    /// runner-internal and never serialised, so `GET /v1/images/{image_id}`
    /// answers exactly what it always has.
    #[serde(skip)]
    pub entrypoint: Vec<String>,
    /// The image configuration's `Cmd`, empty when it has none; runner-internal
    /// and never serialised, like `entrypoint`.
    #[serde(skip)]
    pub cmd: Vec<String>,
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

/// A workspace mount: the slot a create mounts at [`WORKSPACE_TARGET`].
///
/// The runner accepts it only for a configured slot whose marker names the
/// create's owner and generation and whose filesystem shows no problem;
/// otherwise the create is refused 409 `workspace_mismatch` (400
/// `bad_request` for a slot it does not have).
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
    /// The workspace mount; `null` for a job without a workspace.
    pub workspace: Option<WorkspaceMount>,
    /// Whether the job has approved egress (Step 4f, slice 3): the runner
    /// then mounts the lease's directory of the egress bridge, read-only,
    /// at `/run/stratum-egress`. The container keeps no network. Absent
    /// (false) it is not serialised, so a create without egress is the
    /// body it always was; a runner older than slice 3 refuses a create
    /// that carries it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub egress: bool,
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
    /// `true` when the start gate holds the job's original command: the
    /// runner has verified the limits and has not released the container.
    /// The controller releases it ([`RunnerClient::release`]) once the
    /// signing window is open. `false`, and absent from the answer, for a
    /// runner without the gate and for a container already released.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// `true` when the start gate had already released the container: its
    /// payload may have run, and may have exited. The controller records the
    /// lease as started instead of counting a limits failure. Absent when
    /// false, and from a runner without the gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub released: bool,
}

/// The answer to `POST /v1/containers/{lease}/release`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Released {
    /// The container's state after the release.
    pub state: ContainerState,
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
    /// The workspace slot mounted, from the [`LABEL_SLOT`] label; `null`
    /// for a job without a workspace.
    pub slot: Option<String>,
    /// `true` when the start gate still holds the job: running, gated and
    /// not released. The controller's reconcile sends the release again for
    /// a started lease whose container is held. Absent when false and from
    /// a runner without the gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

/// The answer to `GET /v1/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ContainerList {
    /// The containers carrying the node's label (and the owner's, when
    /// asked).
    pub containers: Vec<ContainerEntry>,
    /// The workspace workers carrying the node's label (and the owner's,
    /// when asked). A workspace worker has no lease or installation, so it
    /// is not a [`ContainerEntry`]; it is listed here so that a controller
    /// proving an owner's work stopped sees it. Absent from an older
    /// runner's answer, and left out of the answer when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<WorkspaceEntry>,
}

/// One workspace worker in `GET /v1/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    /// The owner label, as 64 hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The generation label.
    pub generation: u64,
    /// The state.
    pub state: ContainerState,
    /// The workspace slot mounted, from the [`LABEL_SLOT`] label.
    pub slot: Option<String>,
}

/// The answer to `DELETE /v1/containers/{lease}`: `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Removed {}

/// The answer to `POST /v1/egress/{lease}`: `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EgressPrepared {}

/// An error answer on an internal socket:
/// `{"error":{"code","message","field"?,"blocked"?}}`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::runner::{BlockedEntry, WireError};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let plain = WireError::new("conflict", "the container is running", None);
/// assert_eq!(
///     serde_json::to_string(&plain)?,
///     r#"{"error":{"code":"conflict","message":"the container is running"}}"#,
/// );
/// let blocked = WireError::new("workspace_wipe_incomplete", "the wipe stopped", None)
///     .with_blocked(vec![BlockedEntry { path: "a/b".to_owned(), reason: "mount_point".to_owned() }]);
/// assert!(serde_json::to_string(&blocked)?.ends_with(r#""blocked":[{"path":"a/b","reason":"mount_point"}]}}"#));
/// # Ok(())
/// # }
/// ```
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
    /// For `bad_request`, the member that failed; for
    /// `workspace_mismatch`, the cause (`marker`, `not_empty`,
    /// `daemon_view_differs` or a [`SlotProblem`]'s name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// For `workspace_wipe_incomplete`, the entries the wipe stopped at;
    /// absent otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<BlockedEntry>,
}

impl WireError {
    /// Builds an error answer.
    pub fn new(code: &str, message: &str, field: Option<&str>) -> Self {
        Self {
            error: WireErrorBody {
                code: code.to_owned(),
                message: message.to_owned(),
                field: field.map(str::to_owned),
                blocked: Vec::new(),
            },
        }
    }

    /// The same answer naming the entries a wipe stopped at.
    #[must_use]
    pub fn with_blocked(mut self, blocked: Vec<BlockedEntry>) -> Self {
        self.error.blocked = blocked;
        self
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
    /// The peer refused with an error answer that names blocked entries:
    /// a wipe that stopped (`workspace_wipe_incomplete`). An answer whose
    /// `blocked` is empty or absent is [`ClientError::Refused`].
    #[error("refused: {status} {code}, naming {} blocked entries", blocked.len())]
    Blocked {
        /// The HTTP status.
        status: u16,
        /// The `error.code`.
        code: String,
        /// The `error.message`.
        message: String,
        /// The `error.blocked`: the entries the wipe stopped at, never
        /// empty.
        blocked: Vec<BlockedEntry>,
    },
    /// The answer is not the route's JSON shape.
    #[error("answer is malformed")]
    Protocol,
    /// The slot name is not a slot name ([`is_slot_name`]). Nothing was
    /// sent.
    #[error("slot name is malformed; nothing was sent")]
    InvalidSlot,
}

impl ClientError {
    /// The refusal's `error.code`, if the peer refused.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Refused { code, .. } | Self::Blocked { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The refusal's `error.field`, if the peer refused and named one. For
    /// `workspace_mismatch` it is the cause: `marker`, `not_empty`,
    /// `daemon_view_differs` or a [`SlotProblem`]'s name.
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::Refused { field, .. } => field.as_deref(),
            _ => None,
        }
    }

    /// The entries a refused wipe stopped at; empty for any other error.
    pub fn blocked(&self) -> &[BlockedEntry] {
        match self {
            Self::Blocked { blocked, .. } => blocked,
            _ => &[],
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
    if !error.error.blocked.is_empty() {
        return Err(ClientError::Blocked {
            status: response.status,
            code: error.error.code,
            message: error.error.message,
            blocked: error.error.blocked,
        });
    }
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

    /// `POST /v1/containers/{lease}/release`: lets a held job's original
    /// command run. The runner reads the limits again first. Idempotent.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `not_found`, `not_gated` or `conflict`;
    /// the runner answers `conflict` when the container has not been
    /// started, when it is not running and was never released, when the
    /// limits no longer match (it has then killed the container), and when
    /// the release marker could not be written; [`ClientError::Io`] and
    /// [`ClientError::Protocol`].
    pub fn release(&self, lease: &LeaseId) -> Result<Released, ClientError> {
        self.post(&format!("/v1/containers/{lease}/release"), None)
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

    /// `POST /v1/egress/{lease}`: the runner makes `<egress bridge>/<lease>`,
    /// a directory it owns and the egress service cannot replace, so that
    /// the service can place the lease's `egress.sock` inside it. Idempotent.
    /// Call it before the create of a job with approved egress.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `conflict` when the runner has no
    /// egress bridge or the bridge is not as the runner requires;
    /// [`ClientError::Io`] and [`ClientError::Protocol`].
    pub fn prepare_egress(&self, lease: &LeaseId) -> Result<EgressPrepared, ClientError> {
        self.post(&format!("/v1/egress/{lease}"), None)
    }

    /// `POST /v1/slots/{slot}/reserve`: checks that the slot is mounted,
    /// ext4, owned by the job user and empty, then writes the owner's
    /// marker. Reserving again for the same owner and generation answers
    /// the marker's sizes.
    ///
    /// The runner starts one check container, so call this on a client
    /// built [`with_timeout`](Self::with_timeout)`(`[`RESERVE_TIMEOUT`]`)`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_core::DidNostr;
    /// use stratum_work_wire::runner::{ReserveRequest, RunnerClient, RESERVE_TIMEOUT};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
    /// let runner = RunnerClient::new("/run/runner/runner.sock").with_timeout(RESERVE_TIMEOUT);
    /// let request = ReserveRequest { owner, generation: 1, min_usable_bytes: 1 << 30 };
    /// let reserved = runner.reserve("slot0", &request)?;
    /// println!("{}: {} bytes usable", reserved.slot, reserved.usable_bytes);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidSlot`] for a malformed name, before anything
    /// is sent. [`ClientError::Refused`] with `not_found`, `conflict`,
    /// `workspace_mismatch` (its `field` names the cause) or
    /// `slot_too_small`; [`ClientError::Io`] when the outcome is unknown;
    /// [`ClientError::Protocol`].
    pub fn reserve(&self, slot: &str, request: &ReserveRequest) -> Result<Reserved, ClientError> {
        if !is_slot_name(slot) {
            return Err(ClientError::InvalidSlot);
        }
        let body = serde_json::to_vec(request).map_err(|_| ClientError::Protocol)?;
        self.post(&format!("/v1/slots/{slot}/reserve"), Some(&body))
    }

    /// `POST /v1/slots/{slot}/wipe`: deletes every entry in the slot in a
    /// one-off container, then removes the marker. It cannot be undone.
    ///
    /// A wipe can take up to 30 minutes, so call this on a client built
    /// [`with_timeout`](Self::with_timeout)`(`[`WIPE_TIMEOUT`]`)`. Sending
    /// it again while the wipe container runs attaches to that container.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_work_wire::runner::{RunnerClient, WipeRequest, WIPE_TIMEOUT};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let runner = RunnerClient::new("/run/runner/runner.sock").with_timeout(WIPE_TIMEOUT);
    /// let wiped = runner.wipe("slot2", &WipeRequest { expect: None, quarantined: true })?;
    /// println!("{}: {} entries removed", wiped.slot, wiped.entries_removed);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidSlot`] for a malformed name, before anything
    /// is sent. [`ClientError::Refused`] with `not_found`, `conflict`,
    /// `workspace_in_use`, `workspace_mismatch`, `wipe_running` or
    /// `wipe_failed`; [`ClientError::Blocked`] with
    /// `workspace_wipe_incomplete` and the entries; [`ClientError::Io`]
    /// when the outcome is unknown (the wipe may still be running);
    /// [`ClientError::Protocol`].
    pub fn wipe(&self, slot: &str, request: &WipeRequest) -> Result<Wiped, ClientError> {
        if !is_slot_name(slot) {
            return Err(ClientError::InvalidSlot);
        }
        let body = serde_json::to_vec(request).map_err(|_| ClientError::Protocol)?;
        self.post(&format!("/v1/slots/{slot}/wipe"), Some(&body))
    }

    /// `POST /v1/workspaces/ensure`: starts or reuses the owner's persistent
    /// workspace worker container with their assigned slot mounted at
    /// [`WORKSPACE_TARGET`].
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidSlot`] when `request.slot` is malformed;
    /// [`ClientError::Refused`] with `workspace_unavailable`, `workspace_mismatch`,
    /// `image_absent` or `image_has_volumes`; [`ClientError::Io`] or
    /// [`ClientError::Protocol`].
    pub fn ensure_workspace(
        &self,
        request: &WorkspaceEnsureRequest,
    ) -> Result<WorkspaceEnsured, ClientError> {
        if !is_slot_name(&request.slot) {
            return Err(ClientError::InvalidSlot);
        }
        let body = serde_json::to_vec(request).map_err(|_| ClientError::Protocol)?;
        self.post("/v1/workspaces/ensure", Some(&body))
    }
}

/// Request body of `POST /v1/workspaces/ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceEnsureRequest {
    /// Owner's `did:nostr`, serialised as 64 lower-case hex digits.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// Owner's membership generation.
    pub generation: u64,
    /// Workspace slot assigned to `(owner, generation)`.
    pub slot: String,
}

/// Response body of `POST /v1/workspaces/ensure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEnsured {
    /// Full container ID of the running workspace worker.
    pub container_id: String,
    /// Workspace slot mounted at `/workspace`.
    pub slot: String,
    /// `true` when an existing running workspace worker was reused.
    pub reused: bool,
}

/// Header names carried on `GET /v1/workspaces/attach` (`Upgrade: stratum-pty`)
/// over `runner.sock`.
pub mod attach_headers {
    /// Runner upgrade response capability for attached, private window views.
    pub const WINDOWS: &str = "x-stratum-windows";
    /// Owner's 64-char hex pubkey.
    pub const OWNER: &str = "x-stratum-owner";
    /// Owner's membership generation (decimal `u64`).
    pub const GENERATION: &str = "x-stratum-generation";
    /// Assigned workspace slot name.
    pub const SLOT: &str = "x-stratum-slot";
    /// Private tmux session name.
    pub const SESSION: &str = "x-stratum-session";
    /// Initial terminal columns.
    pub const COLS: &str = "x-stratum-cols";
    /// Initial terminal rows.
    pub const ROWS: &str = "x-stratum-rows";
}

/// Opt-in text controls on an already authenticated attachment.
/// Neither a session name nor a command can be supplied.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum WindowControl {
    /// Discover the windows in the attached session.
    WindowList {},
    /// Open a private view of one previously listed window.
    WindowSwitch {
        /// Stable tmux window ID.
        id: String,
        /// Explicit client confirmation required.
        confirm: bool,
    },
    /// Resume input only after processing the switch boundary.
    WindowResume {
        /// One-use challenge returned with the new view.
        nonce: String,
    },
}

/// Binary frame tags on the upgraded `stratum-pty` stream over `runner.sock`.
///
/// Each frame is `[tag: u8][len: u32 BE][payload: len bytes]`.
pub mod pty_frame {
    /// One JSON window control (in) or metadata reply (out), never PTY bytes.
    pub const WINDOW: u8 = 0x04;
    /// Raw PTY stdin/stdout bytes (`len <= 65536`).
    pub const DATA: u8 = 0x01;
    /// Terminal resize (`len == 4`, `[cols: u16 BE][rows: u16 BE]`).
    pub const RESIZE: u8 = 0x02;
    /// End of stream. From the controller, and from a runner whose PTY
    /// ended, `len == 0`. A runner that ends the relay for a reason of its
    /// own sends one `EOF` after a whole frame, with the reason as ASCII
    /// text: `pty_write_timeout`, `pty_write_failed` or `protocol_error`.
    /// A reader must accept any payload of up to `MAX_LEN` bytes and must
    /// not show it unchecked: the controller shows only these three names,
    /// and `runner_ended` for anything else.
    pub const EOF: u8 = 0x03;
    /// Maximum payload length for a single PTY frame: 64 KiB.
    pub const MAX_LEN: usize = 64 * 1024;
}
