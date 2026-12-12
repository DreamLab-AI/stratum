//! The Step 3a membership lifecycle: suspension, resumption, the
//! administrator's archive, removal, purge and the per-tenant quota.
//!
//! The transitions added, and no others:
//!
//! | From | To | By |
//! |---|---|---|
//! | `provisioned`, `active` | `suspended` | [`Store::suspend_member`] |
//! | `suspended` | the state it remembered | [`Store::resume_member`] |
//! | `suspended` | `removed` | [`Store::remove_member`] |
//! | `removed`, `cancelled` | `reserved`, next generation | [`Store::redeem`] |
//!
//! [`Store::record_archive`] records an archive against the current
//! suspension; [`Store::begin_purge`] and [`Store::finish_purge`] bracket
//! the offline deletion of a removed or cancelled key's pod data; and
//! [`Store::record_measurement`] stores a pod's size and its `over_quota`
//! flag.
//!
//! # Step 3b
//!
//! [`Store::suspend_member`] also adds the `suspension` reason to every key
//! of the member, revokes every current lease of theirs and cancels every
//! `pending` or `running` job (`key.disabled`, `lease.revoked`,
//! `job.cancelled`), in its one transaction. [`Store::resume_member`]
//! removes the `suspension` reason only, enabling a key whose installation
//! is `active` and which holds no other reason; cancelled jobs stay
//! cancelled. [`Store::remove_member`] also marks every key for
//! destruction, revokes anything still current and moves every
//! `pending_consent` or `active` installation to `removed`
//! (`installation.removed`); `withdrawn` installations stay `withdrawn`.
//!
//! # The directory revision
//!
//! The directory revision lives in the controller's memory, not in the
//! store. Every [`Outcome::Fresh`] of [`Store::suspend_member`],
//! [`Store::resume_member`] and [`Store::remove_member`], and every
//! [`QuotaUpdate::Changed`], changes what the gate must see. The caller
//! announces a new revision after the commit; a `respond` closure that must
//! name that revision in its stored response reserves it under the
//! controller's directory lock while the transaction is open.

use std::time::Duration;

use rusqlite::{params, Connection, Transaction};
use stratum_node_core::{DidNostr, EventId, MemberState, RemovalArchive, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{time_to_sql, to_sql_int, DatabaseError};
use crate::error::{MemberError, PurgeError};
use crate::membership::{member, require_administrator, revoke_unredeemed, AdminRefusal, Member};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::store::{mutation_detail, Store};

/// The shortest grace between removal or cancellation and the earliest
/// purge: 120 seconds, which outlasts any signed request made under the old
/// membership (±60 s freshness plus the 60 s upstream deadline).
pub const MIN_PURGE_GRACE: Duration = Duration::from_secs(120);

/// The grace [`Store::open`] gives rows already `cancelled` when it
/// migrates a Step 2 database: 30 days, the default of
/// `membership.removal_grace_days`. A caller that knows the configured
/// value uses [`Store::open_with_grace`].
pub const DEFAULT_REMOVAL_GRACE: Duration = Duration::from_secs(30 * 86_400);

/// Returns `now` plus `grace`, never less than [`MIN_PURGE_GRACE`], or
/// `None` when the result cannot be stored.
pub(crate) fn purge_not_before(now: UnixTime, grace: Duration) -> Option<UnixTime> {
    let secs = grace.max(MIN_PURGE_GRACE).as_secs();
    let at = now.as_secs().checked_add(secs)?;
    i64::try_from(at).ok()?;
    Some(UnixTime::from_secs(at))
}

/// Whether a key's old pod data is on disk, as the caller found it.
///
/// The store never looks at the filesystem. The controller tests the pod
/// data set (the directory `pods/<pk>/` and the sibling files named for the
/// key) and passes the answer, at issue and again at redemption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PodData {
    /// None of the key's pod data exists.
    Absent,
    /// Some of the key's pod data exists, or the caller could not tell.
    Present,
}

/// Whether `remove` requires an archive taken in the current suspension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ArchivePolicy {
    /// An archive for the member's current generation and suspension
    /// number must have been recorded (`require_archive: true`).
    Required,
    /// The administrator removes the member without an archive; the
    /// waiver is stored and audited (`require_archive: false`).
    Waived,
}

/// What [`Store::remove_member`] commits to, decided by the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Removal {
    /// Whether an archive is required.
    pub archive: ArchivePolicy,
    /// `membership.removal_grace_days` as configured now; the store
    /// applies the [`MIN_PURGE_GRACE`] floor.
    pub grace: Duration,
}

/// An administrator's archive as [`Store::record_archive`] records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NewArchive {
    /// The archive's reference: its signed manifest's event ID.
    pub reference: EventId,
    /// The generation the archive was taken for.
    pub generation: u64,
    /// The suspension number the archive was taken in.
    pub suspension: u64,
}

/// An archive recorded against a member's suspension.
///
/// It counts for `remove` only while its generation and suspension number
/// are the member's current ones; resuming discards it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArchiveClaim {
    reference: EventId,
    generation: u64,
    suspension: u64,
    recorded_at: UnixTime,
}

impl ArchiveClaim {
    /// The constructor for a stored row.
    pub(crate) fn from_stored(
        reference: EventId,
        generation: u64,
        suspension: u64,
        recorded_at: UnixTime,
    ) -> Self {
        Self {
            reference,
            generation,
            suspension,
            recorded_at,
        }
    }

    /// Returns the archive's reference: its signed manifest's event ID.
    pub fn reference(&self) -> EventId {
        self.reference
    }

    /// Returns the generation the archive was taken for.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the suspension number the archive was taken in.
    pub fn suspension(&self) -> u64 {
        self.suspension
    }

    /// Returns when the archive was recorded.
    pub fn recorded_at(&self) -> UnixTime {
        self.recorded_at
    }
}

/// What a removal relied on: the archive taken in the last suspension, or
/// the administrator's waiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RemovalBasis {
    /// The archive with this reference.
    Archive(EventId),
    /// No archive; the administrator named here waived it.
    Waived {
        /// The administrator who removed the member without an archive.
        by: DidNostr,
    },
}

impl RemovalBasis {
    /// Returns the wire form: the archive reference or `"waived"`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::{EventId, RemovalArchive};
    /// use stratum_store::RemovalBasis;
    ///
    /// let id = EventId::from_bytes([3; 32]);
    /// assert_eq!(RemovalBasis::Archive(id).to_wire(), RemovalArchive::Archive(id));
    /// ```
    pub fn to_wire(self) -> RemovalArchive {
        match self {
            Self::Archive(reference) => RemovalArchive::Archive(reference),
            Self::Waived { .. } => RemovalArchive::Waived,
        }
    }
}

/// How far the purge of a removed or cancelled key has gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PurgeProgress {
    /// No purge has begun in this generation.
    NotStarted,
    /// `purge.begun` was recorded and `purge.done` was not: a purge was
    /// interrupted and must be finished.
    Begun {
        /// When the purge began.
        at: UnixTime,
    },
    /// The pod data was deleted.
    Done {
        /// When the purge began.
        begun_at: UnixTime,
        /// When it finished.
        done_at: UnixTime,
    },
}

/// What a removed or cancelled key's pod data is purged on the strength of,
/// printed by `purge` before it deletes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PurgeBasis {
    /// The member was removed after this archive was taken.
    Archive(EventId),
    /// The member was removed without an archive, by this administrator.
    Waived {
        /// The administrator who waived the archive.
        by: DidNostr,
    },
    /// The membership was cancelled while `reserved`; no archive applies.
    Cancelled,
}

/// The licence to delete one key's pod data, from [`Store::begin_purge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PurgeTicket {
    did: DidNostr,
    generation: u64,
    basis: PurgeBasis,
}

impl PurgeTicket {
    /// Returns the key whose pod data may be deleted.
    pub fn did(&self) -> DidNostr {
        self.did
    }

    /// Returns the generation being purged, which
    /// [`Store::finish_purge`] must be given.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns what the purge rests on, to print before deleting.
    pub fn basis(&self) -> PurgeBasis {
        self.basis
    }
}

/// The result of [`Store::begin_purge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PurgeStart {
    /// `purge.begun` was appended now.
    Begun(PurgeTicket),
    /// An earlier purge began and did not finish; nothing was appended.
    /// Delete what remains and call [`Store::finish_purge`].
    Resumed(PurgeTicket),
}

impl PurgeStart {
    /// Returns the ticket, begun or resumed.
    pub fn ticket(&self) -> PurgeTicket {
        match self {
            Self::Begun(ticket) | Self::Resumed(ticket) => *ticket,
        }
    }
}

/// A completed measurement of one pod's size.
///
/// A walk that failed part way is not a measurement: the caller records
/// nothing for it, so it changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Measurement {
    generation: u64,
    pod_bytes: u64,
    measured_at: UnixTime,
    duration: Duration,
}

impl Measurement {
    /// Describes a completed walk: the member generation it was taken for,
    /// the sum of the regular files' lengths, when it completed and how
    /// long it took. The duration is kept to the millisecond.
    pub fn new(generation: u64, pod_bytes: u64, measured_at: UnixTime, duration: Duration) -> Self {
        Self {
            generation,
            pod_bytes,
            measured_at,
            duration,
        }
    }

    /// Returns the generation the measurement was taken for.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the pod's size in bytes.
    pub fn pod_bytes(&self) -> u64 {
        self.pod_bytes
    }

    /// Returns when the walk completed.
    pub fn measured_at(&self) -> UnixTime {
        self.measured_at
    }

    /// Returns how long the walk took.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The constructor for a stored row; the duration is whole
    /// milliseconds.
    pub(crate) fn from_stored(
        generation: u64,
        pod_bytes: u64,
        measured_at: UnixTime,
        millis: u64,
    ) -> Self {
        Self::new(
            generation,
            pod_bytes,
            measured_at,
            Duration::from_millis(millis),
        )
    }
}

/// Whether a measured pod is over its quota, as the caller decided it
/// (`Config::is_over_quota` in `stratum-node-config`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum QuotaState {
    /// At or under the limit, or the limit is zero.
    Within,
    /// Strictly over a non-zero limit.
    Over,
}

/// The result of [`Store::record_measurement`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum QuotaUpdate {
    /// The measurement was stored and `over_quota` changed; a
    /// `member.quota_changed` record was appended. Announce a directory
    /// revision.
    Changed(Member),
    /// The measurement was stored; `over_quota` kept its value.
    Unchanged(Member),
    /// The measurement was for another generation, or older than the one
    /// stored; nothing was written.
    Stale(Member),
}

/// Reads the member, binds the operation ID to its generation and runs the
/// replay check, inside the caller's transaction.
///
/// Returns `Ok(Err(stored))` for a replay, which the caller commits and
/// returns, or the bound mutation and the member, if one exists.
pub(crate) fn check_member_operation(
    tx: &Connection,
    mutation: &Mutation,
    did: DidNostr,
    action: &str,
) -> Result<Result<(Mutation, Option<Member>), StoredResponse>, MemberError> {
    let current = member(tx, did)?;
    let bound = mutation.bound_to_member(did, current.as_ref().map(Member::generation));
    Ok(match mutation::check(tx, &bound, action)? {
        ReplayCheck::Replayed(stored) => Err(stored),
        ReplayCheck::Fresh => Ok((bound, current)),
    })
}

impl Store {
    /// Returns the response stored for a member operation that was already
    /// committed, without writing anything: the read-only form of the
    /// replay check every member operation makes first.
    ///
    /// `action` is the audit action of the operation
    /// ([`action::MEMBER_ARCHIVED`], [`action::MEMBER_SUSPENDED`] and so
    /// on). The lookup binds the operation ID exactly as the operation does:
    /// to the action, the member, the member's current generation and the
    /// request digest. It answers a seen event ID, and a re-signed resend
    /// of the same request.
    ///
    /// A route that does expensive or disruptive work before it calls the
    /// store calls this first, and answers a resend before repeating the
    /// work or testing preconditions that may since have changed. The
    /// archive route is the case: look up, then test that the member is
    /// suspended and enforced and that no backup or archive runs, then pause
    /// writes, archive, and call [`record_archive`](Self::record_archive),
    /// whose own replay check still decides a race with a concurrent resend.
    ///
    /// # Errors
    ///
    /// [`MemberError::OperationConflict`] when the operation ID was used by
    /// a different request (another action, member, generation, body or
    /// signer), and [`MemberError::Database`].
    pub fn member_operation_response(
        &self,
        mutation: &Mutation,
        did: DidNostr,
        action: &str,
    ) -> Result<Option<StoredResponse>, MemberError> {
        let current = self.member(did)?;
        let bound = mutation.bound_to_member(did, current.as_ref().map(Member::generation));
        Ok(mutation::peek(&self.conn, &bound, action)?)
    }

    /// Suspends a `provisioned` or `active` member (E3a.1).
    ///
    /// In one immediate transaction: the replay check (the operation ID is
    /// bound to this action, the member, its generation and the request
    /// digest), the administrator check, then the member must be
    /// `provisioned` or `active`. It becomes `suspended`, remembering the
    /// state it had; its suspension number rises by one; a
    /// `member.suspended` audit record (actor, target, generation,
    /// suspension number, prior state, event and operation ID) is appended
    /// and `respond`'s response is stored. See the module documentation for
    /// the directory revision.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// from any other state, [`MemberError::NotBound`],
    /// [`MemberError::NotAdministrator`],
    /// [`MemberError::OperationConflict`] and [`MemberError::Database`].
    pub fn suspend_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (bound, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_SUSPENDED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let admin = require_administrator(&tx, &bound).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if !matches!(
            current.state(),
            MemberState::Provisioned | MemberState::Active
        ) {
            return Err(MemberError::InvalidTransition {
                from: current.state(),
            });
        }
        let suspension = current
            .suspension()
            .checked_add(1)
            .ok_or_else(DatabaseError::out_of_range)?;
        tx.execute(
            "UPDATE member SET state = 'suspended', suspended_from = state, suspended_at = ?2, \
             suspension = ?3 WHERE did = ?1 AND state IN ('provisioned', 'active')",
            params![
                did.to_string(),
                time_to_sql(bound.now())?,
                to_sql_int(suspension)?
            ],
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(&bound, &updated);
        detail.insert("from".to_owned(), current.state().to_string());
        detail.insert("outcome".to_owned(), "suspended".to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::MEMBER_SUSPENDED,
            &detail,
        )?;
        crate::app_key::suspend_member_keys(
            &tx,
            Actor::Principal(admin),
            did,
            current.generation(),
            mutation
                .operation_id()
                .map(stratum_node_core::OperationId::as_str),
            bound.now(),
        )?;
        // Step 3b: every live lease of the member revoked and every
        // pending job cancelled, in this transaction ("Suspension, the
        // steps it gains").
        let mut cause = mutation_detail(&bound);
        cause.insert("cause".to_owned(), "suspension".to_owned());
        crate::lease::revoke_and_cancel(
            &tx,
            crate::lease::Scope::Owner(did),
            Actor::Principal(admin),
            &cause,
            bound.now(),
        )?;
        let response = respond(&updated);
        mutation::record(&tx, &bound, action::MEMBER_SUSPENDED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Resumes a suspended member to the state it had, `provisioned` or
    /// `active` (E3a.7).
    ///
    /// In one immediate transaction: the replay check, the administrator
    /// check, then the member must be `suspended`. It returns to its
    /// remembered state; any archive claim is discarded, because the
    /// member may write afterwards; a `member.resumed` audit record
    /// (with the discarded archive, if any) is appended and `respond`'s
    /// response stored. The suspension number is kept, so a later
    /// suspension gets the next number.
    ///
    /// For a member who returns to `active`, each calendar schedule they
    /// hold (Step 4f) is brought up to the request's time in the same
    /// transaction: the occurrences that fell during the suspension are
    /// counted in one `schedule.missed` record (reason `suspended`) and the
    /// cursor is left so that the scheduler's next pass makes at most one
    /// job, for the latest of them, where the installation's policy allows
    /// it.
    ///
    /// # Errors
    ///
    /// As for [`suspend_member`](Self::suspend_member);
    /// [`MemberError::InvalidTransition`] for any state but `suspended`.
    pub fn resume_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (bound, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_RESUMED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let admin = require_administrator(&tx, &bound).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if current.state() != MemberState::Suspended {
            return Err(MemberError::InvalidTransition {
                from: current.state(),
            });
        }
        tx.execute(
            "UPDATE member SET state = suspended_from, suspended_from = NULL, suspended_at = NULL, \
             archive_event = NULL, archive_generation = NULL, archive_suspension = NULL, \
             archive_recorded_at = NULL WHERE did = ?1 AND state = 'suspended'",
            params![did.to_string()],
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(&bound, &updated);
        if let Some(claim) = current.archive() {
            detail.insert("archive_discarded".to_owned(), claim.reference().to_hex());
        }
        detail.insert("outcome".to_owned(), updated.state().to_string());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::MEMBER_RESUMED,
            &detail,
        )?;
        crate::app_key::resume_member_keys(
            &tx,
            Actor::Principal(admin),
            did,
            current.generation(),
            mutation
                .operation_id()
                .map(stratum_node_core::OperationId::as_str),
            bound.now(),
        )?;
        if updated.state() == MemberState::Active {
            crate::schedule::after_owner_resumed(&tx, did, current.generation(), bound.now())?;
        }
        let response = respond(&updated);
        mutation::record(&tx, &bound, action::MEMBER_RESUMED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Records an administrator's archive of a suspended member (E3a.16).
    ///
    /// The controller takes the archive first, under the write pause, and
    /// records it here. In one immediate transaction: the replay check, the
    /// administrator check, then the member must be `suspended` and the
    /// archive's generation and suspension number must be the member's
    /// current ones. The claim replaces any earlier one in the same
    /// suspension; a `member.archived` audit record (with the reference) is
    /// appended and `respond`'s response stored. The member's live memory
    /// grants are revoked in the same transaction (Step 4e), and a later
    /// resume does not bring them back. Whether the suspension is
    /// enforced, and that no backup or other archive runs, are the
    /// controller's checks.
    ///
    /// # Errors
    ///
    /// As for [`suspend_member`](Self::suspend_member);
    /// [`MemberError::InvalidTransition`] for any state but `suspended`, and
    /// [`MemberError::ArchiveMismatch`] for an archive of another
    /// generation or suspension.
    pub fn record_archive<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        archive: &NewArchive,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (bound, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_ARCHIVED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let admin = require_administrator(&tx, &bound).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if current.state() != MemberState::Suspended {
            return Err(MemberError::InvalidTransition {
                from: current.state(),
            });
        }
        if archive.generation != current.generation() || archive.suspension != current.suspension()
        {
            return Err(MemberError::ArchiveMismatch {
                generation: archive.generation,
                suspension: archive.suspension,
            });
        }
        tx.execute(
            "UPDATE member SET archive_event = ?2, archive_generation = ?3, archive_suspension = ?4, \
             archive_recorded_at = ?5 WHERE did = ?1 AND state = 'suspended'",
            params![
                did.to_string(),
                &archive.reference.as_bytes()[..],
                to_sql_int(archive.generation)?,
                to_sql_int(archive.suspension)?,
                time_to_sql(bound.now())?,
            ],
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(&bound, &updated);
        detail.insert("archive".to_owned(), archive.reference.to_hex());
        detail.insert("outcome".to_owned(), "archived".to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::MEMBER_ARCHIVED,
            &detail,
        )?;
        // Step 4e: an archived member's memory grants are revoked here,
        // not left for the removal that normally follows.
        let mut cause = mutation_detail(&bound);
        cause.insert("cause".to_owned(), "archive".to_owned());
        crate::memory::revoke_member_grants(&tx, did, admin, &cause, bound.now())?;
        let response = respond(&updated);
        mutation::record(&tx, &bound, action::MEMBER_ARCHIVED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Removes a suspended member (E3a.17).
    ///
    /// In one immediate transaction: the replay check, the administrator
    /// check, then the member must be `suspended`. With
    /// [`ArchivePolicy::Required`] an archive claim for the current
    /// generation and suspension number must exist, and it is stored as the
    /// removal's basis; with [`ArchivePolicy::Waived`] the administrator is
    /// stored as having waived it. The member becomes `removed`, freeing
    /// its slot; `purge_not_before` is set to now plus `removal.grace`,
    /// never less than [`MIN_PURGE_GRACE`]; every unredeemed invitation for
    /// the key is revoked; a `member.removed` audit record (basis, earliest
    /// purge, revoked invitations) is appended and `respond`'s response
    /// stored. The member's live memory grants are revoked (Step 4e). The
    /// pod data is untouched.
    ///
    /// # Errors
    ///
    /// As for [`suspend_member`](Self::suspend_member);
    /// [`MemberError::InvalidTransition`] for any state but `suspended`,
    /// [`MemberError::ArchiveRequired`] and
    /// [`MemberError::GraceOutOfRange`].
    pub fn remove_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        removal: &Removal,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (bound, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_REMOVED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let admin = require_administrator(&tx, &bound).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if current.state() != MemberState::Suspended {
            return Err(MemberError::InvalidTransition {
                from: current.state(),
            });
        }
        let basis = match removal.archive {
            ArchivePolicy::Required => match current.archive() {
                Some(claim)
                    if claim.generation() == current.generation()
                        && claim.suspension() == current.suspension() =>
                {
                    RemovalBasis::Archive(claim.reference())
                }
                _ => return Err(MemberError::ArchiveRequired),
            },
            ArchivePolicy::Waived => RemovalBasis::Waived { by: admin },
        };
        let not_before =
            purge_not_before(bound.now(), removal.grace).ok_or(MemberError::GraceOutOfRange)?;
        let (archive, waived_by) = match basis {
            RemovalBasis::Archive(reference) => (Some(reference.as_bytes().to_vec()), None),
            RemovalBasis::Waived { by } => (None, Some(by.to_string())),
        };
        tx.execute(
            "UPDATE member SET state = 'removed', suspended_from = NULL, suspended_at = NULL, \
             removed_at = ?2, purge_not_before = ?3, removal_archive = ?4, removal_waived_by = ?5 \
             WHERE did = ?1 AND state = 'suspended'",
            params![
                did.to_string(),
                time_to_sql(bound.now())?,
                time_to_sql(not_before)?,
                archive,
                waived_by,
            ],
        )?;
        let revoked = revoke_unredeemed(&tx, did, bound.now())?;
        crate::app_key::mark_member_keys_destroy_pending(&tx, did, current.generation())?;
        // Step 3b: any lease still current is revoked and its job
        // cancelled (suspension already did this), and every
        // `pending_consent` or `active` installation becomes `removed`.
        let mut cause = mutation_detail(&bound);
        cause.insert("cause".to_owned(), "removal".to_owned());
        crate::lease::revoke_and_cancel(
            &tx,
            crate::lease::Scope::Owner(did),
            Actor::Principal(admin),
            &cause,
            bound.now(),
        )?;
        crate::installation::remove_member_installations(
            &tx,
            did,
            current.generation(),
            Actor::Principal(admin),
            &cause,
            bound.now(),
        )?;
        // Step 4e: a key that returns later inherits no memory grant.
        crate::memory::revoke_member_grants(&tx, did, admin, &cause, bound.now())?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(&bound, &updated);
        match basis {
            RemovalBasis::Archive(reference) => {
                detail.insert("archive".to_owned(), reference.to_hex());
            }
            RemovalBasis::Waived { by } => {
                detail.insert("archive".to_owned(), "waived".to_owned());
                detail.insert("waived_by".to_owned(), by.to_string());
            }
        }
        detail.insert(
            "purge_not_before".to_owned(),
            not_before.as_secs().to_string(),
        );
        detail.insert("invitations_revoked".to_owned(), join_ids(&revoked));
        detail.insert("outcome".to_owned(), "removed".to_owned());
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::MEMBER_REMOVED,
            &detail,
        )?;
        let response = respond(&updated);
        mutation::record(&tx, &bound, action::MEMBER_REMOVED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Begins, or resumes, the purge of a removed or cancelled key's pod
    /// data (E3a.18). Call it before deleting anything.
    ///
    /// In one immediate transaction the store checks that the key is
    /// `removed` or `cancelled`, that `now` is at or after its
    /// `purge_not_before`, and that `now` is not earlier than the last
    /// audit record. If a purge of this generation began and did not
    /// finish, it returns [`PurgeStart::Resumed`] and appends nothing.
    /// Otherwise it records the start and appends `purge.begun` (actor,
    /// target, generation, basis) and returns [`PurgeStart::Begun`]. A
    /// purge that already finished may be begun again; it then deletes
    /// whatever remains, which should be nothing.
    ///
    /// # Errors
    ///
    /// [`PurgeError::UnknownMember`], [`PurgeError::NotPurgeable`],
    /// [`PurgeError::GraceNotElapsed`], [`PurgeError::ClockBehindAudit`] and
    /// [`PurgeError::Database`].
    pub fn begin_purge(
        &mut self,
        did: DidNostr,
        now: UnixTime,
        actor: Actor,
    ) -> Result<PurgeStart, PurgeError> {
        let tx = self.write()?;
        let current = purgeable(&tx, did, now)?;
        let ticket = PurgeTicket {
            did,
            generation: current.generation(),
            basis: purge_basis(&current)?,
        };
        if let PurgeProgress::Begun { .. } = current.purge() {
            tx.commit()?;
            return Ok(PurgeStart::Resumed(ticket));
        }
        tx.execute(
            "UPDATE member SET purge_begun_at = ?2, purged_at = NULL \
             WHERE did = ?1 AND state IN ('removed', 'cancelled')",
            params![did.to_string(), time_to_sql(now)?],
        )?;
        let mut detail = purge_detail(&current);
        detail.insert("outcome".to_owned(), "begun".to_owned());
        audit::append(&tx, now, actor, action::PURGE_BEGUN, &detail)?;
        tx.commit()?;
        Ok(PurgeStart::Begun(ticket))
    }

    /// Records that a begun purge deleted the key's pod data and synced the
    /// directory (E3a.18): appends `purge.done` and returns the member.
    ///
    /// `generation` must be the [`PurgeTicket::generation`] the purge was
    /// begun with. The grace and clock checks of
    /// [`begin_purge`](Self::begin_purge) are made again. Calling it again
    /// after it succeeded returns the member and appends no `purge.done`.
    ///
    /// In the same transaction, on the first call and on every later one,
    /// each workspace slot `reserved` for or `assigned` to the key in this
    /// generation becomes `wipe_pending`, with `workspace.wipe_pending`
    /// (the purge's actor) appended: the workspace outlives the pod data
    /// until the administrator wipes it, and the key is not admitted again
    /// before that. A `reserved` slot goes too, since a crash between the
    /// reservation and the marker may have left a marker on it. A slot the
    /// administrator already released ([`Store::release_workspace`]) is
    /// `wipe_pending` or free by then and is not moved again, so a purge
    /// after a release writes no slot record and takes no slot that has
    /// since gone to another owner.
    ///
    /// # Errors
    ///
    /// [`PurgeError::NotBegun`], [`PurgeError::GenerationMismatch`] and the
    /// errors of [`begin_purge`](Self::begin_purge).
    pub fn finish_purge(
        &mut self,
        did: DidNostr,
        generation: u64,
        now: UnixTime,
        actor: Actor,
    ) -> Result<Member, PurgeError> {
        let tx = self.write()?;
        let current = purgeable(&tx, did, now)?;
        if current.generation() != generation {
            return Err(PurgeError::GenerationMismatch);
        }
        match current.purge() {
            PurgeProgress::NotStarted => return Err(PurgeError::NotBegun),
            PurgeProgress::Done { .. } => {
                crate::slot::mark_wipe_pending(&tx, did, generation, actor, now)?;
                tx.commit()?;
                return Ok(current);
            }
            PurgeProgress::Begun { .. } => {}
        }
        tx.execute(
            "UPDATE member SET purged_at = ?2 \
             WHERE did = ?1 AND purge_begun_at IS NOT NULL AND purged_at IS NULL",
            params![did.to_string(), time_to_sql(now)?],
        )?;
        let mut detail = purge_detail(&current);
        detail.insert("outcome".to_owned(), "done".to_owned());
        audit::append(&tx, now, actor, action::PURGE_DONE, &detail)?;
        crate::slot::mark_wipe_pending(&tx, did, generation, actor, now)?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        tx.commit()?;
        Ok(updated)
    }

    /// Stores a completed measurement of a member's pod and its
    /// `over_quota` flag (E3a.21).
    ///
    /// In one immediate transaction: a measurement for another generation
    /// than the member's, or one completed earlier than the stored one, is
    /// [`QuotaUpdate::Stale`] and writes nothing. Otherwise the size, time,
    /// duration and generation are stored and `over_quota` is set from
    /// `quota` (a size of 2^63 bytes or more is stored as 2^63 − 1, and the
    /// audit record below keeps the measured size); when the flag changes, a `member.quota_changed` audit record
    /// (actor `system`, target, generation, flag, size) is appended and the
    /// result is [`QuotaUpdate::Changed`]: announce a directory revision.
    /// Not audited when the flag is unchanged, so periodic measuring does
    /// not grow the log.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`] and [`MemberError::Database`].
    pub fn record_measurement(
        &mut self,
        did: DidNostr,
        measurement: &Measurement,
        quota: QuotaState,
    ) -> Result<QuotaUpdate, MemberError> {
        let tx = self.write()?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        let older = current
            .measurement()
            .is_some_and(|stored| measurement.measured_at < stored.measured_at());
        if measurement.generation != current.generation() || older {
            tx.commit()?;
            return Ok(QuotaUpdate::Stale(current));
        }
        let over = quota == QuotaState::Over;
        let millis = i64::try_from(measurement.duration.as_millis()).unwrap_or(i64::MAX);
        // The column is a signed 64-bit integer; a larger size is stored
        // as its largest value, so the flag still lands. The audit record
        // keeps the measured size.
        let pod_bytes = i64::try_from(measurement.pod_bytes).unwrap_or(i64::MAX);
        tx.execute(
            "UPDATE member SET over_quota = ?2, pod_bytes = ?3, measured_at = ?4, \
             measurement_ms = ?5, measured_generation = ?6 WHERE did = ?1 AND generation = ?6",
            params![
                did.to_string(),
                over,
                pod_bytes,
                time_to_sql(measurement.measured_at)?,
                millis,
                to_sql_int(measurement.generation)?,
            ],
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        if updated.over_quota() == current.over_quota() {
            tx.commit()?;
            return Ok(QuotaUpdate::Unchanged(updated));
        }
        let mut detail = AuditDetail::new();
        detail.insert("target".to_owned(), did.to_string());
        detail.insert("generation".to_owned(), updated.generation().to_string());
        detail.insert("pod_bytes".to_owned(), measurement.pod_bytes.to_string());
        detail.insert(
            "outcome".to_owned(),
            if over { "over_quota" } else { "within_quota" }.to_owned(),
        );
        audit::append(
            &tx,
            measurement.measured_at.max(audit_floor(&tx)?),
            Actor::System,
            action::MEMBER_QUOTA_CHANGED,
            &detail,
        )?;
        tx.commit()?;
        Ok(QuotaUpdate::Changed(updated))
    }
}

/// The audit detail every member operation starts from: event ID,
/// operation ID, target, generation and suspension number.
pub(crate) fn member_detail(mutation: &Mutation, member: &Member) -> AuditDetail {
    let mut detail = mutation_detail(mutation);
    detail.insert("target".to_owned(), member.did().to_string());
    detail.insert("generation".to_owned(), member.generation().to_string());
    detail.insert("suspension".to_owned(), member.suspension().to_string());
    detail
}

/// The audit detail of a purge record.
fn purge_detail(member: &Member) -> AuditDetail {
    let mut detail = AuditDetail::new();
    detail.insert("target".to_owned(), member.did().to_string());
    detail.insert("generation".to_owned(), member.generation().to_string());
    detail.insert("from".to_owned(), member.state().to_string());
    match member.removal() {
        Some(RemovalBasis::Archive(reference)) => {
            detail.insert("archive".to_owned(), reference.to_hex());
        }
        Some(RemovalBasis::Waived { by }) => {
            detail.insert("archive".to_owned(), "waived".to_owned());
            detail.insert("waived_by".to_owned(), by.to_string());
        }
        None => {}
    }
    detail
}

/// Loads a member and checks that its pod data may be purged at `now`.
fn purgeable(tx: &Transaction<'_>, did: DidNostr, now: UnixTime) -> Result<Member, PurgeError> {
    let current = member(tx, did)?.ok_or(PurgeError::UnknownMember)?;
    if !matches!(
        current.state(),
        MemberState::Removed | MemberState::Cancelled
    ) {
        return Err(PurgeError::NotPurgeable {
            state: current.state(),
        });
    }
    let not_before = current
        .purge_not_before()
        .ok_or(DatabaseError::corrupt("purge_not_before"))?;
    if now < not_before {
        return Err(PurgeError::GraceNotElapsed { not_before });
    }
    if let Some(latest) = audit::latest_time(tx)? {
        if now < latest {
            return Err(PurgeError::ClockBehindAudit { latest });
        }
    }
    Ok(current)
}

/// What a purge of `member` rests on.
fn purge_basis(member: &Member) -> Result<PurgeBasis, DatabaseError> {
    match (member.state(), member.removal()) {
        (MemberState::Removed, Some(RemovalBasis::Archive(reference))) => {
            Ok(PurgeBasis::Archive(reference))
        }
        (MemberState::Removed, Some(RemovalBasis::Waived { by })) => Ok(PurgeBasis::Waived { by }),
        (MemberState::Cancelled, None) => Ok(PurgeBasis::Cancelled),
        _ => Err(DatabaseError::corrupt("removal basis")),
    }
}

/// The latest audit time, or zero; audit times never decrease, so a record
/// is stamped no earlier than this.
fn audit_floor(conn: &Connection) -> Result<UnixTime, DatabaseError> {
    Ok(audit::latest_time(conn)?.unwrap_or(UnixTime::from_secs(0)))
}

/// Comma-separated invitation identifiers, for an audit detail.
fn join_ids(ids: &[stratum_node_core::InvitationId]) -> String {
    ids.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// Reads one optional `BLOB` of 32 bytes as an event ID.
pub(crate) fn event_id_from_sql(bytes: Option<Vec<u8>>) -> Result<Option<EventId>, DatabaseError> {
    bytes
        .map(|bytes| {
            <[u8; 32]>::try_from(bytes.as_slice())
                .map(EventId::from_bytes)
                .map_err(|_| DatabaseError::corrupt("event id"))
        })
        .transpose()
}
