//! Invitations and memberships: issuing and revoking invitations,
//! redemption as one transaction, and the Step 2 member transitions.
//!
//! The transitions defined here:
//!
//! | From | To | By |
//! |---|---|---|
//! | (none) | `reserved`, generation 1 | [`Store::redeem`], consuming an invitation |
//! | `removed`, `cancelled` | `reserved`, next generation | [`Store::redeem`], when no pod data remains |
//! | `reserved` | `provisioned` | [`Store::mark_provisioned`] (the reconciler) or [`Store::repair_member`] |
//! | `provisioned` | `active` | [`Store::confirm_member`] (the owner) |
//! | `reserved` | `cancelled` | [`Store::cancel_member`] (the administrator) |
//!
//! Suspension, resumption and removal are in the lifecycle operations
//! ([`Store::suspend_member`] and its neighbours).
//!
//! A member row is keyed by its DID, so an identity holds at most one
//! membership, whatever its state. A returning key reuses its row under the
//! next generation; an invitation records the generation it admits, and
//! removal and cancellation revoke every unredeemed invitation for the key,
//! so nothing issued for one generation acts on another.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{DidNostr, InvitationId, MemberState, OperationId, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{
    did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int, DatabaseError,
};
use crate::error::{InvitationError, MemberError, RedeemError};
use crate::lifecycle::{
    check_member_operation, event_id_from_sql, member_detail, purge_not_before, ArchiveClaim,
    Measurement, PodData, PurgeProgress, RemovalBasis,
};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::slot::{self, WorkspaceEvidence};
use crate::store::{administrator, mutation_detail, Store};

/// The longest last-failure text kept for a member, in bytes; longer text is
/// cut at a character boundary.
pub const MAX_LAST_ERROR_LEN: usize = 512;

/// The states an invitation is reported in.
///
/// `issued`, `redeemed` and `revoked` are stored; `expired` is an issued
/// invitation whose expiry has passed, derived when it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InvitationState {
    /// Issued and redeemable until it expires.
    Issued,
    /// Consumed by a redemption.
    Redeemed,
    /// Issued, and its expiry has passed.
    Expired,
    /// Revoked by the administrator while it was issued.
    Revoked,
}

impl InvitationState {
    /// The wire name: `issued`, `redeemed`, `expired` or `revoked`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issued => "issued",
            Self::Redeemed => "redeemed",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
        }
    }
}

impl fmt::Display for InvitationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the `invitation.state` column holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StoredInvitationState {
    Issued,
    Redeemed,
    Revoked,
}

impl StoredInvitationState {
    #[cfg(test)]
    fn as_str(self) -> &'static str {
        match self {
            Self::Issued => "issued",
            Self::Redeemed => "redeemed",
            Self::Revoked => "revoked",
        }
    }

    fn parse(text: &str) -> Result<Self, DatabaseError> {
        match text {
            "issued" => Ok(Self::Issued),
            "redeemed" => Ok(Self::Redeemed),
            "revoked" => Ok(Self::Revoked),
            _ => Err(DatabaseError::corrupt("invitation state")),
        }
    }
}

/// One invitation as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    id: InvitationId,
    subject: DidNostr,
    issuer: DidNostr,
    stored: StoredInvitationState,
    issued_at: UnixTime,
    expires_at: UnixTime,
    generation: u64,
}

impl Invitation {
    /// Returns the generation of the subject's membership this invitation
    /// admits: 1 for a key that was never a member, and one more than the
    /// current generation for a `removed` or `cancelled` key. A redemption
    /// is refused unless it would create exactly this generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the invitation identifier.
    pub fn id(&self) -> InvitationId {
        self.id
    }

    /// Returns the one identity that may redeem it.
    pub fn subject(&self) -> DidNostr {
        self.subject
    }

    /// Returns the administrator who issued it.
    pub fn issuer(&self) -> DidNostr {
        self.issuer
    }

    /// Returns the time it was issued.
    pub fn issued_at(&self) -> UnixTime {
        self.issued_at
    }

    /// Returns the first second at which it can no longer be redeemed.
    pub fn expires_at(&self) -> UnixTime {
        self.expires_at
    }

    /// Returns its state at `now`: an issued invitation is
    /// [`InvitationState::Expired`] from its expiry on.
    pub fn state(&self, now: UnixTime) -> InvitationState {
        match self.stored {
            StoredInvitationState::Issued if now >= self.expires_at => InvitationState::Expired,
            StoredInvitationState::Issued => InvitationState::Issued,
            StoredInvitationState::Redeemed => InvitationState::Redeemed,
            StoredInvitationState::Revoked => InvitationState::Revoked,
        }
    }
}

/// The administrator's request to issue an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewInvitation {
    /// A fresh random identifier.
    pub id: InvitationId,
    /// The identity it is bound to.
    pub subject: DidNostr,
    /// Its expiry; must be after the request time.
    pub expires_at: UnixTime,
    /// Whether the subject's old pod data is on disk. Consulted only when
    /// the subject is a `removed` or `cancelled` key; then
    /// [`PodData::Present`] refuses the invitation.
    pub pod_data: PodData,
    /// Whether a marker on any workspace slot names the subject, from the
    /// runner. Consulted only when the invitation would admit a new
    /// generation (a `removed` or `cancelled` key, or one the store does
    /// not hold); then [`WorkspaceEvidence::Present`] refuses it.
    pub workspace: WorkspaceEvidence,
}

/// What [`Store::members_lenient`](crate::Store::members_lenient) read: the
/// memberships that decode, and an error for each row that does not.
///
/// A row that does not decode is a member whose state is unknown. It is not
/// in [`members`](Self::members), and a reader must not take that absence to
/// mean the member does not exist or is in good standing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberRows {
    members: Vec<Member>,
    undecodable: Vec<DatabaseError>,
}

impl MemberRows {
    /// The memberships that decode, oldest first.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// One error for each row that does not decode. Its text names the row
    /// (the member's DID, with control characters removed) where the row's
    /// identifier itself could be read.
    pub fn undecodable(&self) -> &[DatabaseError] {
        &self.undecodable
    }

    /// Whether every row decoded.
    pub fn is_complete(&self) -> bool {
        self.undecodable.is_empty()
    }

    /// The memberships that decode, by value.
    pub fn into_members(self) -> Vec<Member> {
        self.members
    }
}

/// One membership as stored.
///
/// Times other than [`reserved_at`](Self::reserved_at) are those of the
/// current generation: re-admission clears them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    did: DidNostr,
    state: MemberState,
    invitation: InvitationId,
    operation_id: OperationId,
    pod_url: String,
    reserved_at: UnixTime,
    provisioned_at: Option<UnixTime>,
    activated_at: Option<UnixTime>,
    cancelled_at: Option<UnixTime>,
    last_error: Option<String>,
    generation: u64,
    suspension: u64,
    suspended_from: Option<MemberState>,
    suspended_at: Option<UnixTime>,
    removed_at: Option<UnixTime>,
    purge_not_before: Option<UnixTime>,
    removal: Option<RemovalBasis>,
    archive: Option<ArchiveClaim>,
    purge: PurgeProgress,
    over_quota: bool,
    measurement: Option<Measurement>,
}

impl Member {
    /// Returns the member's identity.
    pub fn did(&self) -> DidNostr {
        self.did
    }

    /// Returns the membership state.
    pub fn state(&self) -> MemberState {
        self.state
    }

    /// Returns the invitation the current generation consumed.
    pub fn invitation(&self) -> InvitationId {
        self.invitation
    }

    /// Returns the provisioning operation recorded at redemption.
    pub fn operation_id(&self) -> &OperationId {
        &self.operation_id
    }

    /// Returns the pod URL the member was promised:
    /// `<canonical origin>/pods/<pk>/`.
    pub fn pod_url(&self) -> &str {
        &self.pod_url
    }

    /// Returns the time the current generation's slot was reserved.
    pub fn reserved_at(&self) -> UnixTime {
        self.reserved_at
    }

    /// Returns the time the pod server created the pod, once it has.
    pub fn provisioned_at(&self) -> Option<UnixTime> {
        self.provisioned_at
    }

    /// Returns the time the owner confirmed, once they have.
    pub fn activated_at(&self) -> Option<UnixTime> {
        self.activated_at
    }

    /// Returns the time the administrator cancelled the membership; set
    /// exactly while it is `cancelled`.
    pub fn cancelled_at(&self) -> Option<UnixTime> {
        self.cancelled_at
    }

    /// Returns the last provisioning failure, cleared when provisioning
    /// succeeds.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the generation: 1 for the first admission, raised by one on
    /// each re-admission of the key.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the number of suspensions within this generation; the
    /// current or latest suspension has this number.
    pub fn suspension(&self) -> u64 {
        self.suspension
    }

    /// Returns the state a suspended member returns to on resumption,
    /// `provisioned` or `active`; `None` unless `suspended`.
    pub fn suspended_from(&self) -> Option<MemberState> {
        self.suspended_from
    }

    /// Returns when the current suspension began; `None` unless
    /// `suspended`.
    pub fn suspended_at(&self) -> Option<UnixTime> {
        self.suspended_at
    }

    /// Returns when the member was removed; set exactly while `removed`.
    pub fn removed_at(&self) -> Option<UnixTime> {
        self.removed_at
    }

    /// Returns the earliest time `purge` may delete the pod data; set
    /// exactly while `removed` or `cancelled`.
    pub fn purge_not_before(&self) -> Option<UnixTime> {
        self.purge_not_before
    }

    /// Returns what the removal relied on, the archive or the waiver; set
    /// exactly while `removed`.
    pub fn removal(&self) -> Option<RemovalBasis> {
        self.removal
    }

    /// Returns the archive recorded in the current or latest suspension of
    /// this generation; resumption discards it.
    pub fn archive(&self) -> Option<ArchiveClaim> {
        self.archive
    }

    /// Returns how far a purge of this generation's pod data has gone.
    pub fn purge(&self) -> PurgeProgress {
        self.purge
    }

    /// Returns whether the gate refuses `PUT` to this member's pod. Kept
    /// across restarts until a measurement for this generation changes it.
    pub fn over_quota(&self) -> bool {
        self.over_quota
    }

    /// Returns the last completed measurement of this generation's pod.
    pub fn measurement(&self) -> Option<Measurement> {
        self.measurement
    }
}

/// Whether the node currently accepts redemptions
/// (`membership.invitations_enabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Intake {
    /// Invitations may be redeemed.
    Open,
    /// Redemptions are refused; existing members are unaffected.
    Closed,
}

/// What a redemption commits to, decided by the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    /// The invitation the admission claim names.
    pub invitation: InvitationId,
    /// The pod URL to promise: `<canonical origin>/pods/<pk>/`.
    pub pod_url: String,
    /// The provisioning operation to record.
    pub operation_id: OperationId,
    /// `membership.max_tenants`.
    pub max_tenants: u32,
    /// `membership.invitations_enabled`.
    pub intake: Intake,
    /// Whether the signer's old pod data is on disk. Consulted only when
    /// the signer is a `removed` or `cancelled` key returning under the
    /// next generation; then [`PodData::Present`] refuses the redemption.
    pub pod_data: PodData,
    /// Whether a marker on any workspace slot names the signer, from the
    /// runner; [`WorkspaceEvidence::Present`] refuses the redemption.
    pub workspace: WorkspaceEvidence,
}

/// The result of [`Store::redeem`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Redemption {
    /// The invitation was consumed and the membership created `reserved`.
    Admitted {
        /// The new membership.
        member: Member,
        /// The response stored under the request's event ID.
        response: StoredResponse,
    },
    /// The request was seen before; this is its stored response.
    Replayed(StoredResponse),
    /// The signer holds a membership that occupies a slot (`reserved`,
    /// `provisioned` or `active`); nothing was consumed or stored.
    AlreadyMember(Member),
}

/// The result of [`Store::mark_provisioned`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Provisioning {
    /// The member moved from `reserved` to `provisioned` now.
    Provisioned(Member),
    /// The member was already `provisioned` or `active`; nothing changed.
    AlreadyProvisioned(Member),
}

/// The result of [`Store::confirm_member`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Confirmation {
    /// The member moved from `provisioned` to `active` now.
    Activated {
        /// The member after the change.
        member: Member,
        /// The response stored under the request's event ID.
        response: StoredResponse,
    },
    /// The request was seen before; this is its stored response.
    Replayed(StoredResponse),
    /// The member was already `active`; nothing was written.
    AlreadyActive(Member),
}

/// Returns the states that hold a slot as an SQL list, built from
/// [`MemberState::holds_slot`] over [`MemberState::ALL`], so the count and
/// the code share one definition.
fn slot_states_sql() -> String {
    let names: Vec<String> = MemberState::ALL
        .iter()
        .filter(|state| state.holds_slot())
        .map(|state| format!("'{state}'"))
        .collect();
    format!("({})", names.join(", "))
}

/// The member columns of a version 3 file, in the order
/// `member_from_row` reads them.
const MEMBER_COLUMNS: &str = "did, state, invitation, operation_id, pod_url, reserved_at, \
     provisioned_at, activated_at, cancelled_at, last_error, generation, suspension, \
     suspended_from, suspended_at, removed_at, purge_not_before, removal_archive, \
     removal_waived_by, archive_event, archive_generation, archive_suspension, \
     archive_recorded_at, purge_begun_at, purged_at, over_quota, pod_bytes, measured_at, \
     measurement_ms, measured_generation";

/// The same columns read from a version 2 file opened read-only: every
/// Step 2 membership is generation 1, never suspended, removed, archived,
/// purged or measured, and has no stored `purge_not_before`.
const MEMBER_COLUMNS_V2: &str = "did, state, invitation, operation_id, pod_url, reserved_at, \
     provisioned_at, activated_at, cancelled_at, last_error, 1, 0, NULL, NULL, NULL, NULL, \
     NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0, NULL, NULL, NULL, NULL";

const INVITATION_COLUMNS: &str = "id, subject, issuer, state, issued_at, expires_at, generation";

/// Invitation columns of a version 2 file: every invitation admits
/// generation 1.
const INVITATION_COLUMNS_V2: &str = "id, subject, issuer, state, issued_at, expires_at, 1";

impl Store {
    // ----- invitations ---------------------------------------------------

    /// Issues an invitation (E2.1).
    ///
    /// In one immediate transaction: the replay check (a seen event ID, or
    /// a retried operation ID, returns the stored response), the signer must
    /// be the bound administrator, the expiry must be after
    /// [`Mutation::now`]. The operation ID is bound to the subject and the
    /// generation the invitation admits as well as to the request digest,
    /// so the same operation ID and body once the key has left, when an
    /// invitation would admit the next generation, is
    /// [`InvitationError::OperationConflict`] (E3a.20). An operation
    /// recorded before this binding (Step 2, or Step 3a before review R07)
    /// is a conflict if retried, not a replay. The invitation records the
    /// generation it admits:
    /// 1 for a key that was never a member; for a `removed` or `cancelled`
    /// key one more than its generation, and only when
    /// [`NewInvitation::pod_data`] is [`PodData::Absent`]; for a key that
    /// holds a membership, its current generation (such an invitation
    /// admits no one and is revoked if the member is later removed). An
    /// invitation that would admit a new generation (a departed key, or a
    /// key the store does not hold) is also refused while the key's
    /// earlier workspace has not been wiped: when
    /// [`NewInvitation::workspace`] is [`WorkspaceEvidence::Present`], or
    /// when a slot row names the key, in its owner column or in the marker
    /// a quarantine recorded, in `reserved`, `assigned`, `wipe_pending` or
    /// `quarantined` or with a wipe begun, whatever generation it names (a
    /// restored store's generation can be behind a marker's). Then
    /// the invitation is inserted as `issued`, an `invitation.issued` audit
    /// record is appended (actor, target, subject, generation, expiry,
    /// operation ID, outcome) and `respond`'s response is stored. Whether
    /// invitations are enabled is the caller's check.
    ///
    /// # Errors
    ///
    /// [`InvitationError::NotBound`], [`InvitationError::NotAdministrator`],
    /// [`InvitationError::AlreadyExpired`],
    /// [`InvitationError::DuplicateInvitation`] for an identifier in use,
    /// [`InvitationError::PodDataPresent`],
    /// [`InvitationError::WorkspacePresent`],
    /// [`InvitationError::OperationConflict`] and
    /// [`InvitationError::Database`].
    pub fn issue_invitation<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewInvitation,
        respond: F,
    ) -> Result<Outcome<Invitation>, InvitationError>
    where
        F: FnOnce(&Invitation) -> StoredResponse,
    {
        self.issue(mutation, new, Issuer::Administrator, respond)
    }

    /// Issues an invitation for a steward (forum tier, FT31 to FT39): as
    /// [`issue_invitation`](Self::issue_invitation), in one immediate
    /// transaction, except that
    ///
    /// - the issuer is the mutation's actor, recorded as the invitation's
    ///   issuer and the audit record's actor, and the audit detail carries
    ///   `via: steward`. Whether the actor is a steward is the caller's
    ///   check, against the running configuration; the store keeps no list;
    /// - right after the replay check, the subject (FT72, FT73): the
    ///   actor's own key is [`InvitationError::SelfInvitation`]; a key the
    ///   administrator ended, `removed` or `cancelled`, is
    ///   [`InvitationError::SubjectRemoved`], whatever pod data or workspace
    ///   is left, since only the administrator admits it again; any other
    ///   key with a member row is [`InvitationError::SubjectIsMember`];
    /// - after the expiry and the identifier, and before the workspace
    ///   check, the free capacity: the members
    ///   holding a slot (the states `membership.max_tenants` counts) plus
    ///   the invitations still `issued` and unexpired at [`Mutation::now`],
    ///   from any issuer, must be fewer than `max_tenants`, or the issue is
    ///   [`InvitationError::NoCapacity`] and nothing is written. Counting
    ///   and inserting in the one transaction means two stewards racing
    ///   for the last free slot cannot both have it. Two invitations for
    ///   one subject count twice.
    ///
    /// The pod data check never refuses a steward: it concerns only a key
    /// that has left, which is [`InvitationError::SubjectRemoved`] first.
    ///
    /// A resend of a committed issue gets its stored response even when the
    /// node is full by then: the replay check comes first.
    ///
    /// # Errors
    ///
    /// [`InvitationError::SelfInvitation`],
    /// [`InvitationError::SubjectRemoved`],
    /// [`InvitationError::SubjectIsMember`],
    /// [`InvitationError::AlreadyExpired`],
    /// [`InvitationError::DuplicateInvitation`],
    /// [`InvitationError::NoCapacity`],
    /// [`InvitationError::WorkspacePresent`],
    /// [`InvitationError::OperationConflict`] and
    /// [`InvitationError::Database`].
    pub fn issue_steward_invitation<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewInvitation,
        max_tenants: u32,
        respond: F,
    ) -> Result<Outcome<Invitation>, InvitationError>
    where
        F: FnOnce(&Invitation) -> StoredResponse,
    {
        self.issue(mutation, new, Issuer::Steward { max_tenants }, respond)
    }

    /// The one issue path behind both public issue methods.
    fn issue<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewInvitation,
        by: Issuer,
        respond: F,
    ) -> Result<Outcome<Invitation>, InvitationError>
    where
        F: FnOnce(&Invitation) -> StoredResponse,
    {
        let tx = self.write()?;
        // The generation this invitation would admit is read first, so the
        // operation ID is bound to it (E3a.20): reusing it once the key
        // has left, for the next generation, is a conflict. The refusals
        // stay after the replay check, so a resend of a committed issue
        // still gets its stored response.
        let existing = member(&tx, new.subject)?;
        let departed = existing.as_ref().is_some_and(|m| is_departed(m.state));
        let generation = match &existing {
            None => 1,
            Some(existing) if departed => existing
                .generation
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?,
            Some(existing) => existing.generation,
        };
        let mutation = &mutation.bound_to_member(new.subject, Some(generation));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::INVITATION_ISSUED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = match by {
            Issuer::Administrator => {
                require_administrator(&tx, mutation).map_err(AdminRefusal::into_invitation_error)?
            }
            Issuer::Steward { .. } => {
                // A steward's power is to fill free slots with new keys
                // (FT72, FT73): never its own key, never a key whose
                // membership the administrator ended (only the
                // administrator admits it again), never a member. Decided
                // before the capacity, so the answer names the key's case.
                if new.subject == mutation.actor() {
                    return Err(InvitationError::SelfInvitation);
                }
                match &existing {
                    Some(_) if departed => return Err(InvitationError::SubjectRemoved),
                    Some(_) => return Err(InvitationError::SubjectIsMember),
                    None => {}
                }
                mutation.actor()
            }
        };
        if new.expires_at <= mutation.now() {
            return Err(InvitationError::AlreadyExpired);
        }
        if invitation(&tx, new.id)?.is_some() {
            return Err(InvitationError::DuplicateInvitation);
        }
        if let Issuer::Steward { max_tenants } = by {
            let held =
                slots_used(&tx)?.saturating_add(outstanding_invitations(&tx, mutation.now())?);
            if held >= u64::from(max_tenants) {
                return Err(InvitationError::NoCapacity { max: max_tenants });
            }
        }
        if departed && new.pod_data != PodData::Absent {
            return Err(InvitationError::PodDataPresent);
        }
        if (departed || existing.is_none()) && workspace_present(&tx, new.subject, new.workspace)? {
            return Err(InvitationError::WorkspacePresent);
        }
        tx.execute(
            "INSERT INTO invitation (id, subject, issuer, state, issued_at, expires_at, generation) \
             VALUES (?1, ?2, ?3, 'issued', ?4, ?5, ?6)",
            params![
                &new.id.as_bytes()[..],
                new.subject.to_string(),
                admin.to_string(),
                time_to_sql(mutation.now())?,
                time_to_sql(new.expires_at)?,
                to_sql_int(generation)?,
            ],
        )?;
        let issued = invitation(&tx, new.id)?.ok_or(DatabaseError::corrupt("invitation"))?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), new.id.to_string());
        detail.insert("subject".to_owned(), new.subject.to_string());
        detail.insert("generation".to_owned(), generation.to_string());
        detail.insert(
            "expires_at".to_owned(),
            new.expires_at.as_secs().to_string(),
        );
        detail.insert("outcome".to_owned(), "issued".to_owned());
        if let Issuer::Steward { .. } = by {
            detail.insert("via".to_owned(), "steward".to_owned());
        }
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin),
            action::INVITATION_ISSUED,
            &detail,
        )?;
        let response = respond(&issued);
        mutation::record(&tx, mutation, action::INVITATION_ISSUED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: issued,
            response,
        })
    }

    /// Revokes an invitation that is still issued (E2.1).
    ///
    /// In one immediate transaction: the replay check, the administrator
    /// check, then the invitation must exist and be
    /// [`InvitationState::Issued`] at [`Mutation::now`]; it becomes
    /// `revoked`, an `invitation.revoked` audit record is appended and
    /// `respond`'s response stored. The operation ID is bound to `id`: the
    /// same operation ID and body against another invitation is
    /// [`InvitationError::OperationConflict`].
    ///
    /// # Errors
    ///
    /// [`InvitationError::UnknownInvitation`],
    /// [`InvitationError::NotIssued`] with the state it is in, and the
    /// administrator, conflict and database errors of
    /// [`issue_invitation`](Self::issue_invitation).
    pub fn revoke_invitation<F>(
        &mut self,
        mutation: &Mutation,
        id: InvitationId,
        respond: F,
    ) -> Result<Outcome<Invitation>, InvitationError>
    where
        F: FnOnce(&Invitation) -> StoredResponse,
    {
        let mutation = &mutation.bound_to(format!("invitation:{id}"));
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::INVITATION_REVOKED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_invitation_error)?;
        let current = invitation(&tx, id)?.ok_or(InvitationError::UnknownInvitation)?;
        let state = current.state(mutation.now());
        if state != InvitationState::Issued {
            return Err(InvitationError::NotIssued { state });
        }
        tx.execute(
            "UPDATE invitation SET state = 'revoked', closed_at = ?2 WHERE id = ?1 AND state = 'issued'",
            params![&id.as_bytes()[..], time_to_sql(mutation.now())?],
        )?;
        let revoked = invitation(&tx, id)?.ok_or(DatabaseError::corrupt("invitation"))?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), id.to_string());
        detail.insert("subject".to_owned(), current.subject.to_string());
        detail.insert("generation".to_owned(), current.generation.to_string());
        detail.insert("outcome".to_owned(), "revoked".to_owned());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin),
            action::INVITATION_REVOKED,
            &detail,
        )?;
        let response = respond(&revoked);
        mutation::record(&tx, mutation, action::INVITATION_REVOKED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: revoked,
            response,
        })
    }

    /// Returns every invitation, oldest first. A read-only handle on a
    /// Step 1 file returns none.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or a row does not decode.
    pub fn invitations(&self) -> Result<Vec<Invitation>, DatabaseError> {
        if self.schema < 2 {
            return Ok(Vec::new());
        }
        let columns = self.invitation_columns();
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {columns} FROM invitation ORDER BY issued_at, id"
        ))?;
        let mut rows = statement.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(invitation_from_row(row)?);
        }
        Ok(out)
    }

    /// Returns one invitation, if it exists.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the row does not decode.
    pub fn invitation(&self, id: InvitationId) -> Result<Option<Invitation>, DatabaseError> {
        if self.schema < 2 {
            return Ok(None);
        }
        invitation_with(&self.conn, id, self.invitation_columns())
    }

    // ----- redemption ----------------------------------------------------

    /// Redeems an invitation (E2.2, E2.4, E2.5, E3a.20).
    ///
    /// The caller has verified the signed request and the admission claim
    /// (node, subject equal to the signer, notice digest); the signer is
    /// [`Mutation::actor`]. In one immediate transaction, in this order:
    ///
    /// 1. a signer who is `suspended` is refused with
    ///    [`RedeemError::Suspended`], before any stored response is read;
    /// 2. a seen event ID returns [`Redemption::Replayed`] with the stored
    ///    response, whatever has changed since;
    /// 3. a signer whose membership holds a slot (`reserved`, `provisioned`
    ///    or `active`) gets [`Redemption::AlreadyMember`]; nothing is
    ///    consumed or stored;
    /// 4. [`Intake::Closed`] refuses;
    /// 5. the invitation must exist and name the signer, then be issued
    ///    (not redeemed, revoked or expired at [`Mutation::now`]);
    /// 6. the invitation must record the generation this redemption creates:
    ///    1 for a new key, one more than the current generation for a
    ///    `removed` or `cancelled` key;
    /// 7. a returning key's old pod data must be gone
    ///    ([`Admission::pod_data`] is [`PodData::Absent`]);
    /// 8. no workspace may still name the signer: [`Admission::workspace`]
    ///    is [`WorkspaceEvidence::Absent`] and no slot row names the key
    ///    (as [`issue_invitation`](Self::issue_invitation) reads it);
    /// 9. fewer than `max_tenants` members may hold a slot
    ///    ([`MemberState::holds_slot`]);
    /// 10. the invitation becomes `redeemed`; the member is created
    ///     `reserved`, or a returning key's row is reset to `reserved` under
    ///     the next generation with every per-generation field cleared; a
    ///     `member.reserved` audit record (with the generation, and the
    ///     previous one for a returning key) is appended and `respond`'s
    ///     response is stored under the event ID.
    ///
    /// Any refusal rolls everything back, so a losing racer's invitation
    /// stays issued. Concurrent redemptions are serialised by the immediate
    /// transaction, so the capacity count cannot be overtaken.
    ///
    /// # Errors
    ///
    /// One [`RedeemError`] variant per refusal above.
    pub fn redeem<F>(
        &mut self,
        mutation: &Mutation,
        admission: &Admission,
        respond: F,
    ) -> Result<Redemption, RedeemError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let signer = mutation.actor();
        let existing = member(&tx, signer)?;
        if existing
            .as_ref()
            .is_some_and(|m| m.state == MemberState::Suspended)
        {
            return Err(RedeemError::Suspended);
        }
        if let Some(stored) = mutation::stored_response(&tx, mutation.event_id())? {
            return Ok(Redemption::Replayed(stored));
        }
        let returning = match existing {
            Some(existing) if !is_departed(existing.state) => {
                return Ok(Redemption::AlreadyMember(existing));
            }
            other => other,
        };
        if admission.intake == Intake::Closed {
            return Err(RedeemError::InvitationsDisabled);
        }
        let current =
            invitation(&tx, admission.invitation)?.ok_or(RedeemError::UnknownInvitation)?;
        if current.subject != signer {
            return Err(RedeemError::NotInvited);
        }
        match current.state(mutation.now()) {
            InvitationState::Issued => {}
            InvitationState::Expired => return Err(RedeemError::Expired),
            InvitationState::Revoked => return Err(RedeemError::Revoked),
            InvitationState::Redeemed => return Err(RedeemError::AlreadyRedeemed),
        }
        let expected = match &returning {
            None => 1,
            Some(previous) => previous
                .generation
                .checked_add(1)
                .ok_or_else(DatabaseError::out_of_range)?,
        };
        if current.generation != expected {
            return Err(RedeemError::WrongGeneration {
                invited: current.generation,
                expected,
            });
        }
        earlier_data_gone(&tx, signer, returning.as_ref(), admission)?;
        let used = slots_used(&tx)?;
        if used >= u64::from(admission.max_tenants) {
            return Err(RedeemError::CapacityExhausted {
                max: admission.max_tenants,
            });
        }
        let now = time_to_sql(mutation.now())?;
        tx.execute(
            "UPDATE invitation SET state = 'redeemed', closed_at = ?2 WHERE id = ?1 AND state = 'issued'",
            params![&admission.invitation.as_bytes()[..], now],
        )?;
        match &returning {
            None => insert_member(&tx, signer, admission, now)?,
            Some(previous) => readmit(&tx, signer, admission, now, previous.generation, expected)?,
        }
        let reserved = member(&tx, signer)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), signer.to_string());
        detail.insert("invitation".to_owned(), admission.invitation.to_string());
        detail.insert(
            "operation_id".to_owned(),
            admission.operation_id.to_string(),
        );
        detail.insert("generation".to_owned(), expected.to_string());
        if let Some(previous) = &returning {
            detail.insert(
                "previous_generation".to_owned(),
                previous.generation.to_string(),
            );
            detail.insert("previous_state".to_owned(), previous.state.to_string());
        }
        detail.insert("outcome".to_owned(), "reserved".to_owned());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(signer),
            action::MEMBER_RESERVED,
            &detail,
        )?;
        let response = respond(&reserved);
        // Stored under the event ID only: the provisioning operation lives
        // on the member row, outside the administrator's operation IDs.
        let replay_key = Mutation::new(mutation.event_id(), signer, mutation.now());
        let replay_key = match mutation.request_sha256() {
            Some(digest) => replay_key.with_request_sha256(digest),
            None => replay_key,
        };
        mutation::record(&tx, &replay_key, action::MEMBER_RESERVED, &response)?;
        tx.commit()?;
        Ok(Redemption::Admitted {
            member: reserved,
            response,
        })
    }

    // ----- provisioning --------------------------------------------------

    /// Records that the pod server created a member's pod: `reserved`
    /// becomes `provisioned`, the last failure is cleared and a
    /// `member.provisioned` audit record (actor `system`) is appended, in
    /// one transaction (E2.6, E2.7).
    ///
    /// `operation_id` must be the member's provisioning operation, so a
    /// result for an earlier membership cannot land on a later one. A member
    /// already `provisioned` or `active` is left alone and reported as
    /// [`Provisioning::AlreadyProvisioned`], with no audit record, so a
    /// repeated call after a crash records the transition once.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::WrongOperation`],
    /// [`MemberError::InvalidTransition`] for a `cancelled`, `suspended` or
    /// `removed` member, and [`MemberError::Database`].
    pub fn mark_provisioned(
        &mut self,
        did: DidNostr,
        operation_id: &OperationId,
        now: UnixTime,
    ) -> Result<Provisioning, MemberError> {
        let tx = self.write()?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        if current.operation_id != *operation_id {
            return Err(MemberError::WrongOperation);
        }
        match current.state {
            MemberState::Reserved => {}
            MemberState::Provisioned | MemberState::Active => {
                return Ok(Provisioning::AlreadyProvisioned(current));
            }
            from => return Err(MemberError::InvalidTransition { from }),
        }
        set_provisioned(&tx, did, now)?;
        let mut detail = AuditDetail::new();
        detail.insert("target".to_owned(), did.to_string());
        detail.insert("generation".to_owned(), current.generation.to_string());
        detail.insert("operation_id".to_owned(), operation_id.to_string());
        detail.insert("outcome".to_owned(), "provisioned".to_owned());
        audit::append(&tx, now, Actor::System, action::MEMBER_PROVISIONED, &detail)?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        tx.commit()?;
        Ok(Provisioning::Provisioned(updated))
    }

    /// Records the last provisioning failure for a member provisioning may
    /// act on ([`MemberState::may_provision`]), shown to the administrator
    /// and the tenant. Not audited: the reconciler retries with backoff and
    /// would otherwise grow the log without bound. Text longer than
    /// [`MAX_LAST_ERROR_LEN`] is cut.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for a `cancelled`, `suspended` or `removed` member, and
    /// [`MemberError::Database`].
    pub fn record_provision_failure(
        &mut self,
        did: DidNostr,
        message: &str,
    ) -> Result<(), MemberError> {
        let tx = self.write()?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        if !current.state.may_provision() {
            return Err(MemberError::InvalidTransition {
                from: current.state,
            });
        }
        tx.execute(
            "UPDATE member SET last_error = ?2 WHERE did = ?1",
            params![did.to_string(), truncate(message, MAX_LAST_ERROR_LEN)],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ----- owner and administrator actions -------------------------------

    /// The owner confirms their pod works (E2.8): `provisioned` becomes
    /// `active`.
    ///
    /// The signer is [`Mutation::actor`]; `operation_id` must be their
    /// membership's provisioning operation. In one immediate transaction: a
    /// `suspended` signer is refused with [`MemberError::Suspended`] before
    /// any stored response is read; a seen event ID returns its stored
    /// response; then the member must exist and be `provisioned`, and moves
    /// to `active` with a `member.activated` audit record and `respond`'s
    /// response stored under the event ID. A member already `active` gets
    /// [`Confirmation::AlreadyActive`] and nothing is written, so confirming
    /// twice is harmless.
    ///
    /// # Errors
    ///
    /// [`MemberError::Suspended`], [`MemberError::UnknownMember`] when the
    /// signer holds no membership, [`MemberError::WrongOperation`],
    /// [`MemberError::InvalidTransition`] for a `reserved`, `cancelled` or
    /// `removed` member, and [`MemberError::Database`].
    pub fn confirm_member<F>(
        &mut self,
        mutation: &Mutation,
        operation_id: &OperationId,
        respond: F,
    ) -> Result<Confirmation, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let did = mutation.actor();
        let existing = member(&tx, did)?;
        if existing
            .as_ref()
            .is_some_and(|m| m.state == MemberState::Suspended)
        {
            return Err(MemberError::Suspended);
        }
        if let Some(stored) = mutation::stored_response(&tx, mutation.event_id())? {
            return Ok(Confirmation::Replayed(stored));
        }
        let current = existing.ok_or(MemberError::UnknownMember)?;
        if current.operation_id != *operation_id {
            return Err(MemberError::WrongOperation);
        }
        match current.state {
            MemberState::Provisioned => {}
            MemberState::Active => return Ok(Confirmation::AlreadyActive(current)),
            from => return Err(MemberError::InvalidTransition { from }),
        }
        tx.execute(
            "UPDATE member SET state = 'active', activated_at = ?2 WHERE did = ?1 AND state = 'provisioned'",
            params![did.to_string(), time_to_sql(mutation.now())?],
        )?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), did.to_string());
        detail.insert("generation".to_owned(), current.generation.to_string());
        detail.insert("operation_id".to_owned(), operation_id.to_string());
        detail.insert("outcome".to_owned(), "active".to_owned());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(did),
            action::MEMBER_ACTIVATED,
            &detail,
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let response = respond(&updated);
        let replay_key = Mutation::new(mutation.event_id(), did, mutation.now());
        let replay_key = match mutation.request_sha256() {
            Some(digest) => replay_key.with_request_sha256(digest),
            None => replay_key,
        };
        mutation::record(&tx, &replay_key, action::MEMBER_ACTIVATED, &response)?;
        tx.commit()?;
        Ok(Confirmation::Activated {
            member: updated,
            response,
        })
    }

    /// The administrator cancels a `reserved` member (E2.6): it becomes
    /// `cancelled`, releasing its slot; its invitation stays `redeemed`.
    ///
    /// In one immediate transaction: the replay check (the operation ID is
    /// bound to this action, the member, its generation and the request
    /// digest), the administrator check, the transition, with
    /// `purge_not_before` set to now plus `grace` (never less than
    /// [`MIN_PURGE_GRACE`](crate::MIN_PURGE_GRACE)), the revocation of every
    /// unredeemed invitation for the key, a `member.cancelled` audit record
    /// and the stored response. The same operation ID and body against
    /// another member, or another generation, is
    /// [`MemberError::OperationConflict`].
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for any state but `reserved`, [`MemberError::NotBound`],
    /// [`MemberError::NotAdministrator`], [`MemberError::GraceOutOfRange`],
    /// [`MemberError::OperationConflict`] and [`MemberError::Database`].
    pub fn cancel_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        grace: Duration,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (mutation, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_CANCELLED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let mutation = &mutation;
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if current.state != MemberState::Reserved {
            return Err(MemberError::InvalidTransition {
                from: current.state,
            });
        }
        let not_before =
            purge_not_before(mutation.now(), grace).ok_or(MemberError::GraceOutOfRange)?;
        tx.execute(
            "UPDATE member SET state = 'cancelled', cancelled_at = ?2, purge_not_before = ?3 \
             WHERE did = ?1 AND state = 'reserved'",
            params![
                did.to_string(),
                time_to_sql(mutation.now())?,
                time_to_sql(not_before)?
            ],
        )?;
        let revoked = revoke_unredeemed(&tx, did, mutation.now())?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(mutation, &updated);
        detail.insert(
            "provisioning_operation".to_owned(),
            current.operation_id.to_string(),
        );
        detail.insert(
            "purge_not_before".to_owned(),
            not_before.as_secs().to_string(),
        );
        detail.insert(
            "invitations_revoked".to_owned(),
            revoked
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
        detail.insert("outcome".to_owned(), "cancelled".to_owned());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin),
            action::MEMBER_CANCELLED,
            &detail,
        )?;
        let response = respond(&updated);
        mutation::record(&tx, mutation, action::MEMBER_CANCELLED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    /// Records an administrator's repair (E2.25) after the pod server
    /// accepted the provisioning call again: a `reserved` member becomes
    /// `provisioned`; a `provisioned` or `active` one keeps its state; the
    /// last failure is cleared.
    ///
    /// In one immediate transaction: the replay check, the administrator
    /// check, the update, a `member.repaired` audit record (with the state
    /// before and after) and the stored response. The pod call happens
    /// before this, and is idempotent, so a retry after a crash repeats it
    /// safely; the caller refuses a member for which
    /// [`MemberState::may_provision`] is false before making it. The
    /// operation ID is bound to the member and its generation, as for
    /// [`cancel_member`](Self::cancel_member).
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for a `cancelled`, `suspended` or `removed` member, and the
    /// administrator, conflict and database errors of
    /// [`cancel_member`](Self::cancel_member).
    pub fn repair_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let tx = self.write()?;
        let (mutation, current) =
            match check_member_operation(&tx, mutation, did, action::MEMBER_REPAIRED)? {
                Ok(parts) => parts,
                Err(stored) => {
                    tx.commit()?;
                    return Ok(Outcome::Replayed(stored));
                }
            };
        let mutation = &mutation;
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_member_error)?;
        let current = current.ok_or(MemberError::UnknownMember)?;
        if !current.state.may_provision() {
            return Err(MemberError::InvalidTransition {
                from: current.state,
            });
        }
        if current.state == MemberState::Reserved {
            set_provisioned(&tx, did, mutation.now())?;
        } else {
            tx.execute(
                "UPDATE member SET last_error = NULL WHERE did = ?1",
                params![did.to_string()],
            )?;
        }
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = member_detail(mutation, &updated);
        detail.insert(
            "provisioning_operation".to_owned(),
            current.operation_id.to_string(),
        );
        detail.insert("from".to_owned(), current.state.to_string());
        detail.insert("outcome".to_owned(), updated.state.to_string());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin),
            action::MEMBER_REPAIRED,
            &detail,
        )?;
        let response = respond(&updated);
        mutation::record(&tx, mutation, action::MEMBER_REPAIRED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: updated,
            response,
        })
    }

    // ----- reads ---------------------------------------------------------

    /// Returns every membership, oldest first. A read-only handle on a
    /// Step 1 file returns none.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or a row does not decode.
    pub fn members(&self) -> Result<Vec<Member>, DatabaseError> {
        if self.schema < 2 {
            return Ok(Vec::new());
        }
        let columns = self.member_columns();
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {columns} FROM member ORDER BY reserved_at, did"
        ))?;
        let mut rows = statement.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(member_from_row(row)?);
        }
        Ok(out)
    }

    /// Returns every membership that decodes, oldest first, and one error
    /// for each row that does not (issue #99).
    ///
    /// [`members`](Self::members) fails as a whole on one such row, which is
    /// right for a reader that must see every member (a restore) and wrong
    /// for one that serves the others (the gate's directory). A reader of
    /// this form must do two things with [`MemberRows::undecodable`]: report
    /// it, and never treat a member that is missing from
    /// [`MemberRows::members`] as absent, admitted or not suspended. Only a
    /// row whose contents do not decode is set aside; a failure of the read
    /// itself is still an error.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn members_lenient(&self) -> Result<MemberRows, DatabaseError> {
        let mut out = MemberRows::default();
        if self.schema < 2 {
            return Ok(out);
        }
        let columns = self.member_columns();
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {columns} FROM member ORDER BY reserved_at, did"
        ))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            match member_from_row(row) {
                Ok(member) => out.members.push(member),
                Err(err) if err.is_row_decode() => out.undecodable.push(err),
                Err(err) => return Err(err),
            }
        }
        Ok(out)
    }

    /// Returns the membership of `did`, if any: the single-member read
    /// behind the administrator's member view. A read-only handle on a
    /// Step 2 file reads every membership as generation 1, never suspended,
    /// removed or measured.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the row does not decode.
    pub fn member(&self, did: DidNostr) -> Result<Option<Member>, DatabaseError> {
        if self.schema < 2 {
            return Ok(None);
        }
        member_with(&self.conn, did, self.member_columns())
    }

    /// Returns how many members hold a slot ([`MemberState::holds_slot`]:
    /// `reserved`, `provisioned`, `active` or `suspended`; E2.4, E3a.10).
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails.
    pub fn slots_used(&self) -> Result<u64, DatabaseError> {
        if self.schema < 2 {
            return Ok(0);
        }
        slots_used(&self.conn)
    }

    /// The member columns this handle's schema holds.
    fn member_columns(&self) -> &'static str {
        if self.schema == crate::schema::STEP2_SCHEMA_VERSION {
            MEMBER_COLUMNS_V2
        } else {
            MEMBER_COLUMNS
        }
    }

    /// The invitation columns this handle's schema holds.
    fn invitation_columns(&self) -> &'static str {
        if self.schema == crate::schema::STEP2_SCHEMA_VERSION {
            INVITATION_COLUMNS_V2
        } else {
            INVITATION_COLUMNS
        }
    }
}

/// Steps 7 and 8 of a redemption: a returning key's old pod data is gone,
/// and no workspace still names the signer.
fn earlier_data_gone(
    conn: &Connection,
    signer: DidNostr,
    returning: Option<&Member>,
    admission: &Admission,
) -> Result<(), RedeemError> {
    if returning.is_some() && admission.pod_data != PodData::Absent {
        return Err(RedeemError::PodDataPresent);
    }
    if workspace_present(conn, signer, admission.workspace)? {
        return Err(RedeemError::WorkspacePresent);
    }
    Ok(())
}

/// Whether a key's earlier workspace still stands in the way of admitting
/// it: the runner shows a marker naming it, or a slot row names it in a
/// blocking state.
fn workspace_present(
    conn: &Connection,
    key: DidNostr,
    evidence: WorkspaceEvidence,
) -> Result<bool, DatabaseError> {
    Ok(evidence != WorkspaceEvidence::Absent || slot::names_key(conn, key)?)
}

/// Whether a key's membership has ended, so the key may be admitted again
/// under the next generation.
fn is_departed(state: MemberState) -> bool {
    matches!(state, MemberState::Removed | MemberState::Cancelled)
}

/// Revokes every unredeemed (`issued`, expired or not) invitation for
/// `subject` and returns their identifiers, oldest first.
pub(crate) fn revoke_unredeemed(
    conn: &Connection,
    subject: DidNostr,
    now: UnixTime,
) -> Result<Vec<InvitationId>, DatabaseError> {
    let mut ids = Vec::new();
    {
        let mut statement = conn.prepare_cached(
            "SELECT id FROM invitation WHERE subject = ?1 AND state = 'issued' \
             ORDER BY issued_at, id",
        )?;
        let mut rows = statement.query(params![subject.to_string()])?;
        while let Some(row) = rows.next()? {
            let id: Vec<u8> = row.get(0)?;
            ids.push(invitation_id_from_sql(&id)?);
        }
    }
    conn.execute(
        "UPDATE invitation SET state = 'revoked', closed_at = ?2 \
         WHERE subject = ?1 AND state = 'issued'",
        params![subject.to_string(), time_to_sql(now)?],
    )?;
    Ok(ids)
}

/// Why the administrator check refused.
pub(crate) enum AdminRefusal {
    NotBound,
    NotAdministrator,
    Database(DatabaseError),
}

impl AdminRefusal {
    fn into_invitation_error(self) -> InvitationError {
        match self {
            Self::NotBound => InvitationError::NotBound,
            Self::NotAdministrator => InvitationError::NotAdministrator,
            Self::Database(error) => InvitationError::Database(error),
        }
    }

    pub(crate) fn into_member_error(self) -> MemberError {
        match self {
            Self::NotBound => MemberError::NotBound,
            Self::NotAdministrator => MemberError::NotAdministrator,
            Self::Database(error) => MemberError::Database(error),
        }
    }
}

/// Returns the administrator's DID when the signer is the bound
/// administrator.
pub(crate) fn require_administrator(
    conn: &Connection,
    mutation: &Mutation,
) -> Result<DidNostr, AdminRefusal> {
    match administrator(conn) {
        Ok(Some(admin)) if admin.did() == mutation.actor() => Ok(admin.did()),
        Ok(Some(_)) => Err(AdminRefusal::NotAdministrator),
        Ok(None) => Err(AdminRefusal::NotBound),
        Err(error) => Err(AdminRefusal::Database(error)),
    }
}

/// Creates a new key's membership as `reserved`, generation 1.
fn insert_member(
    conn: &Connection,
    signer: DidNostr,
    admission: &Admission,
    now: i64,
) -> Result<(), DatabaseError> {
    conn.execute(
        "INSERT INTO member (did, state, invitation, operation_id, pod_url, reserved_at, \
         generation, suspension, over_quota) \
         VALUES (?1, 'reserved', ?2, ?3, ?4, ?5, 1, 0, 0)",
        params![
            signer.to_string(),
            &admission.invitation.as_bytes()[..],
            admission.operation_id.as_str(),
            admission.pod_url,
            now,
        ],
    )?;
    Ok(())
}

/// Resets a `removed` or `cancelled` key's row to `reserved` under
/// `generation`, clearing every per-generation field.
fn readmit(
    conn: &Connection,
    signer: DidNostr,
    admission: &Admission,
    now: i64,
    previous: u64,
    generation: u64,
) -> Result<(), DatabaseError> {
    let changed = conn.execute(
        "UPDATE member SET state = 'reserved', invitation = ?2, operation_id = ?3, \
         pod_url = ?4, reserved_at = ?5, provisioned_at = NULL, activated_at = NULL, \
         cancelled_at = NULL, last_error = NULL, generation = ?6, suspension = 0, \
         suspended_from = NULL, suspended_at = NULL, removed_at = NULL, \
         purge_not_before = NULL, removal_archive = NULL, removal_waived_by = NULL, \
         archive_event = NULL, archive_generation = NULL, archive_suspension = NULL, \
         archive_recorded_at = NULL, purge_begun_at = NULL, purged_at = NULL, \
         over_quota = 0, pod_bytes = NULL, measured_at = NULL, measurement_ms = NULL, \
         measured_generation = NULL \
         WHERE did = ?1 AND state IN ('removed', 'cancelled') AND generation = ?7",
        params![
            signer.to_string(),
            &admission.invitation.as_bytes()[..],
            admission.operation_id.as_str(),
            admission.pod_url,
            now,
            to_sql_int(generation)?,
            to_sql_int(previous)?,
        ],
    )?;
    if changed != 1 {
        return Err(DatabaseError::corrupt("member"));
    }
    Ok(())
}

fn set_provisioned(conn: &Connection, did: DidNostr, now: UnixTime) -> Result<(), DatabaseError> {
    conn.execute(
        "UPDATE member SET state = 'provisioned', provisioned_at = ?2, last_error = NULL \
         WHERE did = ?1 AND state = 'reserved'",
        params![did.to_string(), time_to_sql(now)?],
    )?;
    Ok(())
}

/// Who issues an invitation, and the rule that comes with it.
#[derive(Debug, Clone, Copy)]
enum Issuer {
    /// The bound administrator: no capacity rule at issue.
    Administrator,
    /// A steward: never beyond the free capacity.
    Steward { max_tenants: u32 },
}

/// Invitations still `issued` and unexpired at `now`: expired at or after
/// their `expires_at`, as [`Invitation::state`] reads them.
fn outstanding_invitations(conn: &Connection, now: UnixTime) -> Result<u64, DatabaseError> {
    let count: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM invitation WHERE state = 'issued' AND expires_at > ?1",
        )?
        .query_row(params![time_to_sql(now)?], |row| row.get(0))?;
    u64::try_from(count).map_err(|_| DatabaseError::corrupt("invitation count"))
}

fn slots_used(conn: &Connection) -> Result<u64, DatabaseError> {
    let count: i64 = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM member WHERE state IN {}",
            slot_states_sql()
        ))?
        .query_row([], |row| row.get(0))?;
    u64::try_from(count).map_err(|_| DatabaseError::corrupt("member count"))
}

fn invitation(conn: &Connection, id: InvitationId) -> Result<Option<Invitation>, DatabaseError> {
    invitation_with(conn, id, INVITATION_COLUMNS)
}

fn invitation_with(
    conn: &Connection,
    id: InvitationId,
    columns: &str,
) -> Result<Option<Invitation>, DatabaseError> {
    let mut statement =
        conn.prepare_cached(&format!("SELECT {columns} FROM invitation WHERE id = ?1"))?;
    let mut rows = statement.query(params![&id.as_bytes()[..]])?;
    match rows.next()? {
        Some(row) => Ok(Some(invitation_from_row(row)?)),
        None => Ok(None),
    }
}

/// Reads one member from a version 3 file, inside or outside a
/// transaction.
pub(crate) fn member(conn: &Connection, did: DidNostr) -> Result<Option<Member>, DatabaseError> {
    member_with(conn, did, MEMBER_COLUMNS)
}

/// Whether `did` is an `active` member now.
pub(crate) fn is_active_member(conn: &Connection, did: DidNostr) -> Result<bool, DatabaseError> {
    Ok(member(conn, did)?.is_some_and(|m| m.state() == MemberState::Active))
}

fn member_with(
    conn: &Connection,
    did: DidNostr,
    columns: &str,
) -> Result<Option<Member>, DatabaseError> {
    let mut statement =
        conn.prepare_cached(&format!("SELECT {columns} FROM member WHERE did = ?1"))?;
    let row = statement
        .query_row(params![did.to_string()], |row| Ok(member_from_row(row)))
        .optional()?;
    row.transpose()
}

fn invitation_id_from_sql(bytes: &[u8]) -> Result<InvitationId, DatabaseError> {
    <[u8; 16]>::try_from(bytes)
        .map(InvitationId::from_bytes)
        .map_err(|_| DatabaseError::corrupt("invitation id"))
}

fn optional_time(value: Option<i64>) -> Result<Option<UnixTime>, DatabaseError> {
    value.map(time_from_sql).transpose()
}

fn invitation_from_row(row: &Row<'_>) -> Result<Invitation, DatabaseError> {
    let id: Vec<u8> = row.get(0)?;
    let subject: String = row.get(1)?;
    let issuer: String = row.get(2)?;
    let state: String = row.get(3)?;
    Ok(Invitation {
        id: invitation_id_from_sql(&id)?,
        subject: did_from_sql(&subject)?,
        issuer: did_from_sql(&issuer)?,
        stored: StoredInvitationState::parse(&state)?,
        issued_at: time_from_sql(row.get(4)?)?,
        expires_at: time_from_sql(row.get(5)?)?,
        generation: from_sql_int(row.get(6)?, "invitation generation")?,
    })
}

fn member_from_row(row: &Row<'_>) -> Result<Member, DatabaseError> {
    let did: String = row.get(0)?;
    member_from_row_body(row, &did).map_err(|err| err.with_row_id(&did))
}

fn member_from_row_body(row: &Row<'_>, did: &str) -> Result<Member, DatabaseError> {
    let state: String = row.get(1)?;
    let invitation: Vec<u8> = row.get(2)?;
    let operation_id: String = row.get(3)?;
    let state =
        MemberState::from_str(&state).map_err(|_| DatabaseError::corrupt("member state"))?;
    let suspended_from = row
        .get::<_, Option<String>>(12)?
        .map(|text| match MemberState::from_str(&text) {
            Ok(from @ (MemberState::Provisioned | MemberState::Active)) => Ok(from),
            _ => Err(DatabaseError::corrupt("suspended_from")),
        })
        .transpose()?;
    let removal = match (
        event_id_from_sql(row.get(16)?)?,
        row.get::<_, Option<String>>(17)?,
    ) {
        (Some(reference), None) => Some(RemovalBasis::Archive(reference)),
        (None, Some(by)) => Some(RemovalBasis::Waived {
            by: did_from_sql(&by)?,
        }),
        (None, None) => None,
        (Some(_), Some(_)) => return Err(DatabaseError::corrupt("removal basis")),
    };
    let archive = match event_id_from_sql(row.get(18)?)? {
        Some(reference) => Some(ArchiveClaim::from_stored(
            reference,
            required_int(row.get(19)?, "archive generation")?,
            required_int(row.get(20)?, "archive suspension")?,
            time_from_sql(required(row.get(21)?, "archive time")?)?,
        )),
        None => None,
    };
    let purge = match (optional_time(row.get(22)?)?, optional_time(row.get(23)?)?) {
        (None, None) => PurgeProgress::NotStarted,
        (Some(at), None) => PurgeProgress::Begun { at },
        (Some(begun_at), Some(done_at)) => PurgeProgress::Done { begun_at, done_at },
        (None, Some(_)) => return Err(DatabaseError::corrupt("purge progress")),
    };
    let over_quota = match row.get::<_, i64>(24)? {
        0 => false,
        1 => true,
        _ => return Err(DatabaseError::corrupt("over_quota")),
    };
    let measurement = match row.get::<_, Option<i64>>(25)? {
        Some(pod_bytes) => Some(Measurement::from_stored(
            required_int(row.get(28)?, "measured generation")?,
            from_sql_int(pod_bytes, "pod bytes")?,
            time_from_sql(required(row.get(26)?, "measured_at")?)?,
            required_int(row.get(27)?, "measurement duration")?,
        )),
        None => None,
    };
    Ok(Member {
        did: did_from_sql(did)?,
        state,
        invitation: invitation_id_from_sql(&invitation)?,
        operation_id: operation_id
            .parse()
            .map_err(|_| DatabaseError::corrupt("operation id"))?,
        pod_url: row.get(4)?,
        reserved_at: time_from_sql(row.get(5)?)?,
        provisioned_at: optional_time(row.get(6)?)?,
        activated_at: optional_time(row.get(7)?)?,
        cancelled_at: optional_time(row.get(8)?)?,
        last_error: row.get(9)?,
        generation: from_sql_int(row.get(10)?, "generation")?,
        suspension: from_sql_int(row.get(11)?, "suspension")?,
        suspended_from,
        suspended_at: optional_time(row.get(13)?)?,
        removed_at: optional_time(row.get(14)?)?,
        purge_not_before: optional_time(row.get(15)?)?,
        removal,
        archive,
        purge,
        over_quota,
        measurement,
    })
}

/// A column the table constraints make non-null alongside another.
fn required(value: Option<i64>, what: &'static str) -> Result<i64, DatabaseError> {
    value.ok_or(DatabaseError::corrupt(what))
}

/// A required non-negative integer column.
fn required_int(value: Option<i64>, what: &'static str) -> Result<u64, DatabaseError> {
    from_sql_int(required(value, what)?, what)
}

/// Cuts `text` to at most `max` bytes at a character boundary.
fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use stratum_node_core::MemberState;

    use super::{slot_states_sql, truncate, StoredInvitationState};

    #[test]
    fn slot_states_match_the_shared_rule() {
        let sql = slot_states_sql();
        assert_eq!(
            sql, "('reserved', 'provisioned', 'active', 'suspended')",
            "sql list"
        );
        for state in MemberState::ALL {
            let listed = sql.contains(&format!("'{state}'"));
            assert_eq!(listed, state.holds_slot(), "slot rule for {state}");
        }
    }

    #[test]
    fn stored_invitation_states_round_trip() {
        for state in [
            StoredInvitationState::Issued,
            StoredInvitationState::Redeemed,
            StoredInvitationState::Revoked,
        ] {
            assert_eq!(
                StoredInvitationState::parse(state.as_str()).ok(),
                Some(state),
                "{}",
                state.as_str()
            );
        }
        assert!(
            StoredInvitationState::parse("expired").is_err(),
            "expired is derived"
        );
    }

    #[test]
    fn truncation_keeps_character_boundaries() {
        assert_eq!(truncate("abc", 5), "abc", "short text kept");
        assert_eq!(truncate("é-é", 1), "", "cut before a two-byte character");
        assert_eq!(truncate("aé", 2), "a", "cut inside a character moves back");
    }

    #[test]
    fn corrupt_error_names_row_id_and_strips_control_chars() {
        let err = crate::db::DatabaseError::corrupt("member state")
            .with_row_id("did:nostr:abcd\n1234\x1b[31m");
        assert!(err.is_corrupt());
        let text = err.to_string();
        assert!(
            text.contains("did:nostr:abcd1234[31m"),
            "unexpected display: {text}"
        );
        assert!(!text.contains('\n') && !text.contains('\x1b'));
    }
}
