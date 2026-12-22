//! One error type per operation family. Each wraps [`DatabaseError`] for
//! storage failures and adds the domain refusals the caller can act on.

use stratum_node_core::{MemberState, Revision, UnixTime};

use crate::application::ApplicationState;
use crate::audit::{AuditError, InvalidActionError};
use crate::db::DatabaseError;
use crate::installation::InstallationState;
use crate::job::JobState;
use crate::lease::LeaseState;
use crate::membership::InvitationState;
use crate::mutation::{OperationConflictError, ReplayCheckError};
use crate::slot::SlotState;

/// Implements `From<rusqlite::Error>` through [`DatabaseError`], so no
/// SQLite message reaches a `Display` implementation.
macro_rules! database_from {
    ($($error:ty),* $(,)?) => {
        $(
            impl From<rusqlite::Error> for $error {
                fn from(error: rusqlite::Error) -> Self {
                    Self::Database(DatabaseError::from(error))
                }
            }
        )*
    };
}

/// Implements `From<ReplayCheckError>` for operation errors that carry an
/// `OperationConflict` variant.
macro_rules! replay_from {
    ($($error:ty),* $(,)?) => {
        $(
            impl From<ReplayCheckError> for $error {
                fn from(error: ReplayCheckError) -> Self {
                    match error {
                        ReplayCheckError::Conflict => Self::OperationConflict(OperationConflictError),
                        ReplayCheckError::Database(error) => Self::Database(error),
                    }
                }
            }
        )*
    };
}

/// The reasons [`Store::open`](crate::Store::open) and
/// [`Store::open_read_only`](crate::Store::open_read_only) can fail.
///
/// On [`UnsupportedSchema`](Self::UnsupportedSchema) and
/// [`NotStratumDatabase`](Self::NotStratumDatabase) the file is left exactly
/// as it was.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError {
    /// The file records a schema version this binary does not support,
    /// usually because a newer binary wrote it.
    #[error("database schema version {found} is not supported (this binary supports {supported})")]
    UnsupportedSchema {
        /// The version recorded in the file.
        found: i64,
        /// [`DB_SCHEMA_VERSION`](crate::DB_SCHEMA_VERSION).
        supported: u32,
    },
    /// The file is an SQLite database but not a Stratum store, or is empty
    /// and was opened read-only.
    #[error("file is not a stratum store")]
    NotStratumDatabase,
    /// The file records an audit encoding version this binary does not
    /// write, or none at all, usually because a newer binary wrote it.
    #[error(
        "audit encoding version {found:?} is not supported (this binary supports {supported})"
    )]
    UnsupportedAuditEncoding {
        /// The version recorded in the file, or `None` when it is missing.
        found: Option<i64>,
        /// [`AUDIT_ENCODING_VERSION`](crate::AUDIT_ENCODING_VERSION).
        supported: u32,
    },
    /// The database file, or one of its `-wal` or `-shm` sidecars, grants
    /// group or other users some access. The store holds the exact
    /// configuration and stored responses, so it must be owner-only
    /// (`0600`); fix the mode rather than relax the check.
    #[error("database file mode {mode:o} grants group or other access")]
    InsecurePermissions {
        /// The permission bits found (`st_mode & 0o7777`).
        mode: u32,
    },
    /// The path, or one of its sidecars, is a symbolic link or not a
    /// regular file.
    #[error("database path is not a regular file")]
    NotRegularFile,
    /// Creating or inspecting the database file failed before SQLite
    /// opened it.
    #[error("database file could not be created or inspected ({0:?})")]
    Io(std::io::ErrorKind),
    /// SQLite refused to switch the database to write-ahead logging, for
    /// example on a filesystem without shared-memory support.
    #[error("database cannot use write-ahead logging")]
    WalUnavailable,
    /// The database could not be opened or read.
    #[error("database error")]
    Database(#[source] DatabaseError),
}

impl From<DatabaseError> for OpenError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

/// The reasons
/// [`Store::install_bootstrap_token`](crate::Store::install_bootstrap_token)
/// can fail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TokenError {
    /// An administrator is bound; bootstrap is closed for good.
    #[error("an administrator is already bound")]
    AlreadyBound,
    /// The token is shorter than
    /// [`MIN_BOOTSTRAP_TOKEN_LEN`](crate::MIN_BOOTSTRAP_TOKEN_LEN) bytes.
    #[error("bootstrap token is too short")]
    TooShort,
    /// The database rejected the operation.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::create_challenge`](crate::Store::create_challenge)
/// can fail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ChallengeError {
    /// An administrator is bound; bootstrap is closed for good.
    #[error("an administrator is already bound")]
    AlreadyBound,
    /// No node DID has been recorded yet, so no claim can name this node.
    #[error("node identity is not recorded")]
    NodeDidUnset,
    /// The claim body names a different node from the recorded node DID.
    #[error("claim body names a different node")]
    NodeMismatch,
    /// The claim body's `config_sha256` is not the SHA-256 of the config text.
    #[error("claim body does not commit to the given config text")]
    ConfigDigestMismatch,
    /// The claim body's expiry is not after the current time.
    #[error("challenge expiry is not in the future")]
    AlreadyExpired,
    /// The claim body's base revision is not the head revision.
    #[error("base revision {base} is not the head revision {head}")]
    StaleBase {
        /// The base revision in the claim body.
        base: Revision,
        /// The current head revision.
        head: Revision,
    },
    /// The maximum number of outstanding, unexpired challenges is reached.
    #[error("too many outstanding challenges (maximum {max})")]
    TooManyOutstanding {
        /// The maximum the caller supplied.
        max: usize,
    },
    /// A challenge with this identifier already exists.
    #[error("challenge id already exists")]
    DuplicateChallenge,
    /// The database rejected the operation.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::claim`](crate::Store::claim) can refuse a claim.
/// Every refusal rolls back: nothing is bound, consumed or recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ClaimError {
    /// An administrator is already bound.
    #[error("an administrator is already bound")]
    AlreadyBound,
    /// No bootstrap token was presented.
    #[error("bootstrap token is missing")]
    TokenMissing,
    /// The presented token does not match, or no unconsumed token exists.
    #[error("bootstrap token is not valid")]
    TokenRejected,
    /// No challenge with the claim body's nonce exists (never issued,
    /// already used, or purged).
    #[error("challenge is unknown")]
    UnknownChallenge,
    /// The challenge's expiry is at or before the current time.
    #[error("challenge has expired")]
    ChallengeExpired,
    /// The presented claim body is not byte-identical to the issued one.
    #[error("claim body differs from the issued challenge")]
    BodyMismatch,
    /// The request signer is not the claimant the body names.
    #[error("request signer is not the claimant")]
    ClaimantMismatch,
    /// The claim body names a node other than the recorded node DID, or no
    /// node DID is recorded.
    #[error("claim body names a different node")]
    NodeMismatch,
    /// The claim body's base revision is no longer the head revision.
    #[error("base revision {base} is not the head revision {head}")]
    StaleBase {
        /// The base revision in the claim body.
        base: Revision,
        /// The current head revision.
        head: Revision,
    },
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::apply_config`](crate::Store::apply_config) can
/// refuse an apply. Every refusal leaves the head revision unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ApplyError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// `base_revision` is not the head revision.
    #[error("base revision {base} is not the head revision {head}")]
    Stale {
        /// The base revision presented.
        base: Revision,
        /// The current head revision.
        head: Revision,
    },
    /// The revision counter cannot advance.
    #[error("revision counter is exhausted")]
    RevisionOverflow,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons
/// [`Store::set_active_revision`](crate::Store::set_active_revision) can
/// fail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ActivateError {
    /// No revision with this number exists.
    #[error("revision {0} does not exist")]
    UnknownRevision(Revision),
    /// The database rejected the operation.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons
/// [`Store::record_operation`](crate::Store::record_operation) can refuse
/// an operation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OperationError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// The action name is not acceptable.
    #[error(transparent)]
    InvalidAction(#[from] InvalidActionError),
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::record_backup_deleted`](crate::Store::record_backup_deleted)
/// can fail. `E` is the error of the filesystem step the caller supplies.
#[derive(Debug)]
#[non_exhaustive]
pub enum BackupDeleteError<E> {
    /// No administrator is bound yet.
    NotBound,
    /// The request signer is not the bound administrator.
    NotAdministrator,
    /// The operation ID was already used by a different request.
    OperationConflict(OperationConflictError),
    /// The filesystem step failed; nothing was recorded.
    Effect(E),
    /// The database rejected the operation.
    Database(DatabaseError),
}

impl<E> From<DatabaseError> for BackupDeleteError<E> {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl<E> std::fmt::Display for BackupDeleteError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotBound => "no administrator is bound",
            Self::NotAdministrator => "request signer is not the administrator",
            Self::OperationConflict(_) => "operation id was used for a different request",
            Self::Effect(_) => "the backup could not be taken out of service",
            Self::Database(_) => "database error",
        })
    }
}

impl<E: std::fmt::Debug> std::error::Error for BackupDeleteError<E> {}

/// The reasons [`Store::snapshot_into`](crate::Store::snapshot_into) can
/// fail. On failure nothing is left at the destination, and the only files
/// removed are the private staging files this call created.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SnapshotError {
    /// Something already exists at the destination path.
    #[error("snapshot destination already exists")]
    DestinationExists,
    /// The destination path is not valid UTF-8, which SQLite requires.
    #[error("snapshot destination path is not valid utf-8")]
    NonUtf8Path,
    /// The destination is not a plain file path: it is empty, has no file
    /// name, contains a NUL byte, or is a form SQLite would reinterpret
    /// (a `file:` URI or `:memory:`).
    #[error("snapshot destination is not a plain file path")]
    InvalidDestination,
    /// The destination directory is not a directory, grants group or other
    /// users any access (mode `& 0o077` non-zero; sticky or not), or is
    /// owned by a user other than this process's user or root. Another user
    /// able to write there could swap the staging file, and one able to read
    /// or search it could watch snapshot activity, so the snapshot is
    /// refused.
    #[error("snapshot destination directory is not private")]
    InsecureDirectory,
    /// A SQLite sidecar of the destination name (`-wal`, `-shm` or
    /// `-journal`) already exists. A snapshot published beside it would be
    /// refused by [`Store::open_read_only`](crate::Store::open_read_only) or
    /// read with a stale journal, so nothing is published; the sidecar is
    /// left untouched for the owner to inspect and remove.
    #[error("a sidecar file of the snapshot destination already exists")]
    SidecarExists,
    /// The store was opened with
    /// [`Store::open_read_only`](crate::Store::open_read_only); SQLite
    /// cannot write `VACUUM INTO` from a query-only connection. Nothing was
    /// created.
    #[error("cannot snapshot from a read-only store handle")]
    ReadOnlyStore,
    /// SQLite did not switch the copy to a rollback journal, so it would not
    /// be one self-contained file. Nothing was published.
    #[error("snapshot copy did not switch to a rollback journal")]
    JournalMode,
    /// Creating or syncing the destination file failed.
    #[error("snapshot file could not be written")]
    Io(#[source] std::io::Error),
    /// SQLite failed to write the snapshot.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons
/// [`Store::issue_invitation`](crate::Store::issue_invitation),
/// [`Store::issue_steward_invitation`](crate::Store::issue_steward_invitation)
/// and [`Store::revoke_invitation`](crate::Store::revoke_invitation) can
/// refuse. Every refusal leaves the store unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvitationError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// The requested expiry is not after the request time.
    #[error("invitation expiry is not in the future")]
    AlreadyExpired,
    /// An invitation with this identifier already exists.
    #[error("invitation id already exists")]
    DuplicateInvitation,
    /// No invitation with this identifier exists.
    #[error("invitation is unknown")]
    UnknownInvitation,
    /// The subject is a `removed` or `cancelled` key whose old pod data is
    /// still on disk (`pod_data_present`, 409). Purge it first.
    #[error("the subject's earlier pod data has not been purged")]
    PodDataPresent,
    /// The invitation would admit a new generation of a key whose earlier
    /// workspace has not been wiped (`workspace_present`, 409): a slot row
    /// or a marker still names the key. Wipe the slot first.
    #[error("the subject's earlier workspace has not been wiped")]
    WorkspacePresent,
    /// The invitation is not in the `issued` state.
    #[error("invitation is {state}, not issued")]
    NotIssued {
        /// The state it is in.
        state: InvitationState,
    },
    /// A steward's invitation would leave no free capacity: the members
    /// holding a slot plus the issued, unexpired invitations already number
    /// `max` (`no_capacity`, 409). Never returned to the administrator.
    #[error("no free capacity: {max} slots are held or promised")]
    NoCapacity {
        /// `membership.max_tenants`.
        max: u32,
    },
    /// A steward asked for an invitation for its own key
    /// (`self_invitation`, 403). Never returned to the administrator.
    #[error("a steward cannot invite its own key")]
    SelfInvitation,
    /// A steward asked for an invitation for a key whose membership the
    /// administrator ended: the key is `removed` or `cancelled`
    /// (`subject_removed`, 409). Only the administrator admits such a key
    /// again. Never returned to the administrator.
    #[error("the administrator ended this key's membership")]
    SubjectRemoved,
    /// A steward asked for an invitation for a key that is a member already,
    /// `reserved`, `provisioned`, `active` or `suspended`
    /// (`subject_is_member`, 409): one refusal for every such state. Never
    /// returned to the administrator.
    #[error("the key is a member already")]
    SubjectIsMember,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::redeem`](crate::Store::redeem) can refuse a
/// redemption. Every refusal rolls back: the invitation, the members and the
/// replay table are unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RedeemError {
    /// `membership.invitations_enabled` is false.
    #[error("invitations are disabled")]
    InvitationsDisabled,
    /// No invitation with this identifier exists.
    #[error("invitation is unknown")]
    UnknownInvitation,
    /// The invitation is bound to another identity.
    #[error("invitation is not for this identity")]
    NotInvited,
    /// The invitation's expiry has passed.
    #[error("invitation has expired")]
    Expired,
    /// The administrator revoked the invitation.
    #[error("invitation was revoked")]
    Revoked,
    /// The invitation was already redeemed.
    #[error("invitation was already used")]
    AlreadyRedeemed,
    /// Every slot is held.
    #[error("no tenant slot is free (maximum {max})")]
    CapacityExhausted {
        /// `membership.max_tenants` as given.
        max: u32,
    },
    /// The signer is a suspended member (`suspended`, 403). Decided before
    /// any stored response is looked up.
    #[error("the signer is suspended")]
    Suspended,
    /// The signer is a `removed` or `cancelled` key whose old pod data is
    /// still on disk (`pod_data_present`, 409).
    #[error("the signer's earlier pod data has not been purged")]
    PodDataPresent,
    /// A slot row or a marker still names the signer's key
    /// (`workspace_present`, 409): the earlier workspace has not been
    /// wiped.
    #[error("the signer's earlier workspace has not been wiped")]
    WorkspacePresent,
    /// The invitation was issued for another generation of the signer's
    /// membership: an invitation admits only the generation it records.
    #[error("invitation was issued for generation {invited}, not {expected}")]
    WrongGeneration {
        /// The generation the invitation records.
        invited: u64,
        /// The generation a redemption would create now.
        expected: u64,
    },
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons a member transition can be refused. Every refusal leaves the
/// store unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MemberError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// No membership exists for this identity.
    #[error("member is unknown")]
    UnknownMember,
    /// The operation ID is not the membership's provisioning operation.
    #[error("operation id is not this membership's provisioning operation")]
    WrongOperation,
    /// The contract allows no such transition from the member's state.
    #[error("member is {from}; the transition is not allowed")]
    InvalidTransition {
        /// The state the member is in.
        from: MemberState,
    },
    /// The signer is a suspended member (`suspended`, 403). For
    /// [`Store::confirm_member`](crate::Store::confirm_member) this is
    /// decided before any stored response is looked up.
    #[error("member is suspended")]
    Suspended,
    /// `remove` requires an archive, and none was recorded for the
    /// member's current generation and suspension number
    /// (`archive_required`, 409).
    #[error("no archive was taken in the member's current suspension")]
    ArchiveRequired,
    /// The archive being recorded was taken for another generation or
    /// suspension number than the member's current ones.
    #[error("archive was taken for generation {generation}, suspension {suspension}")]
    ArchiveMismatch {
        /// The generation the archive names.
        generation: u64,
        /// The suspension number the archive names.
        suspension: u64,
    },
    /// The earliest purge time, now plus the grace, cannot be represented.
    #[error("removal grace is out of range")]
    GraceOutOfRange,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons [`Store::begin_purge`](crate::Store::begin_purge) and
/// [`Store::finish_purge`](crate::Store::finish_purge) can refuse. Every
/// refusal leaves the store unchanged, and the caller must delete nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PurgeError {
    /// No membership exists for this identity.
    #[error("member is unknown")]
    UnknownMember,
    /// Only a `removed` or `cancelled` key's pod data may be purged.
    #[error("member is {state}; only a removed or cancelled member can be purged")]
    NotPurgeable {
        /// The state the member is in.
        state: MemberState,
    },
    /// The grace fixed at removal or cancellation has not passed.
    #[error("purge is not allowed before {not_before}")]
    GraceNotElapsed {
        /// The earliest time purge is allowed.
        not_before: UnixTime,
    },
    /// The clock is earlier than the last audit record, so it cannot be
    /// trusted to measure the grace.
    #[error("the clock is behind the last audit record ({latest})")]
    ClockBehindAudit {
        /// The time of the last audit record.
        latest: UnixTime,
    },
    /// [`finish_purge`](crate::Store::finish_purge) was called with no
    /// purge begun.
    #[error("no purge has begun for this member")]
    NotBegun,
    /// The purge was begun for another generation of the membership.
    #[error("purge was begun for another generation")]
    GenerationMismatch,
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons an application transition can be refused. Every refusal
/// leaves the store unchanged and writes no audit record.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ApplicationError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// An identifier is not 32 lower-case hexadecimal characters.
    #[error("identifier is not 32 lower-case hexadecimal characters")]
    InvalidId,
    /// An application with this identifier already exists.
    #[error("application already exists")]
    AlreadyExists,
    /// No application has this identifier.
    #[error("application is unknown")]
    UnknownApplication,
    /// The contract allows no such transition from the application's state.
    #[error("application is {from}; the transition is not allowed")]
    InvalidTransition {
        /// The state the application is in.
        from: ApplicationState,
    },
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons an installation or grant transition can be refused. Every
/// refusal leaves the store unchanged and writes no audit record.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InstallationError {
    /// An identifier is not 32 lower-case hexadecimal characters.
    #[error("identifier is not 32 lower-case hexadecimal characters")]
    InvalidId,
    /// An installation with this identifier already exists.
    #[error("installation already exists")]
    AlreadyExists,
    /// No installation has this identifier.
    #[error("installation is unknown")]
    UnknownInstallation,
    /// No application has the identifier the request names.
    #[error("application is unknown")]
    UnknownApplication,
    /// The application is not `approved` (`application_unavailable`, 409).
    #[error("application is {state}, not approved")]
    ApplicationUnavailable {
        /// The state the application is in.
        state: ApplicationState,
    },
    /// The signer is not an `active` member, or not in the installation's
    /// generation.
    #[error("signer is not an active member in the installation's generation")]
    MemberNotActive,
    /// The signer is not the installation's owner (the administrator
    /// included).
    #[error("signer is not the installation's owner")]
    NotOwner,
    /// `schedule_secs` is neither 0 nor between 300 and 604800, or it is
    /// above 0 beside a calendar schedule, or a one-off time has passed.
    #[error("schedule is neither 0 nor between 300 and 604800 seconds, names an interval beside a calendar, or specifies a one-off time that has passed")]
    InvalidSchedule,
    /// The member already holds `limits.installations_per_tenant`
    /// installations that are `pending_consent` or `active`
    /// (`member_limit`, 409).
    #[error("member holds {held} installations; the limit is {limit}")]
    MemberLimit {
        /// The live installations the member holds.
        held: u64,
        /// The limit in force.
        limit: u64,
    },
    /// The schedule's smallest gap between two runs is below the floor
    /// (`schedule_too_frequent`, 409).
    #[error("schedule runs every {gap_secs} s at its closest; the floor is {floor_secs} s")]
    ScheduleTooFrequent {
        /// The schedule's smallest gap, in seconds.
        gap_secs: u64,
        /// The floor in force, in seconds.
        floor_secs: u64,
        /// The schedule's time zone.
        zone: String,
        /// The clock change that brings two runs this close, when the fields
        /// alone would have passed: the schedule is too frequent only on
        /// the night the clocks change. `None` when the fields set the gap.
        clock_change: Option<UnixTime>,
    },
    /// The schedule cannot be what was asked (`schedule_fixed`, 409): the
    /// installation has no calendar schedule to change, or the
    /// application's manifest forbids late runs and the request asked for
    /// a policy or an interval that runs late.
    #[error("the schedule cannot be changed to what was asked")]
    ScheduleFixed,
    /// The installation's schedule has been changed
    /// [`SCHEDULE_CHANGES_PER_HOUR`](crate::SCHEDULE_CHANGES_PER_HOUR)
    /// times in the hour that began with the first of them
    /// (`rate_limited`, 429).
    #[error("the schedule was changed too often; the next change is accepted at {retry_at}")]
    ScheduleChangedTooOften {
        /// When a change is accepted again.
        retry_at: UnixTime,
    },
    /// The offered grant has no container, more than eight, or one path
    /// twice.
    #[error("offered grant must name one to eight distinct containers")]
    InvalidGrant,
    /// The contract allows no such transition from the installation's
    /// state.
    #[error("installation is {from}; the transition is not allowed")]
    InvalidTransition {
        /// The state the installation is in.
        from: InstallationState,
    },
    /// The installation has no application key yet.
    #[error("installation has no application key yet")]
    KeyMissing,
    /// The installation already has an application key.
    #[error("installation already has an application key")]
    KeyAlreadyAttached,
    /// An application key with this public key already exists.
    #[error("application key already exists")]
    KeyExists,
    /// The consent names another grant than the one the node offered.
    #[error("consent does not name the offered grant")]
    GrantMismatch,
    /// The egress terms the member presented are missing or are not the
    /// ones the node computes now (`terms_changed`, 409). Nothing was
    /// committed.
    #[error("the egress terms are not the ones the node computes")]
    TermsChanged,
    /// A cleanup report names a container the installation does not grant.
    #[error("installation grants no container {path}")]
    UnknownContainer {
        /// The path the report named.
        path: String,
    },
    /// A cleanup report names no container whose cleanup is pending.
    #[error("no named container has a pending cleanup")]
    NothingToReport,
    /// A resume after restore was asked for a key without the `restore`
    /// reason.
    #[error("installation's key carries no restore reason")]
    NotRestored,
    /// The installation asks for a workspace and none can be reserved
    /// (`workspace_unavailable`, 409): no candidate slot is `free`, or the
    /// owner's slot in this generation is `wipe_pending` or `quarantined`.
    #[error("no workspace slot can be reserved for the installation")]
    WorkspaceUnavailable,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons a job or lease transition can be refused. Every refusal
/// leaves the store unchanged and writes no audit record, so a late start
/// acknowledgement, exit or deadline for a lease that is not current
/// changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum JobError {
    /// An identifier is not 32 lower-case hexadecimal characters.
    #[error("identifier is not 32 lower-case hexadecimal characters")]
    InvalidId,
    /// No installation has this identifier.
    #[error("installation is unknown")]
    UnknownInstallation,
    /// No job has this identifier.
    #[error("job is unknown")]
    UnknownJob,
    /// No lease has this identifier.
    #[error("lease is unknown")]
    UnknownLease,
    /// The signer is not the installation's owner.
    #[error("signer is not the installation's owner")]
    NotOwner,
    /// The installation's owner is not `active` in its generation.
    #[error("owner is not an active member in the installation's generation")]
    MemberNotActive,
    /// The installation is not `active`.
    #[error("installation is {state}, not active")]
    InstallationNotActive {
        /// The state the installation is in.
        state: InstallationState,
    },
    /// The generation given is not the installation's, or the lease's
    /// generation is not its owner's current one.
    #[error("generation does not match")]
    GenerationMismatch,
    /// A job with this identifier exists for another installation or
    /// period.
    #[error("job identifier is already used")]
    JobExists,
    /// The job is not `pending`.
    #[error("job is {state}, not pending")]
    JobNotPending {
        /// The state the job is in.
        state: JobState,
    },
    /// The job's next attempt is not eligible yet.
    #[error("job is not eligible before {at}")]
    NotYetEligible {
        /// The earliest time of the next attempt.
        at: UnixTime,
    },
    /// The job has used all its attempts.
    #[error("job has no attempts left")]
    AttemptsExhausted,
    /// The installation's application key is missing, destroyed, pending
    /// destruction or not enabled.
    #[error("application key is not enabled")]
    KeyNotEnabled,
    /// The installation's application is `disabled`.
    #[error("application is disabled")]
    ApplicationDisabled,
    /// `runner.max_concurrent_jobs` leases are already current.
    #[error("{current} leases are already current")]
    AtCapacity {
        /// The number of current leases.
        current: u64,
    },
    /// The job's owner already holds
    /// `runner.max_concurrent_jobs_per_tenant` current leases (Step 4f).
    #[error("the owner already holds {current} current leases")]
    MemberAtCapacity {
        /// The number of current leases the owner holds.
        current: u64,
    },
    /// The job's installation already has a current lease, or (for a
    /// member's `run` on a calendar installation) a job that is `pending`
    /// or `running`: an installation never runs two jobs at once
    /// (Step 4f).
    #[error("the installation already has a job in progress")]
    InstallationBusy,
    /// The job is a calendar job under the `skip` policy whose first lease
    /// was not claimed within 300 s of its scheduled time: it is to be
    /// recorded `skipped`, not run (Step 4f).
    #[error("job is too late to run under the skip policy")]
    TooLate,
    /// A lease with this identifier already exists.
    #[error("lease already exists")]
    LeaseExists,
    /// The deadline is not after the claim time.
    #[error("lease deadline is not after the claim time")]
    InvalidDeadline,
    /// The lease is not in a state the transition starts from.
    #[error("lease is {state}; the transition is not allowed")]
    LeaseNotCurrent {
        /// The state the lease is in.
        state: LeaseState,
    },
    /// The lease's job is not `running`.
    #[error("lease's job is {state}, not running")]
    JobNotRunning {
        /// The state the job is in.
        state: JobState,
    },
    /// An expiry at the deadline was asked for before the deadline.
    #[error("lease deadline {deadline} has not passed")]
    DeadlineNotReached {
        /// The lease's deadline.
        deadline: UnixTime,
    },
    /// A result's resource, SHA-256 and length are not all present for
    /// `created`, `existing` or `conflict`, or not all absent otherwise; or
    /// its resource is not a pod path inside a container the lease's grant
    /// allows writing (see `Store::record_result`).
    #[error("result fields do not match its outcome")]
    InvalidResult,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons a workspace slot transition can be refused. Every refusal
/// leaves the store unchanged and writes no audit record.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SlotError {
    /// No administrator is bound yet (the administrator's wipe and
    /// reinstate only).
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator (the
    /// administrator's wipe and reinstate only).
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// The slot name is not `slot` followed by one to three digits.
    #[error("slot name is not slot followed by one to three digits")]
    InvalidSlot,
    /// The store holds no slot of this name.
    #[error("workspace slot is unknown")]
    UnknownSlot,
    /// The slot is not in a state the transition starts from, or a wipe
    /// was finished that had not begun.
    #[error("workspace slot is {from}; the transition is not allowed")]
    InvalidTransition {
        /// The state the slot is in.
        from: SlotState,
    },
    /// The owner and generation given are not the slot's, are not a
    /// membership the store holds, or already hold another slot.
    #[error("owner and generation do not match the workspace slot")]
    OwnerMismatch,
    /// The member is not `removed` or `cancelled`, so its workspace slot
    /// cannot be released.
    #[error("member has not departed; its workspace slot cannot be released")]
    MemberNotDeparted,
    /// The reason given for a release is empty, too long or holds a
    /// control character.
    #[error("release reason is empty, too long or holds a control character")]
    InvalidReason,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons a federation peer or message operation can be refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FederationError {
    /// No administrator is bound yet.
    #[error("no administrator is bound")]
    NotBound,
    /// The request signer is not the bound administrator.
    #[error("request signer is not the administrator")]
    NotAdministrator,
    /// The relay URL is not a valid `wss://` URL.
    #[error("relay URL must use wss://")]
    InvalidRelayUrl,
    /// The peer does not exist in the store.
    #[error("federation peer is unknown")]
    UnknownPeer,
    /// The peer is not trusted or does not permit outbound delivery of this kind.
    #[error("federation peer is not trusted for outbound delivery")]
    PeerNotTrusted,
    /// The peer is already withdrawn.
    #[error("federation peer is already withdrawn")]
    AlreadyWithdrawn,
    /// Allowed kinds list is empty.
    #[error("allowed kinds must not be empty")]
    EmptyAllowedKinds,
    /// A message with this rumor ID is already queued.
    #[error("federation rumor is already in the outbox")]
    DuplicateOutbox,
    /// The message's kind is not one this path may queue: the node's own
    /// messages are the two memory kinds only, a member's remote request
    /// is the request kind only, and a memory answer is the answer kind
    /// only (Step 4e).
    #[error("this path does not queue a message of that kind")]
    KindNotAllowed,
    /// The node is not held after a restore, so there is nothing to
    /// release.
    #[error("the node is not held after a restore")]
    RestoreNotHeld,
    /// No pass of `stratumd verify-restore` is recorded for the restore
    /// that holds the node. A pass for an earlier restore does not count.
    #[error("verify-restore has not passed for the restore that holds the node")]
    RestoreNotVerified,
    /// The audit chain does not verify, so no record in it, a pass of
    /// `verify-restore` included, can be relied on.
    #[error("the audit chain does not verify")]
    AuditChain(#[source] AuditError),
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

/// The reasons a memory grant operation can be refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MemoryGrantError {
    /// The signer is not an `active` member: unknown, not yet active,
    /// suspended or removed.
    #[error("the signer is not an active member")]
    MemberNotActive,
    /// The grant breaks one of its own rules: its namespaces, its expiry,
    /// or a grantee who is the grantor or the peer node.
    #[error("the memory grant is not valid")]
    InvalidGrant,
    /// The peer is unknown, withdrawn, does not allow both directions, or
    /// lacks one of the two memory kinds. One refusal for all four.
    #[error("the peer is not trusted for memory access")]
    PeerNotEligible,
    /// The grantor already holds the most live grants a member may.
    #[error("the member holds the maximum number of live memory grants")]
    TooManyGrants,
    /// No such grant, or the signer is not its grantor.
    #[error("memory grant is unknown")]
    UnknownGrant,
    /// The grant was already revoked.
    #[error("memory grant is already revoked")]
    AlreadyRevoked,
    /// The operation ID was already used by a different request.
    #[error(transparent)]
    OperationConflict(#[from] OperationConflictError),
    /// The database rejected the operation, including a failed audit insert.
    #[error("database error")]
    Database(#[from] DatabaseError),
}

database_from!(
    MemoryGrantError,
    FederationError,
    SlotError,
    ApplicationError,
    InstallationError,
    JobError,
    PurgeError,
    InvitationError,
    RedeemError,
    MemberError,
    TokenError,
    ChallengeError,
    ClaimError,
    ApplyError,
    ActivateError,
    OperationError,
    SnapshotError,
);

replay_from!(
    MemoryGrantError,
    FederationError,
    SlotError,
    ApplicationError,
    InstallationError,
    JobError,
    ClaimError,
    ApplyError,
    OperationError,
    InvitationError,
    MemberError
);
