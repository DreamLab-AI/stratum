//! Invitations and memberships (Step 2): issuing and revoking invitations,
//! redemption as one transaction, and the member state transitions the
//! contract allows.
//!
//! The transitions, and no others:
//!
//! | From | To | By |
//! |---|---|---|
//! | (none) | `reserved` | [`Store::redeem`], consuming an invitation |
//! | `reserved` | `provisioned` | [`Store::mark_provisioned`] (the reconciler) or [`Store::repair_member`] |
//! | `provisioned` | `active` | [`Store::confirm_member`] (the owner) |
//! | `reserved` | `cancelled` | [`Store::cancel_member`] (the administrator) |
//!
//! A member row is keyed by its DID, so an identity holds at most one
//! membership, whatever its state; a cancelled identity is not admitted
//! again in Step 2.

use std::fmt;
use std::str::FromStr;

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{DidNostr, InvitationId, MemberState, OperationId, UnixTime};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, time_from_sql, time_to_sql, DatabaseError};
use crate::error::{InvitationError, MemberError, RedeemError};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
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
}

impl Invitation {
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
}

/// One membership as stored.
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

    /// Returns the invitation the membership consumed.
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

    /// Returns the time the slot was reserved.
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

    /// Returns the time the administrator cancelled the membership, if they
    /// did.
    pub fn cancelled_at(&self) -> Option<UnixTime> {
        self.cancelled_at
    }

    /// Returns the last provisioning failure, cleared when provisioning
    /// succeeds.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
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
    /// The signer already holds this membership; nothing was consumed or
    /// stored.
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

/// The states that hold a slot, as SQL. Pinned to
/// [`MemberState::holds_slot`] by a unit test.
const SLOT_STATES_SQL: &str = "('reserved', 'provisioned', 'active')";

const MEMBER_COLUMNS: &str = "did, state, invitation, operation_id, pod_url, reserved_at, \
     provisioned_at, activated_at, cancelled_at, last_error";

const INVITATION_COLUMNS: &str = "id, subject, issuer, state, issued_at, expires_at";

impl Store {
    // ----- invitations ---------------------------------------------------

    /// Issues an invitation (E2.1).
    ///
    /// In one immediate transaction: the replay check (a seen event ID, or
    /// a retried operation ID, returns the stored response), the signer must
    /// be the bound administrator, the expiry must be after
    /// [`Mutation::now`]; then the invitation is inserted as `issued`, an
    /// `invitation.issued` audit record is appended (actor, target,
    /// subject, expiry, operation ID, outcome) and `respond`'s response is
    /// stored. Whether invitations are enabled is the caller's check.
    ///
    /// # Errors
    ///
    /// [`InvitationError::NotBound`], [`InvitationError::NotAdministrator`],
    /// [`InvitationError::AlreadyExpired`],
    /// [`InvitationError::DuplicateInvitation`] for an identifier in use,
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
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::INVITATION_ISSUED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_invitation_error)?;
        if new.expires_at <= mutation.now() {
            return Err(InvitationError::AlreadyExpired);
        }
        if invitation(&tx, new.id)?.is_some() {
            return Err(InvitationError::DuplicateInvitation);
        }
        tx.execute(
            "INSERT INTO invitation (id, subject, issuer, state, issued_at, expires_at) \
             VALUES (?1, ?2, ?3, 'issued', ?4, ?5)",
            params![
                &new.id.as_bytes()[..],
                new.subject.to_string(),
                admin.to_string(),
                time_to_sql(mutation.now())?,
                time_to_sql(new.expires_at)?,
            ],
        )?;
        let issued = invitation(&tx, new.id)?.ok_or(DatabaseError::corrupt("invitation"))?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), new.id.to_string());
        detail.insert("subject".to_owned(), new.subject.to_string());
        detail.insert(
            "expires_at".to_owned(),
            new.expires_at.as_secs().to_string(),
        );
        detail.insert("outcome".to_owned(), "issued".to_owned());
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
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {INVITATION_COLUMNS} FROM invitation ORDER BY issued_at, id"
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
        invitation(&self.conn, id)
    }

    // ----- redemption ----------------------------------------------------

    /// Redeems an invitation (E2.2, E2.4, E2.5).
    ///
    /// The caller has verified the signed request and the admission claim
    /// (node, subject equal to the signer, notice digest); the signer is
    /// [`Mutation::actor`]. In one immediate transaction, in this order:
    ///
    /// 1. a seen event ID returns [`Redemption::Replayed`] with the stored
    ///    response, whatever has changed since;
    /// 2. a signer who already holds a membership, in any state, gets
    ///    [`Redemption::AlreadyMember`]; nothing is consumed or stored;
    /// 3. [`Intake::Closed`] refuses;
    /// 4. the invitation must exist and name the signer, then be issued
    ///    (not redeemed, revoked or expired at [`Mutation::now`]);
    /// 5. fewer than `max_tenants` members may hold a slot (`reserved`,
    ///    `provisioned` or `active`);
    /// 6. the invitation becomes `redeemed`, the member is created
    ///    `reserved` with the provisioning operation and pod URL, a
    ///    `member.reserved` audit record is appended and `respond`'s
    ///    response is stored under the event ID.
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
        if let Some(stored) = mutation::stored_response(&tx, mutation.event_id())? {
            return Ok(Redemption::Replayed(stored));
        }
        let signer = mutation.actor();
        if let Some(existing) = member(&tx, signer)? {
            return Ok(Redemption::AlreadyMember(existing));
        }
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
        tx.execute(
            "INSERT INTO member (did, state, invitation, operation_id, pod_url, reserved_at) \
             VALUES (?1, 'reserved', ?2, ?3, ?4, ?5)",
            params![
                signer.to_string(),
                &admission.invitation.as_bytes()[..],
                admission.operation_id.as_str(),
                admission.pod_url,
                now,
            ],
        )?;
        let reserved = member(&tx, signer)?.ok_or(DatabaseError::corrupt("member"))?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), signer.to_string());
        detail.insert("invitation".to_owned(), admission.invitation.to_string());
        detail.insert(
            "operation_id".to_owned(),
            admission.operation_id.to_string(),
        );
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
    /// [`MemberError::InvalidTransition`] for a `cancelled` member, and
    /// [`MemberError::Database`].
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
        detail.insert("operation_id".to_owned(), operation_id.to_string());
        detail.insert("outcome".to_owned(), "provisioned".to_owned());
        audit::append(&tx, now, Actor::System, action::MEMBER_PROVISIONED, &detail)?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
        tx.commit()?;
        Ok(Provisioning::Provisioned(updated))
    }

    /// Records the last provisioning failure for a member that holds a
    /// slot, shown to the administrator and the tenant. Not audited: the
    /// reconciler retries with backoff and would otherwise grow the log
    /// without bound. Text longer than [`MAX_LAST_ERROR_LEN`] is cut.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for a `cancelled` member, and [`MemberError::Database`].
    pub fn record_provision_failure(
        &mut self,
        did: DidNostr,
        message: &str,
    ) -> Result<(), MemberError> {
        let tx = self.write()?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        if !current.state.holds_slot() {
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
    /// seen event ID returns its stored response; then the member must exist
    /// and be `provisioned`, and moves to `active` with a `member.activated`
    /// audit record and `respond`'s response stored under the event ID. A
    /// member already `active` gets [`Confirmation::AlreadyActive`] and
    /// nothing is written, so confirming twice is harmless.
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`] when the signer holds no membership,
    /// [`MemberError::WrongOperation`], [`MemberError::InvalidTransition`]
    /// for a `reserved` or `cancelled` member, and
    /// [`MemberError::Database`].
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
        if let Some(stored) = mutation::stored_response(&tx, mutation.event_id())? {
            return Ok(Confirmation::Replayed(stored));
        }
        let did = mutation.actor();
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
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
    /// In one immediate transaction: the replay check, the administrator
    /// check, the transition, a `member.cancelled` audit record and the
    /// stored response. The operation ID is bound to `did`: the same
    /// operation ID and body against another member is
    /// [`MemberError::OperationConflict`].
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for any state but `reserved`, [`MemberError::NotBound`],
    /// [`MemberError::NotAdministrator`],
    /// [`MemberError::OperationConflict`] and [`MemberError::Database`].
    pub fn cancel_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let mutation = &mutation.bound_to(format!("member:{}", did.to_hex()));
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::MEMBER_CANCELLED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_member_error)?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        if current.state != MemberState::Reserved {
            return Err(MemberError::InvalidTransition {
                from: current.state,
            });
        }
        tx.execute(
            "UPDATE member SET state = 'cancelled', cancelled_at = ?2 WHERE did = ?1 AND state = 'reserved'",
            params![did.to_string(), time_to_sql(mutation.now())?],
        )?;
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), did.to_string());
        detail.insert(
            "provisioning_operation".to_owned(),
            current.operation_id.to_string(),
        );
        detail.insert("outcome".to_owned(), "cancelled".to_owned());
        audit::append(
            &tx,
            mutation.now(),
            Actor::Principal(admin),
            action::MEMBER_CANCELLED,
            &detail,
        )?;
        let updated = member(&tx, did)?.ok_or(DatabaseError::corrupt("member"))?;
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
    /// safely. The operation ID is bound to `did`, as for
    /// [`cancel_member`](Self::cancel_member).
    ///
    /// # Errors
    ///
    /// [`MemberError::UnknownMember`], [`MemberError::InvalidTransition`]
    /// for a `cancelled` member, and the administrator, conflict and
    /// database errors of [`cancel_member`](Self::cancel_member).
    pub fn repair_member<F>(
        &mut self,
        mutation: &Mutation,
        did: DidNostr,
        respond: F,
    ) -> Result<Outcome<Member>, MemberError>
    where
        F: FnOnce(&Member) -> StoredResponse,
    {
        let mutation = &mutation.bound_to(format!("member:{}", did.to_hex()));
        let tx = self.write()?;
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, mutation, action::MEMBER_REPAIRED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin =
            require_administrator(&tx, mutation).map_err(AdminRefusal::into_member_error)?;
        let current = member(&tx, did)?.ok_or(MemberError::UnknownMember)?;
        if !current.state.holds_slot() {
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
        let mut detail = mutation_detail(mutation);
        detail.insert("target".to_owned(), did.to_string());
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
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {MEMBER_COLUMNS} FROM member ORDER BY reserved_at, did"
        ))?;
        let mut rows = statement.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(member_from_row(row)?);
        }
        Ok(out)
    }

    /// Returns the membership of `did`, if any.
    ///
    /// # Errors
    ///
    /// A [`DatabaseError`] when the read fails or the row does not decode.
    pub fn member(&self, did: DidNostr) -> Result<Option<Member>, DatabaseError> {
        if self.schema < 2 {
            return Ok(None);
        }
        member(&self.conn, did)
    }

    /// Returns how many members hold a slot: `reserved`, `provisioned` or
    /// `active` (E2.4).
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
}

/// Why the administrator check refused.
enum AdminRefusal {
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

    fn into_member_error(self) -> MemberError {
        match self {
            Self::NotBound => MemberError::NotBound,
            Self::NotAdministrator => MemberError::NotAdministrator,
            Self::Database(error) => MemberError::Database(error),
        }
    }
}

/// Returns the administrator's DID when the signer is the bound
/// administrator.
fn require_administrator(conn: &Connection, mutation: &Mutation) -> Result<DidNostr, AdminRefusal> {
    match administrator(conn) {
        Ok(Some(admin)) if admin.did() == mutation.actor() => Ok(admin.did()),
        Ok(Some(_)) => Err(AdminRefusal::NotAdministrator),
        Ok(None) => Err(AdminRefusal::NotBound),
        Err(error) => Err(AdminRefusal::Database(error)),
    }
}

fn set_provisioned(conn: &Connection, did: DidNostr, now: UnixTime) -> Result<(), DatabaseError> {
    conn.execute(
        "UPDATE member SET state = 'provisioned', provisioned_at = ?2, last_error = NULL \
         WHERE did = ?1 AND state = 'reserved'",
        params![did.to_string(), time_to_sql(now)?],
    )?;
    Ok(())
}

fn slots_used(conn: &Connection) -> Result<u64, DatabaseError> {
    let count: i64 = conn
        .prepare_cached(&format!(
            "SELECT count(*) FROM member WHERE state IN {SLOT_STATES_SQL}"
        ))?
        .query_row([], |row| row.get(0))?;
    u64::try_from(count).map_err(|_| DatabaseError::corrupt("member count"))
}

fn invitation(conn: &Connection, id: InvitationId) -> Result<Option<Invitation>, DatabaseError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {INVITATION_COLUMNS} FROM invitation WHERE id = ?1"
    ))?;
    let mut rows = statement.query(params![&id.as_bytes()[..]])?;
    match rows.next()? {
        Some(row) => Ok(Some(invitation_from_row(row)?)),
        None => Ok(None),
    }
}

fn member(conn: &Connection, did: DidNostr) -> Result<Option<Member>, DatabaseError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {MEMBER_COLUMNS} FROM member WHERE did = ?1"
    ))?;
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
    })
}

fn member_from_row(row: &Row<'_>) -> Result<Member, DatabaseError> {
    let did: String = row.get(0)?;
    let state: String = row.get(1)?;
    let invitation: Vec<u8> = row.get(2)?;
    let operation_id: String = row.get(3)?;
    Ok(Member {
        did: did_from_sql(&did)?,
        state: MemberState::from_str(&state).map_err(|_| DatabaseError::corrupt("member state"))?,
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
    })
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

    use super::{truncate, StoredInvitationState, SLOT_STATES_SQL};

    #[test]
    fn slot_states_match_the_shared_rule() {
        for state in [
            MemberState::Reserved,
            MemberState::Provisioned,
            MemberState::Active,
            MemberState::Cancelled,
        ] {
            let listed = SLOT_STATES_SQL.contains(&format!("'{state}'"));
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
}
