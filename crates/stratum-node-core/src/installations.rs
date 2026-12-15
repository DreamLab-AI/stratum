//! Wire shapes of applications, installations, grants and jobs: the
//! administrator's application routes and the member's tenant routes.
//!
//! Identifiers are 32 lower-case hex digits drawn by the controller from
//! the operating system's generator; this crate does no I/O, so callers
//! build them with `from_bytes`. States serialise as their lower-case
//! `snake_case` names.
//!
//! Request types deny unknown members and serialise in declaration order,
//! so a client signs exactly the bytes it sends. Every `POST` body carries
//! an `operation_id`, which the node binds to the action, the target, the
//! generation and the body's SHA-256, as Step 3a's member routes do.
//! Response types ignore members they do not name, so a newer node stays
//! readable by an older client.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::app_egress::{EgressApproval, OfferedEgress};
use crate::calendar::{CalendarError, CalendarSchedule, MissedPolicy};
use crate::did::DidNostr;
use crate::encoding;
use crate::grant::OfferedGrant;
use crate::id::{OperationId, ParseIdError, Sha256Digest, UnixTime};
use crate::manifest::{ContainerPath, ImageId, Manifest, ParseNameError, WorkspaceMode};
use crate::members::Enforcement;

/// Defines a 16-byte identifier written as 32 lower-case hex digits.
macro_rules! hex16_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; 16]);

        impl $name {
            /// Wraps raw bytes, normally 16 bytes from the operating
            /// system's generator.
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// Returns the raw bytes.
            pub const fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }

            /// Returns the 32 lower-case hex digits.
            pub fn to_hex(&self) -> String {
                hex::encode(self.0)
            }
        }

        impl From<[u8; 16]> for $name {
            fn from(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_hex())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.to_hex())
            }
        }

        impl FromStr for $name {
            type Err = ParseIdError;

            /// Parses exactly 32 lower-case hex digits.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                encoding::decode_lower_hex::<16>(text)
                    .map(Self)
                    .ok_or(ParseIdError::InvalidHex { expected: 32 })
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.to_hex())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

hex16_id!(
    /// The identifier of an approved application.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ApplicationId;
    ///
    /// # fn main() -> Result<(), stratum_node_core::ParseIdError> {
    /// let id = ApplicationId::from_bytes([0xab; 16]);
    /// assert_eq!(id.to_string(), "ab".repeat(16));
    /// assert_eq!(id.to_string().parse::<ApplicationId>()?, id);
    /// assert!("AB".repeat(16).parse::<ApplicationId>().is_err());
    /// # Ok(())
    /// # }
    /// ```
    ApplicationId
);

hex16_id!(
    /// The identifier of an installation: one member's use of one
    /// application, with its own key. It is a single lower-case segment, so
    /// it fits the tenant route grammar and the report's resource name.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::InstallationId;
    ///
    /// let id = InstallationId::from_bytes([1; 16]);
    /// assert_eq!(id.to_hex(), "01".repeat(16));
    /// ```
    InstallationId
);

hex16_id!(
    /// The identifier of a job: one installation's work for one period.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::JobId;
    ///
    /// assert!("0".repeat(31).parse::<JobId>().is_err());
    /// ```
    JobId
);

/// Defines a fieldless enum with one wire name per variant, and its
/// `ALL`, `as_str`, `Display`, `FromStr` and string serde.
macro_rules! named_enum {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$vdoc])* $variant,)+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// Returns the wire name.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = ParseNameError;

            /// Parses a wire name, exactly and case-sensitively.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.as_str() == text)
                    .ok_or(ParseNameError)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(|_| {
                    serde::de::Error::custom(concat!("not a known ", stringify!($name)))
                })
            }
        }
    };
}

named_enum!(
    /// An application's state. `disabled` is terminal.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::ApplicationState;
    ///
    /// # fn main() -> Result<(), serde_json::Error> {
    /// assert_eq!(serde_json::to_string(&ApplicationState::Approved)?, "\"approved\"");
    /// assert!(ApplicationState::Disabled.is_terminal());
    /// # Ok(())
    /// # }
    /// ```
    ApplicationState {
        /// New installations may be made.
        Approved => "approved",
        /// No new installations; existing ones keep running.
        Withdrawn => "withdrawn",
        /// Emergency stop: every installation's key is disabled for the
        /// reason `application` and every live lease revoked.
        Disabled => "disabled",
    }
);

impl ApplicationState {
    /// Returns `true` for `disabled`.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Disabled)
    }
}

named_enum!(
    /// An installation's state. `withdrawn` and `removed` are terminal.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::InstallationState;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// assert_eq!("pending_consent".parse::<InstallationState>()?, InstallationState::PendingConsent);
    /// assert!(InstallationState::Removed.is_terminal());
    /// # Ok(())
    /// # }
    /// ```
    InstallationState {
        /// Made, with its key; waiting for the member's consent.
        PendingConsent => "pending_consent",
        /// Consented: its key is enabled and jobs run.
        Active => "active",
        /// Withdrawn by the member.
        Withdrawn => "withdrawn",
        /// The member was removed.
        Removed => "removed",
    }
);

impl InstallationState {
    /// Returns `true` for `withdrawn` and `removed`.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Withdrawn | Self::Removed)
    }
}

named_enum!(
    /// The node's record of a grant, per installation and container: what
    /// the member's client has told it, signed, at a point in time. It is
    /// not an observation of the pod's ACLs.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::GrantState;
    ///
    /// assert_eq!(GrantState::CleanupReported.as_str(), "cleanup_reported");
    /// ```
    GrantState {
        /// Offered at installation.
        Offered => "offered",
        /// The member's consent named it.
        Consented => "consented",
        /// Withdrawn; the member's client has not yet reported the cleanup.
        Withdrawn => "withdrawn",
        /// The member's client reported removing it and reading the ACL
        /// back.
        CleanupReported => "cleanup_reported",
    }
);

named_enum!(
    /// A job's state.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::JobState;
    ///
    /// assert!(JobState::Succeeded.is_terminal());
    /// assert!(!JobState::Running.is_terminal());
    /// assert_eq!(JobState::ALL.len(), 7);
    /// ```
    JobState {
        /// Waiting for a lease, perhaps until `next_eligible_at`.
        Pending => "pending",
        /// An attempt holds a current lease.
        Running => "running",
        /// The job reported `created` or `existing`.
        Succeeded => "succeeded",
        /// Out of attempts, or a final refusal.
        Failed => "failed",
        /// Its lease was revoked, or it was cancelled while pending.
        Cancelled => "cancelled",
        /// The job reported `conflict`.
        Conflict => "conflict",
        /// A later period ran instead.
        Skipped => "skipped",
    }
);

impl JobState {
    /// Returns `true` for every state but `pending` and `running`.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

named_enum!(
    /// A lease's state. Only `claimed` and `started` are current.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::LeaseState;
    ///
    /// assert!(LeaseState::Claimed.is_current());
    /// assert!(!LeaseState::Ended.is_current());
    /// ```
    LeaseState {
        /// Claimed; the container may not have started.
        Claimed => "claimed",
        /// The container runs with its limits verified and the signing
        /// window open.
        Started => "started",
        /// Ended by a result, or by the container exiting without one.
        Ended => "ended",
        /// Revoked by withdrawal, suspension, application disable or
        /// removal.
        Revoked => "revoked",
        /// Its deadline passed, or a restore expired it.
        Expired => "expired",
    }
);

impl LeaseState {
    /// Returns `true` for `claimed` and `started`.
    pub fn is_current(self) -> bool {
        matches!(self, Self::Claimed | Self::Started)
    }
}

named_enum!(
    /// A reason an application key is disabled. A key is enabled when it
    /// has none and is not destroyed.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::KeyReason;
    ///
    /// # fn main() -> Result<(), serde_json::Error> {
    /// let reasons = vec![KeyReason::Suspension, KeyReason::Restore];
    /// assert_eq!(serde_json::to_string(&reasons)?, r#"["suspension","restore"]"#);
    /// # Ok(())
    /// # }
    /// ```
    KeyReason {
        /// The owner is suspended.
        Suspension => "suspension",
        /// The application was disabled.
        Application => "application",
        /// The installation was withdrawn.
        Withdrawal => "withdrawal",
        /// The keystore was restored; the owner's `resume` removes it.
        Restore => "restore",
    }
);

named_enum!(
    /// The state of an installation's key as the node wants it: `enabled`
    /// when it has no disable reason, else `disabled`, or `destroyed`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::KeyStatus;
    ///
    /// assert_eq!(KeyStatus::Enabled.to_string(), "enabled");
    /// ```
    KeyStatus {
        /// No disable reason.
        Enabled => "enabled",
        /// At least one disable reason.
        Disabled => "disabled",
        /// Destroyed at the signer, or marked for destruction.
        Destroyed => "destroyed",
    }
);

named_enum!(
    /// Whether the signer is known to refuse the keys an enforcement covers.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::KeysPart;
    ///
    /// assert_eq!(KeysPart::Disabling.as_str(), "disabling");
    /// ```
    KeysPart {
        /// A disable is committed and not yet confirmed at the current key
        /// revision with no window open. An unreachable signer leaves it
        /// here.
        Disabling => "disabling",
        /// Every key is confirmed disabled with no window open.
        Disabled => "disabled",
    }
);

named_enum!(
    /// Whether the work an enforcement covers is known to have stopped.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::WorkPart;
    ///
    /// assert_eq!(WorkPart::Stopped.as_str(), "stopped");
    /// ```
    WorkPart {
        /// A container may still run, or a create's outcome is unknown. An
        /// unreachable runner leaves it here.
        Stopping => "stopping",
        /// Every container is shown stopped and no create of unknown
        /// outcome remains.
        Stopped => "stopped",
    }
);

/// The parts of one enforcement (a suspension, a withdrawal or an
/// application disable): the authorisation at the gate and the proxy, the
/// keys at the signer and the work at the runner. None of it is stored; it
/// is recomputed for each answer.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{Enforcement, EnforcementParts, KeysPart, WorkPart};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let parts = EnforcementParts {
///     authorisation: Enforcement::Enforced,
///     keys: KeysPart::Disabling,
///     work: WorkPart::Stopped,
/// };
/// assert_eq!(
///     serde_json::to_string(&parts)?,
///     r#"{"authorisation":"enforced","keys":"disabling","work":"stopped"}"#,
/// );
/// assert!(!parts.is_complete());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EnforcementParts {
    /// The gate and the proxy: `enforced` once both apply the revision, or
    /// their 310 s fallback has run out.
    pub authorisation: Enforcement,
    /// The signer.
    pub keys: KeysPart,
    /// The runner.
    pub work: WorkPart,
}

impl EnforcementParts {
    /// Returns `true` when every part is done: `enforced`, `disabled`,
    /// `stopped`.
    pub fn is_complete(&self) -> bool {
        self.authorisation == Enforcement::Enforced
            && self.keys == KeysPart::Disabled
            && self.work == WorkPart::Stopped
    }
}

named_enum!(
    /// What a job's last attempt came to: the five results a job reports;
    /// `limits_not_applied` when the runner could not verify the
    /// container's limits and killed it; `limit_above_ceiling` when the
    /// job was never launched because its application's manifest asks for
    /// a limit above a ceiling lowered since the approval; and
    /// `workspace_unavailable` when the job's installation asks for a
    /// workspace and its owner has no assigned slot, or the runner refused
    /// to mount it; and `late` when a calendar job under the `skip` policy
    /// waited more than 300 s for its first lease and was recorded
    /// `skipped` instead of run; and `secret_missing` when a secret the
    /// manifest requires was not set, so the job was failed before it had
    /// a lease or a container.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::JobOutcome;
    ///
    /// assert_eq!(JobOutcome::InsufficientStorage.as_str(), "insufficient_storage");
    /// assert!(!JobOutcome::LimitsNotApplied.is_reportable());
    /// assert!(!JobOutcome::LimitAboveCeiling.is_reportable());
    /// assert_eq!(JobOutcome::WorkspaceUnavailable.as_str(), "workspace_unavailable");
    /// assert!(!JobOutcome::WorkspaceUnavailable.is_reportable());
    /// assert_eq!(JobOutcome::Late.as_str(), "late");
    /// assert!(!JobOutcome::Late.is_reportable());
    /// assert_eq!(JobOutcome::SecretMissing.as_str(), "secret_missing");
    /// assert!(!JobOutcome::SecretMissing.is_reportable());
    /// ```
    JobOutcome {
        /// The job created its result.
        Created => "created",
        /// The period's result already existed and names this installation
        /// and period.
        Existing => "existing",
        /// A resource at the result path does not match.
        Conflict => "conflict",
        /// The pod refused the write with 507.
        InsufficientStorage => "insufficient_storage",
        /// The pod server refused with an empty 403: the grant is missing or
        /// narrower than the manifest.
        NotGranted => "not_granted",
        /// The runner killed the container because its cgroup limits were
        /// missing or different.
        LimitsNotApplied => "limits_not_applied",
        /// The controller failed the job without launching it: its
        /// application's manifest asks for a limit above the node's
        /// current ceiling (the ceiling was lowered after the approval).
        LimitAboveCeiling => "limit_above_ceiling",
        /// The controller failed the job: its installation asks for a
        /// workspace, and the owner has no assigned slot (none, or one
        /// waiting for a wipe or quarantined), or the runner refused to
        /// mount the slot because its marker or filesystem disagreed.
        WorkspaceUnavailable => "workspace_unavailable",
        /// The controller skipped the job: its installation's missed-run
        /// policy is `skip` and no lease was claimed within 300 s of the
        /// scheduled time (Step 4f).
        Late => "late",
        /// The controller failed the job without launching it: the
        /// manifest requires a secret and no value is set for this
        /// installation (Step 4f, slice 2).
        SecretMissing => "secret_missing",
    }
);

impl JobOutcome {
    /// Returns `true` for the outcomes a job may report itself, every one
    /// but `limits_not_applied`, `limit_above_ceiling`,
    /// `workspace_unavailable`, `late` and `secret_missing`, which only
    /// the controller records.
    pub fn is_reportable(self) -> bool {
        !matches!(
            self,
            Self::LimitsNotApplied
                | Self::LimitAboveCeiling
                | Self::WorkspaceUnavailable
                | Self::Late
                | Self::SecretMissing
        )
    }
}

named_enum!(
    /// A workspace slot's state.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::WorkspaceSlotState;
    ///
    /// assert_eq!(WorkspaceSlotState::WipePending.as_str(), "wipe_pending");
    /// ```
    WorkspaceSlotState {
        /// Unassigned and empty.
        Free => "free",
        /// Reserved at consent, before the runner wrote its marker.
        Reserved => "reserved",
        /// Assigned to an owner and generation.
        Assigned => "assigned",
        /// The owner's pod data is purged; the slot waits for a wipe.
        WipePending => "wipe_pending",
        /// A marker or emptiness mismatch; the administrator resolves it.
        Quarantined => "quarantined",
    }
);

/// A member's workspace slot as the administrator sees it: its state and
/// usable size, never its contents. `null` in the member view when no slot
/// names the member.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{WorkspaceSlotState, WorkspaceView};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view = WorkspaceView { slot: "slot-1".to_owned(), state: WorkspaceSlotState::Assigned, usable_bytes: Some(1024) };
/// assert_eq!(serde_json::to_string(&view)?, r#"{"slot":"slot-1","state":"assigned","usable_bytes":1024}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceView {
    /// The slot's name.
    pub slot: String,
    /// The slot's state.
    pub state: WorkspaceSlotState,
    /// The usable size measured when it was first assigned, in bytes.
    pub usable_bytes: Option<u64>,
}

/// A workspace given at consent: the slot and its usable size.
///
/// # Examples
///
/// ```
/// use stratum_node_core::WorkspaceGrant;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let grant = WorkspaceGrant { slot: "slot1".to_owned(), usable_bytes: 1_077_936_128 };
/// assert_eq!(serde_json::to_string(&grant)?, r#"{"slot":"slot1","usable_bytes":1077936128}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WorkspaceGrant {
    /// The slot's name.
    pub slot: String,
    /// The usable size, in bytes.
    pub usable_bytes: u64,
}

/// An installation's jobs counted by state.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{JobCounts, JobState};
///
/// let mut counts = JobCounts::default();
/// counts.add(JobState::Succeeded, 2);
/// counts.add(JobState::Pending, 1);
/// assert_eq!(counts.get(JobState::Succeeded), 2);
/// assert_eq!(counts.total(), 3);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobCounts {
    /// `pending` jobs.
    pub pending: u64,
    /// `running` jobs.
    pub running: u64,
    /// `succeeded` jobs.
    pub succeeded: u64,
    /// `failed` jobs.
    pub failed: u64,
    /// `cancelled` jobs.
    pub cancelled: u64,
    /// `conflict` jobs.
    pub conflict: u64,
    /// `skipped` jobs.
    pub skipped: u64,
}

impl JobCounts {
    fn slot(&mut self, state: JobState) -> &mut u64 {
        match state {
            JobState::Pending => &mut self.pending,
            JobState::Running => &mut self.running,
            JobState::Succeeded => &mut self.succeeded,
            JobState::Failed => &mut self.failed,
            JobState::Cancelled => &mut self.cancelled,
            JobState::Conflict => &mut self.conflict,
            JobState::Skipped => &mut self.skipped,
        }
    }

    /// Adds `count` jobs in `state`, saturating.
    pub fn add(&mut self, state: JobState, count: u64) {
        let slot = self.slot(state);
        *slot = slot.saturating_add(count);
    }

    /// Returns the count of jobs in `state`.
    pub fn get(&self, state: JobState) -> u64 {
        let mut copy = *self;
        *copy.slot(state)
    }

    /// Returns the count of every job, saturating.
    pub fn total(&self) -> u64 {
        JobState::ALL
            .iter()
            .fold(0u64, |sum, state| sum.saturating_add(self.get(*state)))
    }
}

/// The body of `POST /api/v1/applications`: the node it is addressed to
/// and the manifest to approve.
///
/// `node` is part of the signed body, so a request captured on one node
/// is refused (403 `forbidden`) by a node with another identity that has
/// the same administrator. The manifest is carried as JSON and validated
/// by the node with
/// [`ValidManifest::from_value`](crate::ValidManifest::from_value), so a
/// refusal names the member and rule that failed (400 `invalid` with
/// `error.field`).
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ApproveApplicationRequest, DidNostr};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let body = ApproveApplicationRequest {
///     node,
///     operation_id: "app-1".parse()?,
///     manifest: serde_json::json!({"name":"x"}),
///     egress_approval: None,
/// };
/// assert_eq!(
///     serde_json::to_string(&body)?,
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"app-1","manifest":{"name":"x"}}"#,
/// );
/// assert!(serde_json::from_str::<ApproveApplicationRequest>(
///     r#"{"operation_id":"app-1","manifest":{}}"#
/// ).is_err(), "node is required");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveApplicationRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
    /// The manifest, as JSON.
    pub manifest: serde_json::Value,
    /// The egress classes the administrator approves for the application
    /// (Step 4f, slice 3); absent, none. A node older than slice 3 refuses
    /// a body that carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_approval: Option<EgressApproval>,
}

/// The answer to `POST /api/v1/applications`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApproveApplicationResponse {
    /// The new application.
    pub application: ApplicationId,
    /// `approved`.
    pub state: ApplicationState,
    /// The image ID the runner reported present.
    pub image_id: ImageId,
}

/// The body of `POST /api/v1/applications/{id}/withdraw`, `…/approve` and
/// `…/disable`: the node it is addressed to and the operation ID.
///
/// `node` is part of the signed body, so a request captured on one node
/// is refused (403 `forbidden`) by a node with another identity that has
/// the same administrator.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ApplicationActionRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body: ApplicationActionRequest = serde_json::from_str(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"d-1"}"#
/// )?;
/// assert_eq!(body.operation_id.as_str(), "d-1");
/// assert_eq!(body.node.to_hex(), "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798");
/// assert!(serde_json::from_str::<ApplicationActionRequest>(r#"{"operation_id":"d-1"}"#).is_err());
/// assert!(serde_json::from_str::<ApplicationActionRequest>(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"d-1","x":1}"#
/// ).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplicationActionRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
}

/// The answer to an application transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApplicationStateResponse {
    /// The application's state after the transition.
    pub state: ApplicationState,
}

/// One application in `GET /api/v1/applications`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApplicationView {
    /// The application.
    pub application: ApplicationId,
    /// Its state.
    pub state: ApplicationState,
    /// The approved manifest.
    pub manifest: Manifest,
    /// The approved image ID (also in the manifest).
    pub image_id: ImageId,
    /// When it was approved.
    pub approved_at: UnixTime,
    /// How many installations it has, in any state.
    pub installations: u64,
    /// What the administrator has approved for egress; absent when nothing.
    #[serde(default, skip_serializing_if = "EgressApproval::is_off")]
    pub egress_approval: EgressApproval,
}

/// The answer to `GET /api/v1/applications`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ApplicationList {
    /// Every application, newest approval first.
    pub applications: Vec<ApplicationView>,
}

/// One application in the member's catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CatalogueEntry {
    /// The application.
    pub application: ApplicationId,
    /// Its manifest.
    pub manifest: Manifest,
}

/// The answer to `GET /api/v1/catalogue`: the `approved` applications.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Catalogue {
    /// The approved applications.
    pub applications: Vec<CatalogueEntry>,
}

/// The body of `POST /api/v1/installations`.
///
/// `workspace` absent means `none`; the client always writes it, so the
/// signed bytes say which was chosen.
///
/// A calendar schedule (Step 4f) is `schedule`, with `schedule_secs` 0:
/// the two together are refused. `missed` goes with `schedule` only; absent,
/// the node takes `run_latest`, or `skip` where the manifest says so. A
/// request without either serialises exactly as it did before they
/// existed, and a node older than Step 4f refuses a body that carries
/// them.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ApplicationId, CreateInstallationRequest, WorkspaceMode};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let app = ApplicationId::from_bytes([7; 16]);
/// let body: CreateInstallationRequest = serde_json::from_str(&format!(
///     r#"{{"operation_id":"i-1","application":"{app}","schedule_secs":3600}}"#
/// ))?;
/// assert_eq!(body.workspace, WorkspaceMode::None);
/// assert!(serde_json::to_string(&body)?.ends_with(r#""schedule_secs":3600,"workspace":"none"}"#));
///
/// let calendar: CreateInstallationRequest = serde_json::from_str(&format!(
///     r#"{{"operation_id":"i-2","application":"{app}","schedule_secs":0,"workspace":"none","schedule":{{"cron":"30 6 * * *","tz":"UTC"}},"missed":"skip"}}"#
/// ))?;
/// assert_eq!(calendar.schedule.map(|s| s.to_string()).as_deref(), Some("30 6 * * *"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateInstallationRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// The application to install.
    pub application: ApplicationId,
    /// 0 (manual only) or 300 to 604 800.
    pub schedule_secs: u64,
    /// The workspace asked for; no more than the manifest allows.
    #[serde(default)]
    pub workspace: WorkspaceMode,
    /// A calendar schedule; `schedule_secs` must then be 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<CalendarSchedule>,
    /// What becomes of missed occurrences; only with `schedule`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<MissedPolicy>,
}

/// The answer to `POST /api/v1/installations`.
///
/// `workspace_min_usable_bytes` is present only when the request asked for
/// a workspace: the node's `limits.workspace_bytes_per_tenant`, the least
/// usable size a slot given at consent will have. The exact size is in the
/// consent's answer. An answer without the member reads as `None`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::CreateInstallationResponse;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let text = format!(
///     r#"{{"installation":"{}","app_did":"did:nostr:{}","grant":{{"turtle":"","sha256":"{}","containers":[]}},"state":"pending_consent","workspace_min_usable_bytes":10737418240}}"#,
///     "01".repeat(16),
///     "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
///     "00".repeat(32),
/// );
/// let answer: CreateInstallationResponse = serde_json::from_str(&text)?;
/// assert_eq!(answer.workspace_min_usable_bytes, Some(10_737_418_240));
/// // Without a workspace the member is absent, not `null`.
/// let plain = CreateInstallationResponse { workspace_min_usable_bytes: None, ..answer };
/// assert!(!serde_json::to_string(&plain)?.contains("workspace_min_usable_bytes"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CreateInstallationResponse {
    /// The new installation.
    pub installation: InstallationId,
    /// The installation's application key, as `did:nostr:` text.
    pub app_did: DidNostr,
    /// The offered grant: combined Turtle and hash, and each container's.
    pub grant: OfferedGrant,
    /// `pending_consent`.
    pub state: InstallationState,
    /// The least usable size, in bytes, of the workspace slot a consent
    /// will give; absent when the request asked for no workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_min_usable_bytes: Option<u64>,
    /// The egress the application would have, when it is not empty: the
    /// destinations, the secret names and the node's hash of them. The
    /// client recomputes the hash and consents to its own (Step 4f,
    /// slice 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<OfferedEgress>,
}

/// The body of `POST /api/v1/installations/{id}/consent`.
///
/// `read_back` must be `true`: the client states that it read every
/// container's ACL back and found the offered authorisation.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ConsentRequest, Sha256Digest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body = ConsentRequest { operation_id: "c-1".parse()?, grant_sha256: Sha256Digest::of(b"t"), read_back: true, egress_terms_sha256: None };
/// let text = serde_json::to_string(&body)?;
/// assert!(text.starts_with(r#"{"operation_id":"c-1","grant_sha256":""#));
/// assert!(text.ends_with(r#","read_back":true}"#));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// The offered grant's combined hash.
    pub grant_sha256: Sha256Digest,
    /// Always `true`.
    pub read_back: bool,
    /// The hash of the egress terms the client computed from what it
    /// showed the member. Required when the installation's egress is not
    /// empty, and refused with 409 `terms_changed` when it differs from the
    /// node's own computation at that moment. Only the hash travels: what
    /// is enforced is what the node computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_terms_sha256: Option<Sha256Digest>,
}

/// The answer to `POST /api/v1/installations/{id}/consent`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ConsentResponse, InstallationState};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let answer: ConsentResponse = serde_json::from_str(
///     r#"{"state":"active","workspace":{"slot":"slot1","usable_bytes":1077936128}}"#,
/// )?;
/// assert_eq!(answer.state, InstallationState::Active);
/// assert_eq!(answer.workspace.map(|w| w.slot).as_deref(), Some("slot1"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConsentResponse {
    /// `active`.
    pub state: InstallationState,
    /// The slot and its usable size once assigned; `null` when the
    /// installation asked for no workspace, or when no slot could be
    /// prepared (see `GET /api/v1/members/{pk}`): the node then assigns one
    /// when a slot is free.
    pub workspace: Option<WorkspaceGrant>,
}

/// The body of `POST /api/v1/installations/{id}/run`.
///
/// `period` is required for a manual or interval installation. For a
/// calendar installation it may be absent, and the node then takes the
/// current minute (Step 4f); a node older than Step 4f refuses a body
/// without it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::RunRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body = RunRequest { operation_id: "r-1".parse()?, period: Some(12) };
/// assert_eq!(serde_json::to_string(&body)?, r#"{"operation_id":"r-1","period":12}"#);
/// let now = RunRequest { operation_id: "r-2".parse()?, period: None };
/// assert_eq!(serde_json::to_string(&now)?, r#"{"operation_id":"r-2"}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// The period to run; absent, the current minute of a calendar
    /// installation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u64>,
}

/// The answer to `POST /api/v1/installations/{id}/run`: the period's job,
/// new or existing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RunResponse {
    /// The job.
    pub job: JobId,
    /// Its state.
    pub state: JobState,
}

/// The body of `POST /api/v1/installations/{id}/withdraw` and `…/resume`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::InstallationActionRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body = InstallationActionRequest { operation_id: "w-1".parse()? };
/// assert_eq!(serde_json::to_string(&body)?, r#"{"operation_id":"w-1"}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallationActionRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
}

/// The answer to `POST /api/v1/installations/{id}/withdraw`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WithdrawResponse {
    /// `withdrawn`.
    pub state: InstallationState,
    /// `enforcing` when the answer is built.
    pub authorisation: Enforcement,
    /// The containers whose grant cleanup the client must still report.
    pub cleanup_pending: Vec<ContainerPath>,
}

/// The body of `POST /api/v1/installations/{id}/cleanup`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::CleanupRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body = CleanupRequest { operation_id: "x-1".parse()?, containers: vec!["reports/".parse()?], read_back: true };
/// assert_eq!(
///     serde_json::to_string(&body)?,
///     r#"{"operation_id":"x-1","containers":["reports/"],"read_back":true}"#,
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupRequest {
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// The containers now cleaned.
    pub containers: Vec<ContainerPath>,
    /// Always `true`: each ACL was read back without the authorisation.
    pub read_back: bool,
}

/// The answer to `POST /api/v1/installations/{id}/cleanup`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CleanupResponse {
    /// `cleanup_reported` when no container is pending, else `withdrawn`.
    pub grant: GrantState,
    /// The containers still pending.
    pub cleanup_pending: Vec<ContainerPath>,
}

/// The answer to `POST /api/v1/installations/{id}/resume`: the key's
/// state after the `restore` reason is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResumeInstallationResponse {
    /// `enabled` when no other reason remains.
    pub keys: KeyStatus,
}

/// A calendar installation's schedule as its views show it.
///
/// `cron` and `tz` are text, not a [`CalendarSchedule`], so that a client
/// can still show a schedule written by a newer node in a form it cannot
/// evaluate; [`calendar`](Self::calendar) parses them.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{CalendarSchedule, MissedPolicy, ScheduleView};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let calendar: CalendarSchedule = "30 6 * * *".parse()?;
/// let view = ScheduleView::new(&calendar, MissedPolicy::RunLatest);
/// assert_eq!(
///     serde_json::to_string(&view)?,
///     r#"{"cron":"30 6 * * *","tz":"UTC","missed":"run_latest","paused":false,"rev":1}"#,
/// );
/// assert_eq!(view.calendar()?, calendar);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScheduleView {
    /// The five fields.
    pub cron: String,
    /// The time zone they are read in.
    pub tz: String,
    /// What becomes of missed occurrences.
    pub missed: MissedPolicy,
    /// `true` while the member has paused it; manual runs still work.
    pub paused: bool,
    /// How many times it has been set, paused or resumed, from 1.
    pub rev: u64,
    /// Present only while the schedule is held (issue #46): its durable
    /// floor lies ahead of the node's clock, and no occurrence before this
    /// time runs, so a next-run time shown to a person starts here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<UnixTime>,
}

impl ScheduleView {
    /// The view of a schedule just made: not paused, at revision 1.
    pub fn new(calendar: &CalendarSchedule, missed: MissedPolicy) -> Self {
        Self {
            cron: calendar.as_str().to_owned(),
            tz: calendar.tz().to_owned(),
            missed,
            paused: false,
            rev: 1,
            not_before: None,
        }
    }

    /// Parses `cron` and `tz`.
    ///
    /// # Errors
    ///
    /// A [`CalendarError`] when this crate cannot evaluate the schedule,
    /// such as a time zone a newer node accepts.
    pub fn calendar(&self) -> Result<CalendarSchedule, CalendarError> {
        CalendarSchedule::parse(&self.cron, &self.tz)
    }
}

/// What `POST /api/v1/installations/{id}/schedule` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ScheduleAction {
    /// Replace the schedule, and the policy when one is given.
    Set,
    /// Stop making jobs until resumed.
    Pause,
    /// Make jobs again, from now.
    Resume,
}

impl ScheduleAction {
    /// Returns the wire name: `set`, `pause` or `resume`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }
}

/// The body of `POST /api/v1/installations/{id}/schedule` (Step 4f): the
/// owner sets, pauses or resumes a calendar schedule.
///
/// `schedule` is required for `set` and refused otherwise; `missed` is
/// accepted with `set` only, and absent it leaves the policy as it is.
/// Every action sets the schedule's cursor to the node's time, so nothing
/// that fell earlier runs.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, ScheduleAction, ScheduleRequest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let pause = ScheduleRequest {
///     node,
///     operation_id: "s-1".parse()?,
///     action: ScheduleAction::Pause,
///     schedule: None,
///     missed: None,
/// };
/// assert!(serde_json::to_string(&pause)?.ends_with(r#""operation_id":"s-1","action":"pause"}"#));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRequest {
    /// The node the request is for.
    pub node: DidNostr,
    /// The member's operation ID.
    pub operation_id: OperationId,
    /// What to do.
    pub action: ScheduleAction,
    /// The new schedule, with `set`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<CalendarSchedule>,
    /// The new policy, with `set`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<MissedPolicy>,
}

/// The answer to `POST /api/v1/installations/{id}/schedule`: the schedule
/// after the change.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScheduleResponse {
    /// The schedule as it now stands.
    pub schedule: ScheduleView,
}

/// One installation as the member (`GET /api/v1/installations`,
/// `…/{id}`) and the administrator (`GET /api/v1/installations`) see it.
/// It never carries a result body.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstallationView {
    /// The installation.
    pub installation: InstallationId,
    /// Its application.
    pub application: ApplicationId,
    /// The member who owns it.
    pub owner: DidNostr,
    /// Its state.
    pub state: InstallationState,
    /// The owner's generation it was made in.
    pub generation: u64,
    /// Its interval schedule: 0, or 300 to 604 800. Always 0 for a
    /// calendar installation.
    pub schedule_secs: u64,
    /// Its calendar schedule (Step 4f); absent for a manual or interval
    /// installation, and in the answer of an older node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleView>,
    /// The workspace it asked for.
    pub workspace: WorkspaceMode,
    /// Its application key, once the signer returned it.
    pub app_did: Option<DidNostr>,
    /// When it was made.
    pub created_at: UnixTime,
    /// When consent made it `active`.
    pub activated_at: Option<UnixTime>,
    /// When it was withdrawn.
    pub withdrawn_at: Option<UnixTime>,
    /// Its key's disable reasons.
    pub key_reasons: Vec<KeyReason>,
    /// The grant's state: `withdrawn` while any container's cleanup is
    /// pending.
    pub grant: GrantState,
    /// The containers whose cleanup is pending.
    pub cleanup_pending: Vec<ContainerPath>,
    /// The enforcement of its withdrawal, or of the application's disable;
    /// `null` when neither applies.
    pub enforcement: Option<EnforcementParts>,
    /// Its jobs counted by state.
    pub jobs: JobCounts,
}

/// The answer to `GET /api/v1/installations`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstallationList {
    /// The installations: the member's own, or every one for the
    /// administrator.
    pub installations: Vec<InstallationView>,
}

/// One job in `GET /api/v1/installations/{id}/jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobView {
    /// The job.
    pub job: JobId,
    /// Its period.
    pub period: u64,
    /// Its state.
    pub state: JobState,
    /// Attempts counted against the limit of three.
    pub attempts: u32,
    /// When it was made.
    pub created_at: UnixTime,
    /// When its next attempt may start, if it waits.
    pub next_eligible_at: Option<UnixTime>,
    /// What its last attempt came to.
    pub outcome: Option<JobOutcome>,
    /// The result resource's pod path.
    pub resource: Option<String>,
    /// The result resource's SHA-256.
    pub sha256: Option<Sha256Digest>,
    /// The result resource's length, in bytes.
    pub length: Option<u64>,
    /// The last attempt's exit code, when it exited without a result.
    pub exit_code: Option<i64>,
    /// The occurrence the scheduler made the job for (Step 4f); absent for
    /// an interval period and for a manual run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<UnixTime>,
}

/// The answer to `GET /api/v1/installations/{id}/jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobList {
    /// The installation.
    pub installation: InstallationId,
    /// Its jobs, latest period first.
    pub jobs: Vec<JobView>,
}
