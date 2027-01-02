//! The hash-chained audit log: record encoding, appending and verification.

use std::collections::BTreeMap;
use std::fmt;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stratum_node_core::{DidNostr, Sha256Digest, UnixTime};

use crate::db::{self, from_sql_int, to_sql_int, DatabaseError};

/// The version of the audit record encoding written by this crate.
///
/// It is the `v` field of every record. A record with another version fails
/// [`verify`](crate::Store::verify_audit) as malformed, so a future encoding
/// must come with a reader for this one.
pub const AUDIT_ENCODING_VERSION: u32 = 1;

/// The domain-separation prefix hashed in front of every audit record.
pub const AUDIT_HASH_DOMAIN: &[u8] = b"stratum.audit.v1";

/// The longest audit action name accepted, in bytes.
pub const AUDIT_ACTION_MAX_LEN: usize = 64;

/// Action names the store itself writes.
///
/// These names are reserved: [`Store::append_audit`](crate::Store::append_audit)
/// and [`Store::record_operation`](crate::Store::record_operation) refuse
/// them with [`InvalidActionError`], so a record carrying one was written by
/// the store operation it names.
pub mod action {
    /// The first record of every database.
    pub const GENESIS: &str = "store.genesis";
    /// The node DID was recorded.
    pub const NODE_DID_RECORDED: &str = "node.did_recorded";
    /// A bootstrap token digest was installed or replaced.
    pub const BOOTSTRAP_TOKEN_INSTALLED: &str = "bootstrap.token_installed";
    /// The administrator was bound by a bootstrap claim.
    pub const ADMINISTRATOR_BOUND: &str = "bootstrap.administrator_bound";
    /// A configuration revision was applied.
    pub const CONFIG_APPLIED: &str = "config.applied";
    /// The active configuration revision marker moved.
    pub const CONFIG_ACTIVATED: &str = "config.activated";
    /// Every outstanding challenge was expired (after a restore).
    pub const CHALLENGES_EXPIRED: &str = "bootstrap.challenges_expired";
    /// A version 1 database was migrated to the current schema.
    pub const STORE_MIGRATED: &str = "store.migrated";
    /// The administrator issued an invitation.
    pub const INVITATION_ISSUED: &str = "invitation.issued";
    /// The administrator revoked an issued invitation.
    pub const INVITATION_REVOKED: &str = "invitation.revoked";
    /// An invitation was redeemed: consumed, with a slot reserved and the
    /// membership created as `reserved`.
    pub const MEMBER_RESERVED: &str = "member.reserved";
    /// The pod server created a member's pod; the member is `provisioned`.
    pub const MEMBER_PROVISIONED: &str = "member.provisioned";
    /// The owner confirmed a working pod; the member is `active`.
    pub const MEMBER_ACTIVATED: &str = "member.activated";
    /// The administrator cancelled a `reserved` member.
    pub const MEMBER_CANCELLED: &str = "member.cancelled";
    /// The administrator ran provisioning again for a member.
    pub const MEMBER_REPAIRED: &str = "member.repaired";
    /// The administrator suspended a `provisioned` or `active` member.
    pub const MEMBER_SUSPENDED: &str = "member.suspended";
    /// The administrator resumed a suspended member to the state it had.
    pub const MEMBER_RESUMED: &str = "member.resumed";
    /// An administrator's archive of a suspended member was recorded.
    pub const MEMBER_ARCHIVED: &str = "member.archived";
    /// The administrator removed a suspended member.
    pub const MEMBER_REMOVED: &str = "member.removed";
    /// A completed measurement changed a member's `over_quota` flag.
    pub const MEMBER_QUOTA_CHANGED: &str = "member.quota_changed";
    /// `purge` is about to delete a removed or cancelled key's pod data.
    pub const PURGE_BEGUN: &str = "purge.begun";
    /// `purge` deleted a key's pod data and synced the directory.
    pub const PURGE_DONE: &str = "purge.done";
    /// An application key was created for an installation.
    pub const KEY_CREATED: &str = "key.created";
    /// An application key was enabled.
    pub const KEY_ENABLED: &str = "key.enabled";
    /// A disable reason was added to an application key.
    pub const KEY_DISABLED: &str = "key.disabled";
    /// An application key was destroyed at the signer.
    pub const KEY_DESTROYED: &str = "key.destroyed";
    /// The administrator approved an application, or approved a withdrawn
    /// one again.
    pub const APPLICATION_APPROVED: &str = "application.approved";
    /// The administrator withdrew an approved application.
    pub const APPLICATION_WITHDRAWN: &str = "application.withdrawn";
    /// The administrator disabled an application (terminal).
    pub const APPLICATION_DISABLED: &str = "application.disabled";
    /// A member created an installation (`pending_consent`, no key yet).
    pub const INSTALLATION_CREATED: &str = "installation.created";
    /// A member withdrew an installation.
    pub const INSTALLATION_WITHDRAWN: &str = "installation.withdrawn";
    /// An installation was removed with its member.
    pub const INSTALLATION_REMOVED: &str = "installation.removed";
    /// A member resumed an installation after a restore, removing the
    /// `restore` reason from its key.
    pub const INSTALLATION_RESUMED: &str = "installation.resumed";
    /// A member's consent to an installation's offered grant was recorded.
    pub const CONSENT_RECORDED: &str = "consent.recorded";
    /// A member's client reported grant cleanup for withdrawn containers.
    pub const GRANT_CLEANUP_REPORTED: &str = "grant.cleanup_reported";
    /// A member changed the desired state of an installed sidecar.
    pub const SIDECAR_CHANGED: &str = "sidecar.changed";
    /// The broker reserved a call before exposing it to a worker.
    pub const SIDECAR_CALLED: &str = "sidecar.called";
    /// A job was created for one installation and period.
    pub const JOB_CREATED: &str = "job.created";
    /// The scheduler recorded a period as skipped.
    pub const JOB_SKIPPED: &str = "job.skipped";
    /// A job's result was recorded as `created` or `existing`.
    pub const JOB_SUCCEEDED: &str = "job.succeeded";
    /// A job's result was recorded as `conflict`.
    pub const JOB_CONFLICT: &str = "job.conflict";
    /// A job failed: out of attempts, or a result that ends it at once.
    pub const JOB_FAILED: &str = "job.failed";
    /// A job was cancelled by withdrawal, suspension, application disable
    /// or removal.
    pub const JOB_CANCELLED: &str = "job.cancelled";
    /// A lease was claimed for a job's next attempt.
    pub const LEASE_CLAIMED: &str = "lease.claimed";
    /// A lease's container started with its limits verified.
    pub const LEASE_STARTED: &str = "lease.started";
    /// A lease ended without a result that succeeded the job.
    pub const LEASE_ENDED: &str = "lease.ended";
    /// A lease expired at its deadline, after a lost claim, or at restore.
    pub const LEASE_EXPIRED: &str = "lease.expired";
    /// A lease was revoked by withdrawal, suspension, application disable
    /// or removal.
    pub const LEASE_REVOKED: &str = "lease.revoked";
    /// A workspace slot the runner reports was first recorded.
    pub const WORKSPACE_RECORDED: &str = "workspace.recorded";
    /// A free workspace slot was reserved for an owner and generation.
    pub const WORKSPACE_RESERVED: &str = "workspace.reserved";
    /// A reserved workspace slot was assigned, with its measured sizes.
    pub const WORKSPACE_ASSIGNED: &str = "workspace.assigned";
    /// A purge moved an owner's workspace slot to `wipe_pending`.
    pub const WORKSPACE_WIPE_PENDING: &str = "workspace.wipe_pending";
    /// The administrator released the workspace slot of a removed or
    /// cancelled member: `reserved` or `assigned` → `wipe_pending`, before
    /// or after the grace, with the optional reason. Pod data is untouched.
    pub const WORKSPACE_RELEASED: &str = "workspace.released";
    /// The administrator's wipe of a workspace slot began.
    pub const WORKSPACE_WIPE_BEGUN: &str = "workspace.wipe.begun";
    /// A workspace slot was wiped and is `free` again.
    pub const WORKSPACE_WIPE_DONE: &str = "workspace.wipe.done";
    /// A workspace slot was quarantined.
    pub const WORKSPACE_QUARANTINED: &str = "workspace.quarantined";
    /// The administrator returned a quarantined workspace slot to its
    /// owner.
    pub const WORKSPACE_REINSTATED: &str = "workspace.reinstated";
    /// The administrator introduced or updated a trusted federation peer.
    pub const FEDERATION_PEER_ADDED: &str = "federation.peer_added";
    /// The administrator withdrew trust from a federation peer.
    pub const FEDERATION_PEER_WITHDRAWN: &str = "federation.peer_withdrawn";
    /// An outbound federation message was wrapped and queued in the outbox.
    pub const FEDERATION_MESSAGE_QUEUED: &str = "federation.message_queued";
    /// A queued federation message was accepted by its relay (`OK true`).
    pub const FEDERATION_MESSAGE_DELIVERED: &str = "federation.message_delivered";
    /// A peer's delivery receipt said its node committed a message of ours.
    pub const FEDERATION_MESSAGE_COMMITTED: &str = "federation.message_committed";
    /// A verified inbound federation message was committed to the inbox.
    pub const FEDERATION_MESSAGE_RECEIVED: &str = "federation.message_received";
    /// An inbound federation message was rejected (untrusted peer, direction or kind).
    pub const FEDERATION_MESSAGE_REJECTED: &str = "federation.message_rejected";
    /// A member granted a principal on a trusted peer read access to named
    /// memory namespaces.
    pub const MEMORY_GRANT_CREATED: &str = "memory_grant.created";
    /// A memory grant was revoked: by its grantor, by a newer grant, by the
    /// peer's withdrawal or by the grantor's removal.
    pub const MEMORY_GRANT_REVOKED: &str = "memory_grant.revoked";
    /// A federated memory request was answered from a grant. The record
    /// never holds the query, a key or any content.
    pub const MEMORY_GRANT_READ: &str = "memory_grant.read";
    /// A federated memory request was refused, with the local reason.
    pub const MEMORY_GRANT_REFUSED: &str = "memory_grant.refused";
    /// The owner set, paused or resumed an installation's calendar
    /// schedule (Step 4f): the old and new text, the policy, paused or not.
    pub const INSTALLATION_SCHEDULE_CHANGED: &str = "installation.schedule_changed";
    /// Occurrences of a calendar schedule, or periods of an interval,
    /// passed without a job (Step 4f): the first, the last, the count (to
    /// 1 000, then `more`) and the reason, one of `downtime`, `overlap`,
    /// `suspended`, `key_disabled`; for an interval also `first_period` and
    /// `last_period`. One record however many passed.
    pub const SCHEDULE_MISSED: &str = "schedule.missed";
    /// A calendar schedule's cursor lay more than 300 s after the node's
    /// time, as a stepped clock leaves it, and was set to the node's time
    /// (Step 4f): `from` and `to`.
    pub const SCHEDULE_CURSOR_RESET: &str = "schedule.cursor_reset";
    /// A calendar schedule's cursor and durable floor both lay more than
    /// 300 s after the node's time, so the schedule is held (issue #46):
    /// `until` (when the hold ends, the cursor less 300 s), `floor`,
    /// `cursor` and `now`. Written once per hold episode.
    pub const SCHEDULE_CURSOR_HELD: &str = "schedule.cursor_held";
    /// A secret's value was set or replaced at the signer, by the
    /// installation's owner, or the controller found one the signer holds
    /// that its store did not record (Step 4f, slice 2). Names the secret
    /// and the request that set it; never a value.
    pub const SECRET_SET: &str = "secret.set";
    /// A secret was deleted at the signer by the installation's owner.
    pub const SECRET_DELETED: &str = "secret.deleted";
    /// A running job asked for a secret, and the controller allowed the
    /// signer to be asked. Written before the signer is: the log may
    /// over-report a release and never under-report one.
    pub const SECRET_RELEASED: &str = "secret.released";
    /// The signer no longer holds a secret the store recorded as set: a
    /// restore from a backup, which carries no secret values, or a lost
    /// volume.
    pub const SECRET_LOST: &str = "secret.lost";

    /// The administrator changed an application's egress approval (Step 4f,
    /// slices 3 and 4): `from` and `to` for each class that changed
    /// (`external`, `lan`, `actuation`), written as `from_<class>` and
    /// `to_<class>`.
    pub const APPLICATION_EGRESS_CHANGED: &str = "application.egress_changed";
    /// A member's consent recorded the egress terms the node computed:
    /// the destinations, the secret names and the hash (Step 4f, slice 3).
    pub const INSTALLATION_EGRESS_CONSENTED: &str = "installation.egress_consented";
    /// A member consented again, to the terms the node offered once its
    /// offer had widened (Step 4f, slice 4): the hash replaced and the hash
    /// now held, the destinations and whether the job may act.
    pub const INSTALLATION_EGRESS_RECONSENTED: &str = "installation.egress_reconsented";
    /// What one lease carried to one destination, written once when the
    /// lease has ended: host, port, tunnels, bytes each way. Never content.
    pub const EGRESS_USED: &str = "egress.used";
    /// What the egress service refused for one lease, one record per
    /// destination and reason, once the lease has ended: host, port,
    /// reason, count.
    pub const EGRESS_REFUSED: &str = "egress.refused";

    /// A node was restored from a backup. Reserved: only
    /// [`Store::record_restore`](crate::Store::record_restore) writes it, so
    /// the `hold` marker cannot be left off.
    /// It keeps the node held until [`NODE_RESTORE_RELEASED`], which needs a
    /// [`NODE_RESTORE_VERIFIED`] record for this same restore first.
    pub const NODE_RESTORED: &str = "node.restored";
    /// `stratumd verify-restore` passed for the restore that holds the node:
    /// `restore_sequence` and `restore_hash` (the sequence number and chain
    /// hash of that [`NODE_RESTORED`] record) and `manifest_event` (the
    /// backup it was checked against). Reserved: only
    /// [`Store::record_restore_verified`](crate::Store::record_restore_verified)
    /// writes it.
    pub const NODE_RESTORE_VERIFIED: &str = "node.restore_verified";
    /// The administrator released the restore hold: the node may open
    /// relay connections and answer federated requests again.
    pub const NODE_RESTORE_RELEASED: &str = "node.restore_released";
    /// The administrator deleted a backup the node held (Step 5, slice 5a):
    /// `directory` (the backup's directory name) and `checkpoint` (the audit
    /// checkpoint the backup held, or `unknown` when its manifest could not
    /// be read). Reserved: only
    /// [`Store::record_backup_deleted`](crate::Store::record_backup_deleted)
    /// writes it, so the record and the removal from service are one
    /// transaction.
    pub const BACKUP_DELETED: &str = "backup.deleted";

    /// The reserved names of membership records, each of which records
    /// the generation it is about (schema 3) or is read as generation 1.
    pub(crate) const MEMBERSHIP: [&str; 14] = [
        INVITATION_ISSUED,
        INVITATION_REVOKED,
        MEMBER_RESERVED,
        MEMBER_PROVISIONED,
        MEMBER_ACTIVATED,
        MEMBER_CANCELLED,
        MEMBER_REPAIRED,
        MEMBER_SUSPENDED,
        MEMBER_RESUMED,
        MEMBER_ARCHIVED,
        MEMBER_REMOVED,
        MEMBER_QUOTA_CHANGED,
        PURGE_BEGUN,
        PURGE_DONE,
    ];

    /// Every reserved name above.
    pub(crate) const RESERVED: [&str; 85] = [
        GENESIS,
        BACKUP_DELETED,
        NODE_DID_RECORDED,
        NODE_RESTORED,
        NODE_RESTORE_VERIFIED,
        NODE_RESTORE_RELEASED,
        BOOTSTRAP_TOKEN_INSTALLED,
        ADMINISTRATOR_BOUND,
        CONFIG_APPLIED,
        CONFIG_ACTIVATED,
        CHALLENGES_EXPIRED,
        STORE_MIGRATED,
        INVITATION_ISSUED,
        INVITATION_REVOKED,
        MEMBER_RESERVED,
        MEMBER_PROVISIONED,
        MEMBER_ACTIVATED,
        MEMBER_CANCELLED,
        MEMBER_REPAIRED,
        MEMBER_SUSPENDED,
        MEMBER_RESUMED,
        MEMBER_ARCHIVED,
        MEMBER_REMOVED,
        MEMBER_QUOTA_CHANGED,
        PURGE_BEGUN,
        PURGE_DONE,
        KEY_CREATED,
        KEY_ENABLED,
        KEY_DISABLED,
        KEY_DESTROYED,
        APPLICATION_APPROVED,
        APPLICATION_WITHDRAWN,
        APPLICATION_DISABLED,
        INSTALLATION_CREATED,
        INSTALLATION_WITHDRAWN,
        INSTALLATION_REMOVED,
        INSTALLATION_RESUMED,
        CONSENT_RECORDED,
        GRANT_CLEANUP_REPORTED,
        SIDECAR_CHANGED,
        SIDECAR_CALLED,
        JOB_CREATED,
        JOB_SKIPPED,
        JOB_SUCCEEDED,
        JOB_CONFLICT,
        JOB_FAILED,
        JOB_CANCELLED,
        LEASE_CLAIMED,
        LEASE_STARTED,
        LEASE_ENDED,
        LEASE_EXPIRED,
        LEASE_REVOKED,
        WORKSPACE_RECORDED,
        WORKSPACE_RESERVED,
        WORKSPACE_ASSIGNED,
        WORKSPACE_WIPE_PENDING,
        WORKSPACE_RELEASED,
        WORKSPACE_WIPE_BEGUN,
        WORKSPACE_WIPE_DONE,
        WORKSPACE_QUARANTINED,
        WORKSPACE_REINSTATED,
        FEDERATION_PEER_ADDED,
        FEDERATION_PEER_WITHDRAWN,
        FEDERATION_MESSAGE_QUEUED,
        FEDERATION_MESSAGE_DELIVERED,
        FEDERATION_MESSAGE_COMMITTED,
        FEDERATION_MESSAGE_RECEIVED,
        FEDERATION_MESSAGE_REJECTED,
        MEMORY_GRANT_CREATED,
        MEMORY_GRANT_REVOKED,
        MEMORY_GRANT_READ,
        MEMORY_GRANT_REFUSED,
        INSTALLATION_SCHEDULE_CHANGED,
        SCHEDULE_MISSED,
        SCHEDULE_CURSOR_RESET,
        SCHEDULE_CURSOR_HELD,
        SECRET_SET,
        SECRET_DELETED,
        SECRET_RELEASED,
        SECRET_LOST,
        APPLICATION_EGRESS_CHANGED,
        INSTALLATION_EGRESS_CONSENTED,
        INSTALLATION_EGRESS_RECONSENTED,
        EGRESS_USED,
        EGRESS_REFUSED,
    ];
}

/// Who performed an audited action.
///
/// Encoded in a record's `actor` field as `"system"`, `"operator"` or the
/// principal's `did:nostr` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Actor {
    /// The node itself, acting without a request (boot repair, genesis).
    System,
    /// A local operator acting through the command line with filesystem
    /// access to the state volume (for example a restore).
    Operator,
    /// A principal identified by a verified signature.
    Principal(DidNostr),
}

impl Actor {
    fn encode(self) -> String {
        match self {
            Self::System => "system".to_owned(),
            Self::Operator => "operator".to_owned(),
            Self::Principal(did) => did.to_string(),
        }
    }

    fn decode(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "operator" => Some(Self::Operator),
            other => other.parse().ok().map(Self::Principal),
        }
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.encode())
    }
}

/// The free-form detail of an audit record: string keys to string values.
///
/// A `BTreeMap` keeps keys in byte order, so the encoding of a given detail
/// never depends on insertion order or on serde feature flags elsewhere in
/// the build.
pub type AuditDetail = BTreeMap<String, String>;

/// A position in the audit chain: a sequence number and the hash of the
/// record at that position.
///
/// Its text form is `<sequence>:<64 hex digits>`, which is what
/// `stratum audit checkpoint` prints and what an operator keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Checkpoint {
    sequence: u64,
    tail_hash: Sha256Digest,
}

impl Checkpoint {
    /// Builds a checkpoint from its parts, for example one read from a backup
    /// manifest.
    pub const fn new(sequence: u64, tail_hash: Sha256Digest) -> Self {
        Self {
            sequence,
            tail_hash,
        }
    }

    /// Returns the sequence number of the record the checkpoint names.
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns the chain hash of that record.
    pub const fn tail_hash(&self) -> Sha256Digest {
        self.tail_hash
    }
}

impl fmt::Display for Checkpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.sequence, self.tail_hash)
    }
}

impl std::str::FromStr for Checkpoint {
    type Err = ParseCheckpointError;

    /// Parses `<sequence>:<64 lowercase hex digits>`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (sequence, hash) = text.split_once(':').ok_or(ParseCheckpointError)?;
        if sequence.is_empty() || !sequence.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseCheckpointError);
        }
        let sequence = sequence.parse().map_err(|_| ParseCheckpointError)?;
        let tail_hash = hash.parse().map_err(|_| ParseCheckpointError)?;
        Ok(Self::new(sequence, tail_hash))
    }
}

/// A checkpoint string that is not `<sequence>:<64 lowercase hex digits>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("checkpoint is not <sequence>:<64 lowercase hex digits>")]
pub struct ParseCheckpointError;

/// One stored audit record with its chain position and decoded fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    sequence: u64,
    prev_hash: Sha256Digest,
    hash: Sha256Digest,
    bytes: Vec<u8>,
    record: AuditRecord,
}

impl AuditEntry {
    /// Returns the record's sequence number.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns the chain hash of the previous record (zero for genesis).
    pub fn prev_hash(&self) -> Sha256Digest {
        self.prev_hash
    }

    /// Returns this record's chain hash.
    pub fn hash(&self) -> Sha256Digest {
        self.hash
    }

    /// Returns the exact stored record bytes the hash covers.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the decoded record.
    pub fn record(&self) -> &AuditRecord {
        &self.record
    }
}

/// The decoded fields of an audit record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    time: UnixTime,
    node: Option<DidNostr>,
    actor: Actor,
    action: String,
    detail: AuditDetail,
}

impl AuditRecord {
    /// Returns the time the caller supplied when the record was written.
    pub fn time(&self) -> UnixTime {
        self.time
    }

    /// Returns the node DID recorded at the time, or `None` before one was
    /// recorded (always `None` for genesis).
    pub fn node(&self) -> Option<DidNostr> {
        self.node
    }

    /// Returns who performed the action.
    pub fn actor(&self) -> Actor {
        self.actor
    }

    /// Returns the action name.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Returns the detail map, exactly as stored.
    pub fn detail(&self) -> &AuditDetail {
        &self.detail
    }

    /// Returns the membership generation the record is about, for a
    /// membership record the store writes (an action in [`action`] that
    /// begins `invitation.`, `member.` or `purge.`), and `None` for any
    /// other record, a caller's own action included.
    ///
    /// Records written since schema 3 carry a `generation` detail and get
    /// its value. Records written before it carry none and are read as
    /// generation 1, as the contract requires; they are not rewritten, so
    /// [`detail`](Self::detail) still shows them as stored. A membership
    /// record whose `generation` detail is not a number also reads as
    /// `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_store::{action, Store};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let dir = tempfile::tempdir()?;
    /// let store = Store::open(dir.path().join("stratum.db"))?;
    /// let genesis = store.audit_entries(0, 1)?.remove(0);
    /// assert_eq!(genesis.record().action(), action::GENESIS);
    /// assert_eq!(genesis.record().generation(), None, "not a membership record");
    /// # Ok(())
    /// # }
    /// ```
    pub fn generation(&self) -> Option<u64> {
        if !action::MEMBERSHIP.contains(&self.action.as_str()) {
            return None;
        }
        match self.detail.get("generation") {
            Some(text) => text.parse().ok(),
            None => Some(1),
        }
    }
}

/// The reasons audit verification can fail.
///
/// Every variant except [`Database`](Self::Database) means the stored chain
/// is not the chain this crate wrote: a record was edited, removed,
/// reordered or inserted, or the log was truncated or replaced relative to a
/// checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AuditError {
    /// The log has no records, so even genesis is missing.
    #[error("audit log is empty")]
    Empty,
    /// Sequence numbers are not contiguous from zero.
    #[error("audit sequence gap: expected {expected}, found {found}")]
    SequenceGap {
        /// The sequence number that should come next.
        expected: u64,
        /// The sequence number found instead.
        found: u64,
    },
    /// A record's stored previous hash is not the hash of the record before
    /// it (or not zero for genesis).
    #[error("audit record {sequence} does not link to its predecessor")]
    BrokenLink {
        /// The sequence number of the offending record.
        sequence: u64,
    },
    /// A record's stored hash is not the hash of its bytes.
    #[error("audit record {sequence} does not match its hash")]
    HashMismatch {
        /// The sequence number of the offending record.
        sequence: u64,
    },
    /// A record's bytes do not decode, carry another sequence number or
    /// encoding version than its position says, or break a rule of the
    /// chain: sequence 0 must be the genesis record (actor `system`, no node,
    /// time 0) and no other record may be; action names must be well-formed;
    /// the node DID may first appear only on a single `node.did_recorded`
    /// record by `system` whose detail is exactly that DID; and every later
    /// record must carry the same DID.
    #[error("audit record {sequence} is malformed")]
    Malformed {
        /// The sequence number of the offending record.
        sequence: u64,
    },
    /// The chain ends before the checkpoint's sequence number.
    #[error("audit log ends at {tail} before checkpoint {checkpoint}")]
    Truncated {
        /// The checkpoint's sequence number.
        checkpoint: u64,
        /// The last sequence number present.
        tail: u64,
    },
    /// The record at the checkpoint's sequence number has a different hash.
    #[error("audit log diverges from the checkpoint at {sequence}")]
    Diverged {
        /// The checkpoint's sequence number.
        sequence: u64,
    },
    /// The database could not be read.
    #[error("audit log could not be read")]
    Database(#[from] DatabaseError),
}

/// A caller-supplied audit action name that is not 1 to
/// [`AUDIT_ACTION_MAX_LEN`] bytes of `[a-z0-9._-]`, or is one of the names
/// in [`action`] that only the store itself writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "audit action must be 1 to {AUDIT_ACTION_MAX_LEN} bytes of a-z, 0-9, '.', '_' or '-', \
     and not a name the store reserves"
)]
pub struct InvalidActionError;

/// The reasons [`Store::append_audit`](crate::Store::append_audit) can fail.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AppendAuditError {
    /// The action name is not acceptable.
    #[error(transparent)]
    InvalidAction(#[from] InvalidActionError),
    /// The database rejected the write.
    #[error("audit record could not be written")]
    Database(#[from] DatabaseError),
}

/// Checks an action name supplied through a public method: valid syntax and
/// not reserved.
pub(crate) fn validate_caller_action(action: &str) -> Result<(), InvalidActionError> {
    validate_action(action)?;
    if action::RESERVED.contains(&action) {
        return Err(InvalidActionError);
    }
    Ok(())
}

/// Checks action-name syntax only.
pub(crate) fn validate_action(action: &str) -> Result<(), InvalidActionError> {
    let ok = !action.is_empty()
        && action.len() <= AUDIT_ACTION_MAX_LEN
        && action.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(InvalidActionError)
    }
}

/// The wire shape of an encoding-version-1 record. Field order is the
/// encoding order.
#[derive(Serialize)]
struct WireRecordOut<'a> {
    v: u32,
    seq: u64,
    time: u64,
    node: Option<DidNostr>,
    actor: String,
    action: &'a str,
    detail: &'a AuditDetail,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRecordIn {
    v: u32,
    seq: u64,
    time: u64,
    node: Option<DidNostr>,
    actor: String,
    action: String,
    detail: AuditDetail,
}

fn decode_record(bytes: &[u8], sequence: u64) -> Option<AuditRecord> {
    let wire: WireRecordIn = serde_json::from_slice(bytes).ok()?;
    if wire.v != AUDIT_ENCODING_VERSION || wire.seq != sequence {
        return None;
    }
    Some(AuditRecord {
        time: UnixTime::from_secs(wire.time),
        node: wire.node,
        actor: Actor::decode(&wire.actor)?,
        action: wire.action,
        detail: wire.detail,
    })
}

/// `SHA-256(AUDIT_HASH_DOMAIN ‖ prev_hash ‖ record_bytes)`.
pub(crate) fn chain_hash(prev: &[u8; 32], record: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(AUDIT_HASH_DOMAIN);
    hasher.update(prev);
    hasher.update(record);
    hasher.finalize().into()
}

/// Appends one record inside the caller's transaction and returns its
/// checkpoint. The caller commits or rolls back.
pub(crate) fn append(
    conn: &Connection,
    now: UnixTime,
    actor: Actor,
    action: &str,
    detail: &AuditDetail,
) -> Result<Checkpoint, DatabaseError> {
    let tail = tail(conn)?;
    let (sequence, prev) = match tail {
        Some(checkpoint) => (
            checkpoint
                .sequence
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?,
            *checkpoint.tail_hash.as_bytes(),
        ),
        None => (0, [0u8; 32]),
    };
    let node = if action == action::GENESIS {
        None
    } else {
        db::node_did(conn)?
    };
    let wire = WireRecordOut {
        v: AUDIT_ENCODING_VERSION,
        seq: sequence,
        time: now.as_secs(),
        node,
        actor: actor.encode(),
        action,
        detail,
    };
    let bytes = serde_json::to_vec(&wire).map_err(|_| DatabaseError::corrupt("audit record"))?;
    let hash = chain_hash(&prev, &bytes);
    conn.prepare_cached(
        "INSERT INTO audit (seq, record, prev_hash, hash) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![to_sql_int(sequence)?, bytes, &prev[..], &hash[..]])?;
    Ok(Checkpoint::new(sequence, Sha256Digest::from_bytes(hash)))
}

/// Returns the last record's checkpoint, or `None` for an empty log.
pub(crate) fn tail(conn: &Connection) -> Result<Option<Checkpoint>, DatabaseError> {
    let row: Option<(i64, Vec<u8>)> = conn
        .prepare_cached("SELECT seq, hash FROM audit ORDER BY seq DESC LIMIT 1")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    row.map(|(seq, hash)| {
        Ok(Checkpoint::new(
            from_sql_int(seq, "audit sequence")?,
            Sha256Digest::from_bytes(db::bytes32_from_sql(&hash, "audit hash")?),
        ))
    })
    .transpose()
}

/// Returns the time of the last record, or `None` for an empty log.
pub(crate) fn latest_time(conn: &Connection) -> Result<Option<UnixTime>, DatabaseError> {
    let row: Option<(i64, Vec<u8>)> = conn
        .prepare_cached("SELECT seq, record FROM audit ORDER BY seq DESC LIMIT 1")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    row.map(|(seq, bytes)| {
        decode_record(&bytes, from_sql_int(seq, "audit sequence")?)
            .map(|record| record.time)
            .ok_or_else(|| DatabaseError::corrupt("audit record"))
    })
    .transpose()
}

/// Walks the whole chain and returns the tail checkpoint.
pub(crate) fn verify(conn: &Connection) -> Result<Checkpoint, AuditError> {
    walk(conn, |_| {})
}

/// Walks the whole chain, verifies it, then checks it extends `checkpoint`.
pub(crate) fn verify_against(
    conn: &Connection,
    checkpoint: Checkpoint,
) -> Result<Checkpoint, AuditError> {
    let mut at_checkpoint: Option<Sha256Digest> = None;
    let tail = walk(conn, |entry| {
        if entry.0 == checkpoint.sequence {
            at_checkpoint = Some(entry.1);
        }
    })?;
    match at_checkpoint {
        None => Err(AuditError::Truncated {
            checkpoint: checkpoint.sequence,
            tail: tail.sequence,
        }),
        Some(hash) if hash == checkpoint.tail_hash => Ok(tail),
        Some(_) => Err(AuditError::Diverged {
            sequence: checkpoint.sequence,
        }),
    }
}

/// Checks what a record says against its position, beyond the hash chain:
/// sequence 0 is the genesis record (actor `system`, no node, time 0) and no
/// later record is; every action name is well-formed; the node DID enters
/// the chain only through one `node.did_recorded` record; and once it has,
/// every later record carries that same DID.
///
/// The introduction must look exactly as the store writes it (see
/// `Store::set_node_did_if_absent`): action `node.did_recorded`, actor
/// `system`, the record's `node` set, and a detail of exactly
/// `{"did": <that DID>}`. A DID appearing first on any other record, a
/// `node.did_recorded` without a node or with another detail, and a second
/// `node.did_recorded` all fail verification (round 3 review C-A3).
fn semantics_hold(record: &AuditRecord, sequence: u64, node: &mut Option<DidNostr>) -> bool {
    if sequence == 0 {
        return record.action == action::GENESIS
            && record.actor == Actor::System
            && record.node.is_none()
            && record.time == UnixTime::from_secs(0);
    }
    if record.action == action::GENESIS || validate_action(&record.action).is_err() {
        return false;
    }
    let introduces = record.action == action::NODE_DID_RECORDED;
    match (*node, record.node) {
        (Some(seen), Some(this)) => seen == this && !introduces,
        (Some(_), None) => false,
        (None, None) => !introduces,
        (None, Some(this)) => {
            let did = this.to_string();
            let well_formed = introduces
                && record.actor == Actor::System
                && record.detail.len() == 1
                && record.detail.get("did") == Some(&did);
            if well_formed {
                *node = Some(this);
            }
            well_formed
        }
    }
}

/// Verifies every record in order and calls `visit` with each verified
/// `(sequence, hash)`.
fn walk(
    conn: &Connection,
    mut visit: impl FnMut((u64, Sha256Digest)),
) -> Result<Checkpoint, AuditError> {
    let mut statement =
        conn.prepare("SELECT seq, record, prev_hash, hash FROM audit ORDER BY seq ASC")?;
    let mut rows = statement.query([]).map_err(DatabaseError::from)?;
    let mut expected: u64 = 0;
    let mut prev = [0u8; 32];
    let mut last: Option<Checkpoint> = None;
    let mut node: Option<DidNostr> = None;
    while let Some(row) = rows.next().map_err(DatabaseError::from)? {
        let seq: i64 = row.get(0).map_err(DatabaseError::from)?;
        let found = u64::try_from(seq).map_err(|_| AuditError::Malformed { sequence: expected })?;
        if found != expected {
            return Err(AuditError::SequenceGap { expected, found });
        }
        let record: Vec<u8> = row.get(1).map_err(DatabaseError::from)?;
        let stored_prev: Vec<u8> = row.get(2).map_err(DatabaseError::from)?;
        let stored_hash: Vec<u8> = row.get(3).map_err(DatabaseError::from)?;
        if stored_prev.as_slice() != prev.as_slice() {
            return Err(AuditError::BrokenLink { sequence: found });
        }
        let hash = chain_hash(&prev, &record);
        if stored_hash.as_slice() != hash.as_slice() {
            return Err(AuditError::HashMismatch { sequence: found });
        }
        let decoded = decode_record(&record, found);
        if !decoded.is_some_and(|decoded| semantics_hold(&decoded, found, &mut node)) {
            return Err(AuditError::Malformed { sequence: found });
        }
        let digest = Sha256Digest::from_bytes(hash);
        visit((found, digest));
        last = Some(Checkpoint::new(found, digest));
        prev = hash;
        expected = found
            .checked_add(1)
            .ok_or(AuditError::Malformed { sequence: found })?;
    }
    last.ok_or(AuditError::Empty)
}

/// Reads up to `limit` entries with sequence numbers at or above `from`,
/// decoding each. A record that does not decode is reported as corrupt.
pub(crate) fn entries(
    conn: &Connection,
    from: u64,
    limit: usize,
) -> Result<Vec<AuditEntry>, DatabaseError> {
    let limit = i64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?;
    let mut statement = conn.prepare_cached(
        "SELECT seq, record, prev_hash, hash FROM audit WHERE seq >= ?1 ORDER BY seq ASC LIMIT ?2",
    )?;
    let mut rows = statement.query(params![to_sql_int(from)?, limit])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let sequence = from_sql_int(row.get(0)?, "audit sequence")?;
        let bytes: Vec<u8> = row.get(1)?;
        let prev: Vec<u8> = row.get(2)?;
        let hash: Vec<u8> = row.get(3)?;
        let record = decode_record(&bytes, sequence)
            .ok_or_else(|| DatabaseError::corrupt("audit record"))?;
        out.push(AuditEntry {
            sequence,
            prev_hash: Sha256Digest::from_bytes(db::bytes32_from_sql(&prev, "audit hash")?),
            hash: Sha256Digest::from_bytes(db::bytes32_from_sql(&hash, "audit hash")?),
            bytes,
            record,
        });
    }
    Ok(out)
}

/// The sequence number of the `backup.deleted` record that names the backup
/// directory `name`, if the chain holds one. The chain has no index by action
/// or detail, so this reads and decodes it in pages from the start; it is for
/// the rare deletion that meets a half-removed backup, not for a hot path.
pub(crate) fn find_backup_deleted(
    conn: &Connection,
    name: &str,
) -> Result<Option<u64>, DatabaseError> {
    const PAGE: usize = 512;
    let mut from = 0u64;
    loop {
        let page = entries(conn, from, PAGE)?;
        let Some(last) = page.last().map(AuditEntry::sequence) else {
            return Ok(None);
        };
        for entry in &page {
            let record = entry.record();
            if record.action() == action::BACKUP_DELETED
                && record.detail().get("directory").map(String::as_str) == Some(name)
            {
                return Ok(Some(entry.sequence()));
            }
        }
        if page.len() < PAGE {
            return Ok(None);
        }
        from = last
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
    }
}

impl From<rusqlite::Error> for AuditError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl From<rusqlite::Error> for AppendAuditError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

#[cfg(test)]
mod tests {
    use super::action;

    /// Every reserved `invitation.`, `member.` and `purge.` name is a
    /// membership record for [`AuditRecord::generation`](super::AuditRecord::generation),
    /// and nothing else is, so a new membership action cannot be missed.
    #[test]
    fn membership_actions_are_the_reserved_membership_families() {
        let families: Vec<&str> = action::RESERVED
            .into_iter()
            .filter(|name| {
                ["invitation.", "member.", "purge."]
                    .iter()
                    .any(|family| name.starts_with(family))
            })
            .collect();
        assert_eq!(families, action::MEMBERSHIP.to_vec());
    }
}
