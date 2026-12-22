//! The [`Store`] handle and every operation on it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use stratum_node_core::{
    ChallengeId, ClaimBody, DidNostr, EventId, Revision, Sha256Digest, UnixTime,
};
use subtle::ConstantTimeEq;

use crate::audit::{
    self, action, validate_caller_action, Actor, AppendAuditError, AuditDetail, AuditEntry,
    AuditError, Checkpoint,
};
use crate::db::{
    self, bytes32_from_sql, did_from_sql, revision_from_sql, revision_to_sql, time_from_sql,
    time_to_sql, DatabaseError,
};
use crate::error::{
    ActivateError, ApplyError, ChallengeError, ClaimError, OpenError, OperationError,
    SnapshotError, TokenError,
};
use crate::federation::{restore_state, RESTORE_HOLD_KEPT, RESTORE_HOLD_KEY};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema;
use crate::snapshot;

/// The shortest bootstrap token accepted, in bytes.
pub const MIN_BOOTSTRAP_TOKEN_LEN: usize = 16;

/// Whether a store handle may write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    ReadWrite,
    ReadOnly,
}

/// A handle on one Stratum store file.
///
/// Each handle owns one SQLite connection. Several handles, in one process
/// or several, may open the same file: every write runs in an immediate
/// transaction, so concurrent writers are serialised by SQLite and each sees
/// the state the previous one committed. Methods that write take
/// `&mut self`; reads take `&self`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{NostrSecretKey, Revision, UnixTime};
/// use stratum_store::{NodeDidRecord, Store};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let dir = tempfile::tempdir()?;
/// let mut store = Store::open(dir.path().join("stratum.db"))?;
/// let node = NostrSecretKey::from_hex(&"06".repeat(32))?.public();
///
/// let now = UnixTime::from_secs(1_700_000_000);
/// assert_eq!(store.set_node_did_if_absent(node, now)?, NodeDidRecord::Recorded(node));
/// assert_eq!(store.head_revision()?, Revision::new(0));
///
/// // Genesis and the node-identity record are the first two audit records.
/// let checkpoint = store.verify_audit()?;
/// assert_eq!(checkpoint.sequence(), 1);
/// # Ok(())
/// # }
/// ```
pub struct Store {
    pub(crate) conn: Connection,
    path: PathBuf,
    access: Access,
    /// The schema version of the file: [`DB_SCHEMA_VERSION`](crate::DB_SCHEMA_VERSION)
    /// for a read-write handle, which migrates on open, and possibly 1 or 2
    /// for a read-only handle on a Step 1 or Step 2 file.
    pub(crate) schema: u32,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("access", &self.access)
            .field("schema", &self.schema)
            .finish_non_exhaustive()
    }
}

/// The result of [`Store::set_node_did_if_absent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NodeDidRecord {
    /// This call recorded the DID.
    Recorded(DidNostr),
    /// A DID was already recorded; it is returned and may differ from the
    /// one offered.
    AlreadyRecorded(DidNostr),
}

impl NodeDidRecord {
    /// Returns the DID that is now recorded.
    pub fn did(self) -> DidNostr {
        match self {
            Self::Recorded(did) | Self::AlreadyRecorded(did) => did,
        }
    }
}

/// The result of [`Store::install_bootstrap_token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TokenInstall {
    /// The token's digest was stored, replacing any earlier one.
    Installed,
    /// The same token was already installed; nothing changed.
    Unchanged,
}

/// The bound administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Administrator {
    did: DidNostr,
    bound_at: UnixTime,
}

impl Administrator {
    /// Returns the administrator's DID.
    pub fn did(&self) -> DidNostr {
        self.did
    }

    /// Returns the time the claim committed.
    pub fn bound_at(&self) -> UnixTime {
        self.bound_at
    }
}

/// An issued bootstrap challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    claim_body: ClaimBody,
    config_text: String,
    created_at: UnixTime,
}

impl Challenge {
    /// Returns the challenge identifier (the claim body's nonce).
    pub fn id(&self) -> ChallengeId {
        self.claim_body.nonce()
    }

    /// Returns the exact claim body issued.
    pub fn claim_body(&self) -> &ClaimBody {
        &self.claim_body
    }

    /// Returns the exact initial config text the claim body commits to.
    pub fn config_text(&self) -> &str {
        &self.config_text
    }

    /// Returns the time the challenge was created.
    pub fn created_at(&self) -> UnixTime {
        self.created_at
    }

    /// Returns the first second at which the challenge is no longer
    /// accepted.
    pub fn expires_at(&self) -> UnixTime {
        self.claim_body.expires_at()
    }

    /// Returns `true` when the challenge is expired at `now`.
    pub fn is_expired(&self, now: UnixTime) -> bool {
        now >= self.expires_at()
    }
}

/// What a committed claim produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClaimReceipt {
    administrator: DidNostr,
    revision: Revision,
    config_sha256: Sha256Digest,
    audit: Checkpoint,
}

impl ClaimReceipt {
    /// Returns the bound administrator.
    pub fn administrator(&self) -> DidNostr {
        self.administrator
    }

    /// Returns the first config revision.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns the SHA-256 of the committed config text.
    pub fn config_sha256(&self) -> Sha256Digest {
        self.config_sha256
    }

    /// Returns the audit position of the claim's record.
    pub fn audit(&self) -> Checkpoint {
        self.audit
    }
}

/// What a committed config apply produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AppliedRevision {
    base: Revision,
    revision: Revision,
    config_sha256: Sha256Digest,
    audit: Checkpoint,
}

impl AppliedRevision {
    /// Returns the base revision the apply was guarded by.
    pub fn base(&self) -> Revision {
        self.base
    }

    /// Returns the new head revision.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Returns the SHA-256 of the committed config text.
    pub fn config_sha256(&self) -> Sha256Digest {
        self.config_sha256
    }

    /// Returns the audit position of the apply's record.
    pub fn audit(&self) -> Checkpoint {
        self.audit
    }
}

impl Store {
    /// Opens the store at `path`, creating it if the file does not exist.
    ///
    /// A new file is created owner-only (`0600`) whatever the umask, and
    /// SQLite gives its `-wal`, `-shm` and `-journal` files the same mode.
    /// An existing file, or any sidecar present, that grants group or other
    /// users any access is refused, as is a symbolic link as the file
    /// itself; symbolic links in the directory part of `path` are followed.
    /// The directory is canonicalised before SQLite sees the path, so it is
    /// absolute and never read as a URI. The
    /// directory holding the store should itself be private (`0700`): these
    /// checks do not defend against another user who can write there.
    ///
    /// The connection uses write-ahead logging, `synchronous=FULL`, foreign
    /// keys and a [`BUSY_TIMEOUT`](crate::BUSY_TIMEOUT). A fresh file gets
    /// the schema and the genesis audit record in one transaction; two
    /// processes opening one fresh file create them once. Only a truly empty
    /// database counts as fresh: no schema objects and a zero
    /// `application_id` and `user_version`.
    ///
    /// # Errors
    ///
    /// Each of these is returned before anything is written:
    /// [`OpenError::InsecurePermissions`] and [`OpenError::NotRegularFile`]
    /// for the file checks above; [`OpenError::UnsupportedSchema`] or
    /// [`OpenError::UnsupportedAuditEncoding`] when the file records another
    /// schema or audit encoding version; [`OpenError::NotStratumDatabase`]
    /// for a foreign SQLite file. [`OpenError::Io`],
    /// [`OpenError::WalUnavailable`] and [`OpenError::Database`] report
    /// storage failures.
    ///
    /// A version 1 or 2 file is migrated to the current schema; rows
    /// already `cancelled` get `purge_not_before` from their cancellation
    /// time plus [`DEFAULT_REMOVAL_GRACE`](crate::DEFAULT_REMOVAL_GRACE).
    /// Use [`open_with_grace`](Self::open_with_grace) to give the grace the
    /// node is configured with.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, OpenError> {
        Self::open_with_grace(path, crate::DEFAULT_REMOVAL_GRACE)
    }

    /// Opens the store as [`open`](Self::open) does, giving the grace a
    /// migration from version 2 adds to the cancellation time of a row
    /// already `cancelled`: `membership.removal_grace_days` as configured
    /// at migration. The store applies the
    /// [`MIN_PURGE_GRACE`](crate::MIN_PURGE_GRACE) floor. The grace is used
    /// only by that migration; it is recorded in the `store.migrated`
    /// audit record.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open). A grace too large to add to a stored
    /// time is an [`OpenError::Database`], and nothing is migrated.
    pub fn open_with_grace(path: impl AsRef<Path>, grace: Duration) -> Result<Self, OpenError> {
        let path = path.as_ref();
        let secs = grace.max(crate::MIN_PURGE_GRACE).as_secs();
        let migration = schema::Migration {
            cancelled_grace_secs: i64::try_from(secs).map_err(|_| DatabaseError::out_of_range())?,
        };
        Ok(Self {
            conn: schema::open_read_write(path, migration)?,
            path: path.to_path_buf(),
            access: Access::ReadWrite,
            schema: crate::DB_SCHEMA_VERSION,
        })
    }

    /// Opens an existing store read-only, for example a snapshot taken by
    /// [`snapshot_into`](Self::snapshot_into). Every read method works;
    /// every write method fails with a [`DatabaseError`] for which
    /// [`is_read_only`](DatabaseError::is_read_only) is true.
    ///
    /// A version 1 (Step 1) or 2 (Step 2) file is read as it is, not
    /// migrated: [`schema_version`](Self::schema_version) reports 1 or 2.
    /// On a version 1 file the membership reads ([`members`](Self::members),
    /// [`invitations`](Self::invitations)) return nothing, because a Step 1
    /// node has no members. On a version 2 file every membership and
    /// invitation reads as generation 1, and no member is suspended,
    /// removed, archived, purged, measured or over quota.
    ///
    /// The file checks of [`open`](Self::open) apply. A read-only handle
    /// cannot take a snapshot: [`snapshot_into`](Self::snapshot_into) fails
    /// with [`SnapshotError::ReadOnlyStore`].
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open). An empty or missing file is an error
    /// rather than being created.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, OpenError> {
        let path = path.as_ref();
        let (conn, schema) = schema::open_read_only(path)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            access: Access::ReadOnly,
            schema,
        })
    }

    /// Returns the path this handle was opened with.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the schema version of the open file:
    /// [`DB_SCHEMA_VERSION`](crate::DB_SCHEMA_VERSION), or 1 or 2 for a
    /// Step 1 or Step 2 file opened with
    /// [`open_read_only`](Self::open_read_only).
    pub fn schema_version(&self) -> u32 {
        self.schema
    }

    pub(crate) fn write(&mut self) -> Result<Transaction<'_>, DatabaseError> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    // ----- node identity -------------------------------------------------

    /// Returns the recorded node DID, if any.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the stored value is
    /// corrupt.
    pub fn node_did(&self) -> Result<Option<DidNostr>, DatabaseError> {
        db::node_did(&self.conn)
    }

    /// Records `did` as the node DID unless one is already recorded, and
    /// returns whichever DID is now recorded.
    ///
    /// Two processes racing on a fresh volume agree: exactly one call
    /// returns [`NodeDidRecord::Recorded`], and every call returns the same
    /// DID. The first record appends a `node.did_recorded` audit record.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the transaction fails.
    pub fn set_node_did_if_absent(
        &mut self,
        did: DidNostr,
        now: UnixTime,
    ) -> Result<NodeDidRecord, DatabaseError> {
        let tx = self.write()?;
        if let Some(existing) = db::node_did(&tx)? {
            return Ok(NodeDidRecord::AlreadyRecorded(existing));
        }
        tx.execute(
            "INSERT INTO node_identity (id, did, recorded_at) VALUES (1, ?1, ?2)",
            params![did.to_string(), time_to_sql(now)?],
        )?;
        audit::append(
            &tx,
            now,
            Actor::System,
            action::NODE_DID_RECORDED,
            &AuditDetail::from([("did".to_owned(), did.to_string())]),
        )?;
        tx.commit()?;
        Ok(NodeDidRecord::Recorded(did))
    }

    // ----- bootstrap token -----------------------------------------------

    /// Stores the SHA-256 of a bootstrap token, replacing any earlier
    /// unconsumed token. The token itself is never stored.
    ///
    /// Installing the token that is already installed changes nothing and
    /// returns [`TokenInstall::Unchanged`]; otherwise a
    /// `bootstrap.token_installed` audit record is appended (without the
    /// digest).
    ///
    /// # Errors
    ///
    /// [`TokenError::AlreadyBound`] once an administrator is bound,
    /// [`TokenError::TooShort`] for a token under
    /// [`MIN_BOOTSTRAP_TOKEN_LEN`] bytes, [`TokenError::Database`] for
    /// storage failures.
    pub fn install_bootstrap_token(
        &mut self,
        token: &[u8],
        now: UnixTime,
    ) -> Result<TokenInstall, TokenError> {
        if token.len() < MIN_BOOTSTRAP_TOKEN_LEN {
            return Err(TokenError::TooShort);
        }
        let digest = Sha256Digest::of(token);
        let tx = self.write()?;
        if administrator(&tx)?.is_some() {
            return Err(TokenError::AlreadyBound);
        }
        if let Some(stored) = stored_token_digest(&tx)? {
            if bool::from(stored.ct_eq(digest.as_bytes())) {
                return Ok(TokenInstall::Unchanged);
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO bootstrap_token (id, sha256, installed_at) VALUES (1, ?1, ?2)",
            params![&digest.as_bytes()[..], time_to_sql(now)?],
        )?;
        audit::append(
            &tx,
            now,
            Actor::System,
            action::BOOTSTRAP_TOKEN_INSTALLED,
            &AuditDetail::new(),
        )?;
        tx.commit()?;
        Ok(TokenInstall::Installed)
    }

    /// Returns `true` while an unconsumed bootstrap token is installed.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn has_bootstrap_token(&self) -> Result<bool, DatabaseError> {
        Ok(stored_token_digest(&self.conn)?.is_some())
    }

    // ----- administrator -------------------------------------------------

    /// Returns the bound administrator, if any. Bootstrap is open exactly
    /// while this is `None`.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the stored value is
    /// corrupt.
    pub fn administrator(&self) -> Result<Option<Administrator>, DatabaseError> {
        administrator(&self.conn)
    }

    // ----- challenges ----------------------------------------------------

    /// Stores a bootstrap challenge: the exact claim body issued and the
    /// exact initial config text it commits to.
    ///
    /// In one transaction this purges expired challenges, then refuses the
    /// new one if `max_outstanding` unexpired challenges already exist. The
    /// claim body must name the recorded node DID, commit to
    /// `config_text` by SHA-256, expire after `now` and be based on the head
    /// revision. Challenge creation is unauthenticated, so it is not audited:
    /// otherwise any local process could grow the audit log at will.
    ///
    /// # Errors
    ///
    /// One [`ChallengeError`] variant per refusal listed above, plus
    /// [`ChallengeError::AlreadyBound`] and
    /// [`ChallengeError::DuplicateChallenge`].
    pub fn create_challenge(
        &mut self,
        body: &ClaimBody,
        config_text: &str,
        now: UnixTime,
        max_outstanding: usize,
    ) -> Result<(), ChallengeError> {
        if Sha256Digest::of(config_text.as_bytes()) != body.config_sha256() {
            return Err(ChallengeError::ConfigDigestMismatch);
        }
        if now >= body.expires_at() {
            return Err(ChallengeError::AlreadyExpired);
        }
        let tx = self.write()?;
        if administrator(&tx)?.is_some() {
            return Err(ChallengeError::AlreadyBound);
        }
        match db::node_did(&tx)? {
            None => return Err(ChallengeError::NodeDidUnset),
            Some(node) if node != body.node() => return Err(ChallengeError::NodeMismatch),
            Some(_) => {}
        }
        let head = head_revision(&tx)?;
        if body.base_revision() != head {
            return Err(ChallengeError::StaleBase {
                base: body.base_revision(),
                head,
            });
        }
        purge_expired(&tx, now)?;
        if outstanding(&tx, now)? >= max_outstanding {
            return Err(ChallengeError::TooManyOutstanding {
                max: max_outstanding,
            });
        }
        let id = body.nonce();
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM challenge WHERE id = ?1)",
            params![&id.as_bytes()[..]],
            |row| row.get(0),
        )?;
        if exists {
            return Err(ChallengeError::DuplicateChallenge);
        }
        tx.execute(
            "INSERT INTO challenge (id, claimant, claim_body, config_text, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                &id.as_bytes()[..],
                body.claimant().to_string(),
                body.as_bytes(),
                config_text,
                time_to_sql(now)?,
                time_to_sql(body.expires_at())?,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Returns the challenge with this identifier, expired or not, if it is
    /// still stored.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the stored value is
    /// corrupt.
    pub fn challenge(&self, id: ChallengeId) -> Result<Option<Challenge>, DatabaseError> {
        challenge(&self.conn, id)
    }

    /// Returns the number of unexpired challenges at `now`.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn outstanding_challenges(&self, now: UnixTime) -> Result<usize, DatabaseError> {
        outstanding(&self.conn, now)
    }

    /// Deletes every challenge expired at `now` and returns how many were
    /// deleted. Housekeeping only: an expired challenge is refused whether
    /// or not it has been purged.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the transaction fails.
    pub fn purge_expired_challenges(&mut self, now: UnixTime) -> Result<usize, DatabaseError> {
        let tx = self.write()?;
        let count = purge_expired(&tx, now)?;
        tx.commit()?;
        Ok(count)
    }

    /// Expires every challenge, outstanding or not, and appends a
    /// `bootstrap.challenges_expired` audit record with the count. Used
    /// after a restore (E1.16). The replay table is not touched, so a
    /// request recorded before the backup still returns its stored
    /// response and executes nothing.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the transaction fails.
    pub fn expire_all_challenges(
        &mut self,
        now: UnixTime,
        actor: Actor,
    ) -> Result<usize, DatabaseError> {
        let tx = self.write()?;
        let count = tx.execute("DELETE FROM challenge", [])?;
        audit::append(
            &tx,
            now,
            actor,
            action::CHALLENGES_EXPIRED,
            &AuditDetail::from([("count".to_owned(), count.to_string())]),
        )?;
        tx.commit()?;
        Ok(count)
    }

    // ----- claim ---------------------------------------------------------

    /// Binds the administrator and commits config revision 1 (E1.7, E1.8).
    ///
    /// `body` is the claim body as received (its exact bytes), `token` the
    /// bootstrap token presented, and `mutation` the verified request. The
    /// caller has already verified the request signature, URL, method and
    /// payload digest. In one immediate transaction, in this order:
    ///
    /// 1. a seen event ID (or a retried operation ID) returns
    ///    [`Outcome::Replayed`] and executes nothing;
    /// 2. no administrator may be bound;
    /// 3. the token must match the stored digest (constant-time);
    /// 4. the challenge named by the body's nonce must exist, be unexpired
    ///    at [`Mutation::now`] and hold byte-identical claim body bytes;
    /// 5. the signer must be the body's claimant, the body must name the
    ///    recorded node, and its base revision must be the head;
    /// 6. the administrator (the stored claimant) is bound, revision
    ///    `base + 1` is inserted with the stored config text, the token and
    ///    every challenge are deleted, the audit record is appended, and
    ///    `respond` builds the response, which is stored against the event
    ///    ID.
    ///
    /// Nothing committed comes from an unsigned parameter: the
    /// administrator and the config text are read from the stored
    /// challenge. Any failure, including a failed audit insert, rolls back
    /// all of it.
    ///
    /// # Errors
    ///
    /// One [`ClaimError`] variant per refusal above.
    pub fn claim<F>(
        &mut self,
        mutation: &Mutation,
        body: &ClaimBody,
        token: Option<&[u8]>,
        respond: F,
    ) -> Result<Outcome<ClaimReceipt>, ClaimError>
    where
        F: FnOnce(&ClaimReceipt) -> StoredResponse,
    {
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::ADMINISTRATOR_BOUND)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        if administrator(&tx)?.is_some() {
            return Err(ClaimError::AlreadyBound);
        }
        let token = token.ok_or(ClaimError::TokenMissing)?;
        let presented = Sha256Digest::of(token);
        let stored = stored_token_digest(&tx)?.ok_or(ClaimError::TokenRejected)?;
        if !bool::from(stored.ct_eq(presented.as_bytes())) {
            return Err(ClaimError::TokenRejected);
        }
        let challenge = challenge(&tx, body.nonce())?.ok_or(ClaimError::UnknownChallenge)?;
        if challenge.is_expired(mutation.now()) {
            return Err(ClaimError::ChallengeExpired);
        }
        if challenge.claim_body.as_bytes() != body.as_bytes() {
            return Err(ClaimError::BodyMismatch);
        }
        let issued = &challenge.claim_body;
        if issued.claimant() != mutation.actor() {
            return Err(ClaimError::ClaimantMismatch);
        }
        if db::node_did(&tx)? != Some(issued.node()) {
            return Err(ClaimError::NodeMismatch);
        }
        let head = head_revision(&tx)?;
        if issued.base_revision() != head {
            return Err(ClaimError::StaleBase {
                base: issued.base_revision(),
                head,
            });
        }
        let config_sha256 = Sha256Digest::of(challenge.config_text.as_bytes());
        if config_sha256 != issued.config_sha256() {
            return Err(DatabaseError::corrupt("challenge config text").into());
        }
        let revision = head.next().ok_or(DatabaseError::out_of_range())?;
        let administrator = issued.claimant();
        let now = mutation.now();

        insert_revision(
            &tx,
            revision,
            &challenge.config_text,
            config_sha256,
            now,
            administrator,
            mutation.event_id(),
        )?;
        tx.execute(
            "INSERT INTO administrator (id, did, bound_at, revision) VALUES (1, ?1, ?2, ?3)",
            params![
                administrator.to_string(),
                time_to_sql(now)?,
                revision_to_sql(revision)?
            ],
        )?;
        tx.execute("DELETE FROM bootstrap_token", [])?;
        tx.execute("DELETE FROM challenge", [])?;
        let mut detail = mutation_detail(mutation);
        detail.insert("administrator".to_owned(), administrator.to_string());
        detail.insert("challenge".to_owned(), issued.nonce().to_string());
        detail.insert("revision".to_owned(), revision.to_string());
        detail.insert("config_sha256".to_owned(), config_sha256.to_string());
        let audit = audit::append(
            &tx,
            now,
            Actor::Principal(administrator),
            action::ADMINISTRATOR_BOUND,
            &detail,
        )?;
        let receipt = ClaimReceipt {
            administrator,
            revision,
            config_sha256,
            audit,
        };
        let response = respond(&receipt);
        mutation::record(&tx, mutation, action::ADMINISTRATOR_BOUND, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: receipt,
            response,
        })
    }

    // ----- configuration -------------------------------------------------

    /// Returns the head config revision, or revision 0 when none has been
    /// committed.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn head_revision(&self) -> Result<Revision, DatabaseError> {
        head_revision(&self.conn)
    }

    /// Returns the exact config text of `revision`, if it exists.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn config_text(&self, revision: Revision) -> Result<Option<String>, DatabaseError> {
        Ok(self
            .conn
            .prepare_cached("SELECT text FROM config_revision WHERE revision = ?1")?
            .query_row(params![revision_to_sql(revision)?], |row| row.get(0))
            .optional()?)
    }

    /// Commits `text` as a new head revision, guarded by `base_revision`
    /// (E1.4).
    ///
    /// In one immediate transaction: the replay check, then the signer must
    /// be the bound administrator and `base_revision` the head; then
    /// revision `head + 1` is inserted, the `config.applied` audit record
    /// appended and `respond`'s response stored. Two applies racing on one
    /// base produce exactly one new revision; the other gets
    /// [`ApplyError::Stale`]. The caller validates `text` before calling.
    ///
    /// # Errors
    ///
    /// One [`ApplyError`] variant per refusal above; the head is unchanged
    /// on every error.
    pub fn apply_config<F>(
        &mut self,
        mutation: &Mutation,
        base_revision: Revision,
        text: &str,
        respond: F,
    ) -> Result<Outcome<AppliedRevision>, ApplyError>
    where
        F: FnOnce(&AppliedRevision) -> StoredResponse,
    {
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::CONFIG_APPLIED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = administrator(&tx)?.ok_or(ApplyError::NotBound)?;
        if admin.did != mutation.actor() {
            return Err(ApplyError::NotAdministrator);
        }
        let head = head_revision(&tx)?;
        if base_revision != head {
            return Err(ApplyError::Stale {
                base: base_revision,
                head,
            });
        }
        let revision = head.next().ok_or(ApplyError::RevisionOverflow)?;
        let config_sha256 = Sha256Digest::of(text.as_bytes());
        insert_revision(
            &tx,
            revision,
            text,
            config_sha256,
            mutation.now(),
            admin.did,
            mutation.event_id(),
        )?;
        let mut detail = mutation_detail(mutation);
        detail.insert("base_revision".to_owned(), base_revision.to_string());
        detail.insert("revision".to_owned(), revision.to_string());
        detail.insert("config_sha256".to_owned(), config_sha256.to_string());
        // An apply never ends a restore hold. Builds before this rule let an
        // apply end the hold of a restore recorded before Step 5, so one made
        // under a hold says that it did not (see `restore_hold`).
        if restore_state(&tx)?.hold.is_held() {
            detail.insert(RESTORE_HOLD_KEY.to_owned(), RESTORE_HOLD_KEPT.to_owned());
        }
        let audit = audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin.did),
            action::CONFIG_APPLIED,
            &detail,
        )?;
        let applied = AppliedRevision {
            base: base_revision,
            revision,
            config_sha256,
            audit,
        };
        let response = respond(&applied);
        mutation::record(&tx, mutation, action::CONFIG_APPLIED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: applied,
            response,
        })
    }

    /// Returns the active revision marker: the revision the runtime is known
    /// to be running, which may lag the head. `None` until first set.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn active_revision(&self) -> Result<Option<Revision>, DatabaseError> {
        let value: Option<i64> = self.conn.query_row(
            "SELECT active_revision FROM config_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        value.map(revision_from_sql).transpose()
    }

    /// Moves the active revision marker to an existing revision and appends
    /// a `config.activated` audit record. Setting the current value again
    /// changes nothing and appends nothing.
    ///
    /// # Errors
    ///
    /// [`ActivateError::UnknownRevision`] when no such revision exists,
    /// [`ActivateError::Database`] for storage failures.
    pub fn set_active_revision(
        &mut self,
        revision: Revision,
        now: UnixTime,
        actor: Actor,
    ) -> Result<(), ActivateError> {
        let tx = self.write()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM config_revision WHERE revision = ?1)",
            params![revision_to_sql(revision)?],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(ActivateError::UnknownRevision(revision));
        }
        let current: Option<i64> = tx.query_row(
            "SELECT active_revision FROM config_state WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        if current.map(revision_from_sql).transpose()? == Some(revision) {
            return Ok(());
        }
        tx.execute(
            "UPDATE config_state SET active_revision = ?1 WHERE id = 1",
            params![revision_to_sql(revision)?],
        )?;
        audit::append(
            &tx,
            now,
            actor,
            action::CONFIG_ACTIVATED,
            &AuditDetail::from([("revision".to_owned(), revision.to_string())]),
        )?;
        tx.commit()?;
        Ok(())
    }

    // ----- generic operations and replay ---------------------------------

    /// Records an administrator operation whose effect lies outside the
    /// store, such as a backup, so that it is audited and its response is
    /// replayed for a repeat of the request.
    ///
    /// In one immediate transaction: the replay check (a seen event ID, or
    /// the same operation ID from the same signer with the same body digest
    /// and the same `action`, returns the stored response; any other reuse
    /// of the operation ID is [`OperationError::OperationConflict`]), then
    /// the signer must be the bound administrator; then an audit record with
    /// `action` and `detail` is appended (with `event_id` and, when set,
    /// `operation_id` added to the detail, overriding caller keys of those
    /// names) and `respond`'s response stored.
    ///
    /// # External effects
    ///
    /// What this guarantees: the audit record and the stored response
    /// commit together or not at all, and once committed, a repeat of the
    /// request returns that response without calling `respond` or appending
    /// anything.
    ///
    /// What it does not guarantee: anything about the external effect. The
    /// store cannot see it, so the effect and this record are never one
    /// atomic step, and there is a crash window whichever comes first:
    ///
    /// - effect first, then this call: a crash or a failed commit in between
    ///   leaves the effect done with no audit record and no stored response,
    ///   so a retry performs the effect again;
    /// - this call first, then the effect: a crash in between leaves a
    ///   recorded success for an effect that never happened, and a retry
    ///   replays that success without performing it.
    ///
    /// A caller must therefore perform the effect first, make it complete
    /// and durable (synced and published), make it idempotent or
    /// recognisable by the operation ID so a retry after a crash finds or
    /// safely repeats it, and only then call this method; if this call fails
    /// or returns [`Outcome::Replayed`], the caller discards or reconciles
    /// what it produced. Never perform the effect inside `respond`: it runs
    /// before the commit, which can still fail. Artefacts left by a crash
    /// between the effect and this call must be reconciled at restart.
    ///
    /// # Errors
    ///
    /// [`OperationError::InvalidAction`] for a malformed action name or one
    /// the store reserves (see [`action`](crate::action)), and one
    /// [`OperationError`] variant per refusal above.
    pub fn record_operation<F>(
        &mut self,
        mutation: &Mutation,
        action: &str,
        detail: &AuditDetail,
        respond: F,
    ) -> Result<Outcome<Checkpoint>, OperationError>
    where
        F: FnOnce(&Checkpoint) -> StoredResponse,
    {
        validate_caller_action(action)?;
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) = mutation::check(&tx, mutation, action)? {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = administrator(&tx)?.ok_or(OperationError::NotBound)?;
        if admin.did != mutation.actor() {
            return Err(OperationError::NotAdministrator);
        }
        let mut detail = detail.clone();
        detail.extend(mutation_detail(mutation));
        let checkpoint = audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin.did),
            action,
            &detail,
        )?;
        let response = respond(&checkpoint);
        mutation::record(&tx, mutation, action, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: checkpoint,
            response,
        })
    }

    /// Returns the response stored for a seen event ID, if any.
    ///
    /// The mutating methods perform this check themselves inside their
    /// transaction; this read is for callers that want to answer a repeat
    /// before doing expensive validation.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn stored_response(
        &self,
        event_id: EventId,
    ) -> Result<Option<StoredResponse>, DatabaseError> {
        mutation::stored_response(&self.conn, event_id)
    }

    // ----- audit ---------------------------------------------------------

    /// Appends an audit record for an event that is not a mutation, such as
    /// "projection file repaired" or "backup refused: no recipient".
    ///
    /// # Errors
    ///
    /// [`AppendAuditError::InvalidAction`] for a malformed action name or
    /// one the store reserves (see [`action`](crate::action)),
    /// [`AppendAuditError::Database`] for storage failures.
    pub fn append_audit(
        &mut self,
        now: UnixTime,
        actor: Actor,
        action: &str,
        detail: &AuditDetail,
    ) -> Result<Checkpoint, AppendAuditError> {
        validate_caller_action(action)?;
        let tx = self.write()?;
        let checkpoint = audit::append(&tx, now, actor, action, detail)?;
        tx.commit().map_err(DatabaseError::from)?;
        Ok(checkpoint)
    }

    /// Returns the sequence number and hash of the last audit record,
    /// without verifying the chain.
    ///
    /// # Errors
    ///
    /// [`AuditError::Empty`] when there is no record, or
    /// [`AuditError::Database`].
    pub fn audit_checkpoint(&self) -> Result<Checkpoint, AuditError> {
        audit::tail(&self.conn)?.ok_or(AuditError::Empty)
    }

    /// Verifies the whole audit chain and returns its tail checkpoint.
    ///
    /// Detects an edited, removed, inserted or reordered record anywhere
    /// except at the very end: deleting the last records leaves a valid
    /// shorter chain, which only
    /// [`verify_audit_against`](Self::verify_audit_against) with an external
    /// checkpoint detects.
    ///
    /// # Errors
    ///
    /// An [`AuditError`] naming the first inconsistency found.
    pub fn verify_audit(&self) -> Result<Checkpoint, AuditError> {
        audit::verify(&self.conn)
    }

    /// Verifies the whole chain and checks that it extends `checkpoint`:
    /// the record at the checkpoint's sequence number exists and has the
    /// checkpoint's hash.
    ///
    /// # Errors
    ///
    /// [`AuditError::Truncated`] when the chain is shorter than the
    /// checkpoint, [`AuditError::Diverged`] when it holds a different record
    /// there, or any error from [`verify_audit`](Self::verify_audit).
    pub fn verify_audit_against(&self, checkpoint: Checkpoint) -> Result<Checkpoint, AuditError> {
        audit::verify_against(&self.conn, checkpoint)
    }

    /// Returns up to `limit` audit entries starting at sequence number
    /// `from`, in order.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or a record does not decode.
    pub fn audit_entries(&self, from: u64, limit: usize) -> Result<Vec<AuditEntry>, DatabaseError> {
        audit::entries(&self.conn, from, limit)
    }

    // ----- snapshot ------------------------------------------------------

    /// Writes a consistent snapshot of the whole store to `dest` with
    /// `VACUUM INTO`, as one self-contained, owner-only (`0600`) file in
    /// rollback-journal mode.
    ///
    /// `dest` must be a plain file path. A `file:` URI, `:memory:`, an empty
    /// path or one containing a NUL byte is refused, and every other path has
    /// its directory canonicalised (symlinks there are followed), so SQLite
    /// and the filesystem name the same file. The
    /// destination directory must be private: no access at all for group or
    /// other users (mode `0700` or narrower) and owned by this process's
    /// user or root. No SQLite sidecar of `dest` (`-wal`, `-shm`,
    /// `-journal`) may exist.
    ///
    /// The copy is built under a private staging name in the destination
    /// directory, switched to a rollback journal (the result is checked),
    /// checked with `PRAGMA quick_check` and synced through the handle held
    /// since the staging file was created. It is then published with a hard
    /// link, which never replaces an existing file, the staging name is
    /// removed and the directory is synced. Nothing appears at `dest` until
    /// the copy is complete. A crash can leave a
    /// `.stratum-snapshot-<pid>-<hex>.tmp` file in the directory, never a
    /// partial file at `dest`.
    ///
    /// On failure nothing is left at `dest`, and only the staging file and
    /// its SQLite sidecars, which this call created, are removed; files that
    /// were already there, including sidecars of `dest`, are not touched.
    ///
    /// # Errors
    ///
    /// [`SnapshotError::ReadOnlyStore`] on a handle from
    /// [`open_read_only`](Self::open_read_only), before anything is created;
    /// [`SnapshotError::NonUtf8Path`] or [`SnapshotError::InvalidDestination`]
    /// for a path refused above; [`SnapshotError::InsecureDirectory`] for a
    /// directory that grants group or others any access (`0o077`) or that
    /// another user owns; [`SnapshotError::DestinationExists`]
    /// when anything (even an empty file or a dangling symlink) is at `dest`
    /// before or at publication; [`SnapshotError::SidecarExists`] when
    /// `dest-wal`, `dest-shm` or `dest-journal` exists before or at
    /// publication (it is left untouched); [`SnapshotError::JournalMode`],
    /// [`SnapshotError::Io`] or [`SnapshotError::Database`] otherwise.
    pub fn snapshot_into(&self, dest: impl AsRef<Path>) -> Result<(), SnapshotError> {
        if self.access == Access::ReadOnly {
            return Err(SnapshotError::ReadOnlyStore);
        }
        snapshot::write(&self.conn, dest.as_ref())
    }
}

// ----- shared queries (connection or transaction) ------------------------

pub(crate) fn administrator(conn: &Connection) -> Result<Option<Administrator>, DatabaseError> {
    let row: Option<(String, i64)> = conn
        .prepare_cached("SELECT did, bound_at FROM administrator WHERE id = 1")?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    row.map(|(did, bound_at)| {
        Ok(Administrator {
            did: did_from_sql(&did)?,
            bound_at: time_from_sql(bound_at)?,
        })
    })
    .transpose()
}

fn stored_token_digest(conn: &Connection) -> Result<Option<[u8; 32]>, DatabaseError> {
    let row: Option<Vec<u8>> = conn
        .prepare_cached("SELECT sha256 FROM bootstrap_token WHERE id = 1")?
        .query_row([], |row| row.get(0))
        .optional()?;
    row.map(|bytes| bytes32_from_sql(&bytes, "token digest"))
        .transpose()
}

fn head_revision(conn: &Connection) -> Result<Revision, DatabaseError> {
    let value: i64 = conn
        .prepare_cached("SELECT coalesce(max(revision), 0) FROM config_revision")?
        .query_row([], |row| row.get(0))?;
    revision_from_sql(value)
}

fn challenge(conn: &Connection, id: ChallengeId) -> Result<Option<Challenge>, DatabaseError> {
    let row: Option<(Vec<u8>, String, i64, i64)> = conn
        .prepare_cached(
            "SELECT claim_body, config_text, created_at, expires_at FROM challenge WHERE id = ?1",
        )?
        .query_row(params![&id.as_bytes()[..]], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .optional()?;
    let Some((bytes, config_text, created_at, expires_at)) = row else {
        return Ok(None);
    };
    let claim_body = ClaimBody::parse(&bytes).map_err(|_| DatabaseError::corrupt("claim body"))?;
    if claim_body.nonce() != id || time_from_sql(expires_at)? != claim_body.expires_at() {
        return Err(DatabaseError::corrupt("challenge"));
    }
    Ok(Some(Challenge {
        claim_body,
        config_text,
        created_at: time_from_sql(created_at)?,
    }))
}

fn outstanding(conn: &Connection, now: UnixTime) -> Result<usize, DatabaseError> {
    let count: i64 = conn
        .prepare_cached("SELECT count(*) FROM challenge WHERE expires_at > ?1")?
        .query_row(params![time_to_sql(now)?], |row| row.get(0))?;
    usize::try_from(count).map_err(|_| DatabaseError::corrupt("challenge count"))
}

fn purge_expired(conn: &Connection, now: UnixTime) -> Result<usize, DatabaseError> {
    Ok(conn
        .prepare_cached("DELETE FROM challenge WHERE expires_at <= ?1")?
        .execute(params![time_to_sql(now)?])?)
}

fn insert_revision(
    conn: &Connection,
    revision: Revision,
    text: &str,
    sha256: Sha256Digest,
    now: UnixTime,
    actor: DidNostr,
    event_id: EventId,
) -> Result<(), DatabaseError> {
    conn.prepare_cached(
        "INSERT INTO config_revision (revision, text, sha256, created_at, actor, event_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        revision_to_sql(revision)?,
        text,
        &sha256.as_bytes()[..],
        time_to_sql(now)?,
        actor.to_string(),
        &event_id.as_bytes()[..],
    ])?;
    Ok(())
}

/// The detail keys every request-driven record carries.
pub(crate) fn mutation_detail(mutation: &Mutation) -> AuditDetail {
    let mut detail = AuditDetail::from([("event_id".to_owned(), mutation.event_id().to_string())]);
    if let Some(operation_id) = mutation.operation_id() {
        detail.insert("operation_id".to_owned(), operation_id.to_string());
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::Store;

    /// `PRAGMA secure_delete` as `conn` reads it.
    fn secure_delete(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("PRAGMA secure_delete", [], |row| row.get(0))
            .expect("read secure_delete")
    }

    /// The store's read-write connection overwrites deleted content; a
    /// plain connection to the same file, which SQLite opens with its
    /// default, does not, so the setting is the store's own.
    #[test]
    fn the_read_write_connection_overwrites_deleted_content() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("stratum.db");
        let store = Store::open(&path).expect("store");
        assert_eq!(secure_delete(&store.conn), 1, "the store sets it");

        let plain = rusqlite::Connection::open(&path).expect("plain connection");
        assert_eq!(secure_delete(&plain), 0, "SQLite's default is off");
    }
}
