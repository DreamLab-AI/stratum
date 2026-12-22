//! Memory grants (Step 4e): a member's grant of read access to named
//! memory namespaces for one principal on one trusted federation peer.
//!
//! A grant is made by the member's own signed request and its identifier
//! is that request's event ID. One grant per grantor, peer and grantee is
//! live at a time; a newer one replaces it in the same transaction. A
//! grant is revoked by its grantor, by a newer grant, by the
//! administrator withdrawing the peer or changing it so it is no longer
//! eligible (a memory kind dropped, or a direction other than both), or by
//! the grantor's archive or removal, each inside the transaction that
//! causes it. Suspension revokes
//! nothing: the caller refuses a suspended grantor at each request and the
//! grant works again on resume. Expiry is not a state; it is compared at
//! each read.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, Row};
use stratum_node_core::{
    is_valid_memory_namespace, DidNostr, EventId, FederationDirection, MemberState, MemoryAccess,
    MemoryGrantRevocation, MemoryGrantState, MemoryGrantView, MemoryOp, PeerState, UnixTime,
    MAX_MEMORY_GRANTS_PER_MEMBER, MAX_MEMORY_GRANT_NAMESPACES, MAX_MEMORY_GRANT_SECS,
    MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, time_from_sql, time_to_sql, to_sql_int, DatabaseError};
use crate::error::{FederationError, MemoryGrantError};
use crate::federation::{
    fetch_peer, insert_outbox, queue_outbox, FederationPeer, NewOutboxMessage, OutboxEntry,
};
use crate::membership::{is_active_member, member, Member};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::STEP6_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

/// The most revoked or expired grants a member's rows keep. With at most
/// [`MAX_MEMORY_GRANTS_PER_MEMBER`] live ones, a member never has more
/// than 64 rows: the most the grant list shows.
const MAX_INACTIVE_GRANTS_KEPT: i64 = 32;

/// The columns of `memory_grant`, in the order [`row_to_grant`] reads them.
const GRANT_COLUMNS: &str = "grant_id, grantor, peer, grantee, namespaces, access, expires_at, \
                             state, revoked_reason, authorization, request_body, created_at, \
                             updated_at";

/// A stored memory grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryGrant {
    /// The grant's identifier: the event ID of the signed request that
    /// made it.
    pub grant_id: EventId,
    /// The member who granted.
    pub grantor: DidNostr,
    /// The peer node the grantee asks through.
    pub peer: DidNostr,
    /// The principal who may read.
    pub grantee: DidNostr,
    /// The namespaces granted, sorted, each once.
    pub namespaces: Vec<String>,
    /// What is granted.
    pub access: MemoryAccess,
    /// When the grant stops working.
    pub expires_at: UnixTime,
    /// `active` or `revoked`. An expired grant stays `active`.
    pub state: MemoryGrantState,
    /// What revoked it; `None` while it is active.
    pub revoked_reason: Option<MemoryGrantRevocation>,
    /// The `Authorization` value of the request that made the grant.
    pub authorization: String,
    /// The exact body that request signed.
    pub request_body: String,
    /// When the grant was made.
    pub created_at: UnixTime,
    /// When the grant last changed.
    pub updated_at: UnixTime,
}

impl MemoryGrant {
    /// Whether the grant is `active` and `now` is before its expiry.
    pub fn is_live(&self, now: UnixTime) -> bool {
        self.state == MemoryGrantState::Active && now < self.expires_at
    }

    /// Whether the grant names `namespace`.
    pub fn allows(&self, namespace: &str) -> bool {
        self.namespaces.iter().any(|name| name == namespace)
    }

    /// The grant as its grantor is shown it, without the stored request.
    pub fn view(&self) -> MemoryGrantView {
        MemoryGrantView {
            grant_id: self.grant_id,
            grantor: self.grantor,
            peer: self.peer,
            grantee: self.grantee,
            namespaces: self.namespaces.clone(),
            access: self.access,
            expires_at: self.expires_at,
            state: self.state,
            revoked_reason: self.revoked_reason,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// What [`Store::create_memory_grant`] stores. The grantor is the
/// mutation's signer and the identifier its event ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMemoryGrant {
    /// The trusted peer node the grantee asks through.
    pub peer: DidNostr,
    /// The principal who may read.
    pub grantee: DidNostr,
    /// The namespaces granted, in any order; stored sorted, each once.
    pub namespaces: Vec<String>,
    /// When the grant stops working.
    pub expires_at: UnixTime,
    /// The `Authorization` value of the signed request.
    pub authorization: String,
    /// The exact body the request signed.
    pub request_body: String,
}

/// Which grants a cause outside the grant revokes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum GrantScope {
    /// Every live grant that names the peer.
    Peer(DidNostr),
    /// Every live grant the member made.
    Grantor(DidNostr),
}

fn state_from_sql(raw: &str) -> Result<MemoryGrantState, DatabaseError> {
    match raw {
        "active" => Ok(MemoryGrantState::Active),
        "revoked" => Ok(MemoryGrantState::Revoked),
        _ => Err(DatabaseError::corrupt("memory grant state")),
    }
}

fn revocation_from_sql(raw: &str) -> Result<MemoryGrantRevocation, DatabaseError> {
    match raw {
        "member" => Ok(MemoryGrantRevocation::Member),
        "peer_withdrawn" => Ok(MemoryGrantRevocation::PeerWithdrawn),
        "member_removed" => Ok(MemoryGrantRevocation::MemberRemoved),
        "replaced" => Ok(MemoryGrantRevocation::Replaced),
        _ => Err(DatabaseError::corrupt("memory grant revocation")),
    }
}

fn grant_id_from_sql(raw: &str) -> Result<EventId, DatabaseError> {
    raw.parse()
        .map_err(|_| DatabaseError::corrupt("memory grant id"))
}

fn row_to_grant(row: &Row<'_>) -> Result<MemoryGrant, DatabaseError> {
    let grant_id: String = row.get(0)?;
    let grantor: String = row.get(1)?;
    let peer: String = row.get(2)?;
    let grantee: String = row.get(3)?;
    let namespaces: String = row.get(4)?;
    let access: String = row.get(5)?;
    let expires_at: i64 = row.get(6)?;
    let state: String = row.get(7)?;
    let revoked_reason: Option<String> = row.get(8)?;
    let authorization: String = row.get(9)?;
    let request_body: String = row.get(10)?;
    let created_at: i64 = row.get(11)?;
    let updated_at: i64 = row.get(12)?;
    if access != MemoryAccess::Read.as_str() {
        return Err(DatabaseError::corrupt("memory grant access"));
    }
    Ok(MemoryGrant {
        grant_id: grant_id_from_sql(&grant_id)?,
        grantor: did_from_sql(&grantor)?,
        peer: did_from_sql(&peer)?,
        grantee: did_from_sql(&grantee)?,
        namespaces: serde_json::from_str(&namespaces)
            .map_err(|_| DatabaseError::corrupt("memory grant namespaces"))?,
        access: MemoryAccess::Read,
        expires_at: time_from_sql(expires_at)?,
        state: state_from_sql(&state)?,
        revoked_reason: revoked_reason
            .as_deref()
            .map(revocation_from_sql)
            .transpose()?,
        authorization,
        request_body,
        created_at: time_from_sql(created_at)?,
        updated_at: time_from_sql(updated_at)?,
    })
}

pub(crate) fn fetch_grant(
    conn: &Connection,
    grant_id: EventId,
) -> Result<Option<MemoryGrant>, DatabaseError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {GRANT_COLUMNS} FROM memory_grant WHERE grant_id = ?1"
    ))?;
    let mut rows = stmt.query(params![grant_id.to_hex()])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_grant(row)?)),
        None => Ok(None),
    }
}

/// The `active` grant for the three principals, whatever its expiry.
fn fetch_active(
    conn: &Connection,
    grantor: DidNostr,
    peer: DidNostr,
    grantee: DidNostr,
) -> Result<Option<MemoryGrant>, DatabaseError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {GRANT_COLUMNS} FROM memory_grant \
         WHERE grantor = ?1 AND peer = ?2 AND grantee = ?3 AND state = 'active'"
    ))?;
    let mut rows = stmt.query(params![
        grantor.to_string(),
        peer.to_string(),
        grantee.to_string()
    ])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_grant(row)?)),
        None => Ok(None),
    }
}

/// The namespaces as stored, or `None` when the list breaks a rule the
/// caller should already have checked.
fn stored_namespaces(namespaces: &[String]) -> Option<Vec<String>> {
    if namespaces.is_empty()
        || namespaces.len() > MAX_MEMORY_GRANT_NAMESPACES
        || !namespaces
            .iter()
            .all(|name| is_valid_memory_namespace(name))
    {
        return None;
    }
    let mut sorted = namespaces.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    Some(sorted)
}

/// The detail keys every grant record carries.
fn grant_detail(base: &AuditDetail, grant: &MemoryGrant) -> AuditDetail {
    let mut detail = base.clone();
    detail.insert("grant".to_owned(), grant.grant_id.to_hex());
    detail.insert("grantor".to_owned(), grant.grantor.to_string());
    detail.insert("peer".to_owned(), grant.peer.to_string());
    detail.insert("grantee".to_owned(), grant.grantee.to_string());
    detail
}

/// Marks one `active` grant revoked and appends its `memory_grant.revoked`
/// record, in the caller's transaction.
fn revoke_one(
    tx: &Connection,
    grant: &MemoryGrant,
    reason: MemoryGrantRevocation,
    actor: Actor,
    cause: &AuditDetail,
    now: UnixTime,
) -> Result<(), DatabaseError> {
    let changed = tx.execute(
        "UPDATE memory_grant SET state = 'revoked', revoked_reason = ?2, updated_at = ?3 \
         WHERE grant_id = ?1 AND state = 'active'",
        params![grant.grant_id.to_hex(), reason.as_str(), time_to_sql(now)?],
    )?;
    if changed != 1 {
        return Err(DatabaseError::corrupt("memory grant row"));
    }
    let mut detail = grant_detail(cause, grant);
    detail.insert("reason".to_owned(), reason.as_str().to_owned());
    detail.insert(
        "outcome".to_owned(),
        MemoryGrantState::Revoked.as_str().to_owned(),
    );
    audit::append(tx, now, actor, action::MEMORY_GRANT_REVOKED, &detail)?;
    Ok(())
}

/// Revokes every `active` grant in `scope`, each with its own audit
/// record, in the caller's transaction, and returns how many went.
///
/// Called by peer withdrawal and by a member's archive and removal, so the
/// grants go in the transaction that causes it.
pub(crate) fn revoke_grants(
    tx: &Connection,
    scope: GrantScope,
    reason: MemoryGrantRevocation,
    actor: Actor,
    cause: &AuditDetail,
    now: UnixTime,
) -> Result<usize, DatabaseError> {
    let (column, principal) = match scope {
        GrantScope::Peer(peer) => ("peer", peer),
        GrantScope::Grantor(grantor) => ("grantor", grantor),
    };
    let grants = {
        let mut stmt = tx.prepare_cached(&format!(
            "SELECT {GRANT_COLUMNS} FROM memory_grant \
             WHERE {column} = ?1 AND state = 'active' ORDER BY grant_id"
        ))?;
        let mut rows = stmt.query(params![principal.to_string()])?;
        let mut grants = Vec::new();
        while let Some(row) = rows.next()? {
            grants.push(row_to_grant(row)?);
        }
        grants
    };
    for grant in &grants {
        revoke_one(tx, grant, reason, actor, cause, now)?;
    }
    Ok(grants.len())
}

/// Revokes every live grant a member made, because the administrator
/// archived or removed them, in the caller's transaction.
pub(crate) fn revoke_member_grants(
    tx: &Connection,
    grantor: DidNostr,
    administrator: DidNostr,
    cause: &AuditDetail,
    now: UnixTime,
) -> Result<usize, DatabaseError> {
    revoke_grants(
        tx,
        GrantScope::Grantor(grantor),
        MemoryGrantRevocation::MemberRemoved,
        Actor::Principal(administrator),
        cause,
        now,
    )
}

/// Whether a peer may be named in a memory grant: `trusted`, both
/// directions, and both memory kinds allowed.
pub(crate) fn memory_eligible(peer: &FederationPeer) -> bool {
    peer.state == PeerState::Trusted
        && peer.directions == FederationDirection::Both
        && peer.allowed_kinds.contains(&MEMORY_REQUEST_KIND)
        && peer.allowed_kinds.contains(&MEMORY_ANSWER_KIND)
}

/// Applies a new grant's own rules and the peer's eligibility, and returns
/// the namespaces as stored.
fn check_new_grant(
    tx: &Connection,
    grantor: &Member,
    new: &NewMemoryGrant,
    now: UnixTime,
) -> Result<Vec<String>, MemoryGrantError> {
    let namespaces = stored_namespaces(&new.namespaces).ok_or(MemoryGrantError::InvalidGrant)?;
    let in_window =
        new.expires_at > now && new.expires_at.as_secs() - now.as_secs() <= MAX_MEMORY_GRANT_SECS;
    if !in_window || new.grantee == grantor.did() || new.grantee == new.peer {
        return Err(MemoryGrantError::InvalidGrant);
    }
    let eligible = fetch_peer(tx, new.peer)?.is_some_and(|peer| memory_eligible(&peer));
    if !eligible {
        return Err(MemoryGrantError::PeerNotEligible);
    }
    Ok(namespaces)
}

impl Store {
    /// Creates a memory grant from the grantor's signed request (MG1, MG5).
    ///
    /// In one immediate transaction: the signer must be an `active`
    /// member, checked before the replay table is read (MG2); the replay
    /// check, with the operation ID bound to this action and the signer's
    /// membership and generation; the grant's own rules; then the peer
    /// must be `trusted`, allow both directions and allow both memory
    /// kinds. A live grant for the same grantor, peer and grantee is
    /// revoked with reason `replaced`. The grantor may then hold at most
    /// [`MAX_MEMORY_GRANTS_PER_MEMBER`] unexpired active grants, this one
    /// included. The row is inserted under the request's event ID; the
    /// grantor's revoked and expired rows beyond the newest 32 are deleted
    /// (counted as `pruned` in the record), so a member has at most 64
    /// rows; `memory_grant.created` is appended and `respond`'s response
    /// stored.
    ///
    /// The store repeats the shape rules of
    /// [`MemoryGrantRequest::validate`](stratum_node_core::MemoryGrantRequest::validate)
    /// so that no caller can store a wildcard, an expired grant or one the
    /// grantor makes to themselves.
    ///
    /// # Errors
    ///
    /// [`MemoryGrantError::MemberNotActive`],
    /// [`MemoryGrantError::InvalidGrant`],
    /// [`MemoryGrantError::PeerNotEligible`] (one error for an unknown
    /// peer, a withdrawn one, a direction other than both and a missing
    /// kind), [`MemoryGrantError::TooManyGrants`],
    /// [`MemoryGrantError::OperationConflict`] and
    /// [`MemoryGrantError::Database`]. Nothing is written on an error.
    pub fn create_memory_grant<F>(
        &mut self,
        mutation: &Mutation,
        new: &NewMemoryGrant,
        respond: F,
    ) -> Result<Outcome<MemoryGrant>, MemoryGrantError>
    where
        F: FnOnce(&MemoryGrant) -> StoredResponse,
    {
        let tx = self.write()?;
        let grantor = match member(&tx, mutation.actor())? {
            Some(found) if found.state() == MemberState::Active => found,
            _ => return Err(MemoryGrantError::MemberNotActive),
        };
        let bound = mutation.bound_to_member(grantor.did(), Some(grantor.generation()));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::MEMORY_GRANT_CREATED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let now = bound.now();
        let namespaces = check_new_grant(&tx, &grantor, new, now)?;
        let base = mutation_detail(&bound);
        let replaced = fetch_active(&tx, grantor.did(), new.peer, new.grantee)?;
        if let Some(old) = &replaced {
            revoke_one(
                &tx,
                old,
                MemoryGrantRevocation::Replaced,
                Actor::Principal(grantor.did()),
                &base,
                now,
            )?;
        }
        let live: i64 = tx.query_row(
            "SELECT count(*) FROM memory_grant \
             WHERE grantor = ?1 AND state = 'active' AND expires_at > ?2",
            params![grantor.did().to_string(), time_to_sql(now)?],
            |row| row.get(0),
        )?;
        let cap = to_sql_int(
            u64::try_from(MAX_MEMORY_GRANTS_PER_MEMBER)
                .map_err(|_| DatabaseError::out_of_range())?,
        )?;
        if live >= cap {
            return Err(MemoryGrantError::TooManyGrants);
        }
        let namespaces_json = serde_json::to_string(&namespaces)
            .map_err(|_| DatabaseError::corrupt("memory grant namespaces"))?;
        let now_sql = time_to_sql(now)?;
        tx.execute(
            "INSERT INTO memory_grant (grant_id, grantor, peer, grantee, namespaces, access, \
             expires_at, state, revoked_reason, authorization, request_body, created_at, \
             updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'read', ?6, 'active', NULL, ?7, ?8, ?9, ?9)",
            params![
                bound.event_id().to_hex(),
                grantor.did().to_string(),
                new.peer.to_string(),
                new.grantee.to_string(),
                namespaces_json,
                time_to_sql(new.expires_at)?,
                new.authorization,
                new.request_body,
                now_sql,
            ],
        )?;
        // Bound the member's rows: keep the newest revoked or expired
        // grants, delete the rest. An expired grant is never read again,
        // and every grant's creation and revocation stay in the audit log.
        let pruned = tx.execute(
            "DELETE FROM memory_grant WHERE grant_id IN (\
               SELECT grant_id FROM memory_grant \
               WHERE grantor = ?1 AND (state = 'revoked' OR expires_at <= ?2) \
               ORDER BY updated_at DESC, created_at DESC, grant_id DESC \
               LIMIT -1 OFFSET ?3)",
            params![grantor.did().to_string(), now_sql, MAX_INACTIVE_GRANTS_KEPT],
        )?;
        let created = fetch_grant(&tx, bound.event_id())?
            .ok_or(DatabaseError::corrupt("memory grant row"))?;
        let mut detail = grant_detail(&base, &created);
        detail.insert("generation".to_owned(), grantor.generation().to_string());
        detail.insert("namespaces".to_owned(), namespaces_json);
        detail.insert("access".to_owned(), created.access.as_str().to_owned());
        let expires = created.expires_at.as_secs().to_string();
        detail.insert("expires_at".to_owned(), expires);
        if let Some(old) = &replaced {
            detail.insert("replaces".to_owned(), old.grant_id.to_hex());
        }
        if pruned > 0 {
            detail.insert("pruned".to_owned(), pruned.to_string());
        }
        detail.insert("outcome".to_owned(), created.state.as_str().to_owned());
        audit::append(
            &tx,
            now,
            Actor::Principal(grantor.did()),
            action::MEMORY_GRANT_CREATED,
            &detail,
        )?;
        let response = respond(&created);
        mutation::record(&tx, &bound, action::MEMORY_GRANT_CREATED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: created,
            response,
        })
    }

    /// Revokes a grant at its grantor's signed request (MG6).
    ///
    /// In one immediate transaction: the replay check, with the operation
    /// ID bound to this action and the grant, so a resend returns the
    /// stored response; then the grant must exist, the signer must be its
    /// grantor and it must be `active`. It becomes `revoked` with reason
    /// `member`, `memory_grant.revoked` is appended and `respond`'s
    /// response stored. The grantor's own state is not checked: revoking
    /// only removes access.
    ///
    /// # Errors
    ///
    /// [`MemoryGrantError::UnknownGrant`] for a grant that does not exist
    /// or that the signer did not make (one error, so nobody learns of
    /// another member's grant), [`MemoryGrantError::AlreadyRevoked`],
    /// [`MemoryGrantError::OperationConflict`] and
    /// [`MemoryGrantError::Database`].
    pub fn revoke_memory_grant<F>(
        &mut self,
        mutation: &Mutation,
        grant_id: EventId,
        respond: F,
    ) -> Result<Outcome<MemoryGrant>, MemoryGrantError>
    where
        F: FnOnce(&MemoryGrant) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = mutation.bound_to(format!("memory-grant:{grant_id}"));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::MEMORY_GRANT_REVOKED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let grant = match fetch_grant(&tx, grant_id)? {
            Some(found) if found.grantor == bound.actor() => found,
            _ => return Err(MemoryGrantError::UnknownGrant),
        };
        if grant.state != MemoryGrantState::Active {
            return Err(MemoryGrantError::AlreadyRevoked);
        }
        revoke_one(
            &tx,
            &grant,
            MemoryGrantRevocation::Member,
            Actor::Principal(grant.grantor),
            &mutation_detail(&bound),
            bound.now(),
        )?;
        let revoked =
            fetch_grant(&tx, grant_id)?.ok_or(DatabaseError::corrupt("memory grant row"))?;
        let response = respond(&revoked);
        mutation::record(&tx, &bound, action::MEMORY_GRANT_REVOKED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: revoked,
            response,
        })
    }

    /// Lists at most `limit` of one member's grants, active and revoked,
    /// newest first.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn memory_grants(
        &self,
        grantor: DidNostr,
        limit: usize,
    ) -> Result<Vec<MemoryGrant>, DatabaseError> {
        if self.schema < STEP6_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let limit = to_sql_int(u64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?)?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {GRANT_COLUMNS} FROM memory_grant WHERE grantor = ?1 \
             ORDER BY created_at DESC, grant_id ASC LIMIT ?2"
        ))?;
        let mut rows = stmt.query(params![grantor.to_string(), limit])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row_to_grant(row)?);
        }
        Ok(out)
    }

    /// Returns one grant by its identifier, active or revoked.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn memory_grant(&self, grant_id: EventId) -> Result<Option<MemoryGrant>, DatabaseError> {
        if self.schema < STEP6_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_grant(&self.conn, grant_id)
    }

    /// Returns the grant a federated request may read under: the one for
    /// this grantor, peer and grantee that is `active` and unexpired at
    /// `now`, if there is one.
    ///
    /// The grantor's standing and the namespace
    /// ([`MemoryGrant::allows`]) are the caller's to check. A request that
    /// reads must be checked again when its answer is queued, since a
    /// grant can be revoked while the read runs.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn live_memory_grant(
        &self,
        grantor: DidNostr,
        peer: DidNostr,
        grantee: DidNostr,
        now: UnixTime,
    ) -> Result<Option<MemoryGrant>, DatabaseError> {
        if self.schema < STEP6_SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(fetch_active(&self.conn, grantor, peer, grantee)?.filter(|grant| grant.is_live(now)))
    }
}

/// One read made under a grant, as [`Store::queue_memory_answer`] records
/// it. It holds no query, key or content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRead {
    /// The grant the request was answered under.
    pub grant_id: EventId,
    /// The operation that ran.
    pub op: MemoryOp,
    /// The one namespace read.
    pub namespace: String,
    /// How many results the answer carries.
    pub results: u64,
    /// The event ID of the grantee's signed request.
    pub request_event: EventId,
}

/// What [`Store::queue_memory_answer`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MemoryAnswerCommit {
    /// The grant still held; the answer is in the outbox and the read is
    /// audited.
    Queued(OutboxEntry),
    /// The grant was revoked or expired, no longer names the namespace or
    /// the peer, or its grantor is no longer `active`. Nothing was
    /// written: the caller discards what it read and answers `refused`.
    GrantGone,
}

/// A federated memory request that was refused, as
/// [`Store::record_memory_refusal`] audits it.
///
/// It names principals and a reason only: never the namespace, the query
/// or a key, which are the asker's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRefusal<'a> {
    /// The verified sender node.
    pub peer: DidNostr,
    /// The rumor the request arrived in.
    pub rumor_id: &'a str,
    /// Why, in the caller's own fixed vocabulary. A `'static` string, so
    /// it cannot be text taken from the request.
    pub reason: &'static str,
    /// The event ID of the grantee's signed request, once it verified.
    pub request_event: Option<EventId>,
    /// The member the request named, once the body parsed.
    pub grantor: Option<DidNostr>,
    /// The signer of the request, once it verified.
    pub grantee: Option<DidNostr>,
}

/// The federated memory requests one peer had refused before any grant
/// was identified, written as one `memory_grant.refused` record.
///
/// Such a request named no grant this node holds, or could not be
/// checked against one: its envelope, signature, freshness or binding
/// failed, no live grant matched, or the node could not answer at all.
/// Nothing in it is authenticated beyond the peer, so the record names
/// the peer, the counts of each reason and the window's start, and
/// nothing the request supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRefusalTally<'a> {
    /// The verified sender node.
    pub peer: DidNostr,
    /// When the first refusal counted here happened.
    pub since: UnixTime,
    /// How many refusals of each reason, in the caller's own fixed
    /// vocabulary of `'static` reasons.
    pub counts: &'a BTreeMap<&'static str, u64>,
}

/// A request one of this node's members sent to a peer, and its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRemoteRequest {
    /// The rumor the request left in; the answer names it.
    pub rumor_id: String,
    /// The member who asked.
    pub member: DidNostr,
    /// The peer node asked.
    pub peer: DidNostr,
    /// The stored state. `pending` rows are never rewritten as `expired`:
    /// the caller derives that from `created_at`.
    pub state: MemoryRemoteState,
    /// The answer's content, once one arrived.
    pub answer: Option<String>,
    /// When the request was queued.
    pub created_at: UnixTime,
    /// When the row last changed.
    pub updated_at: UnixTime,
}

/// The stored state of a [`MemoryRemoteRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MemoryRemoteState {
    /// No answer has arrived.
    Pending,
    /// The answer is stored.
    Answered,
    /// Written by nothing today; read as given.
    Expired,
}

impl MemoryRemoteState {
    /// Storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Expired => "expired",
        }
    }

    fn from_sql(raw: &str) -> Result<Self, DatabaseError> {
        match raw {
            "pending" => Ok(Self::Pending),
            "answered" => Ok(Self::Answered),
            "expired" => Ok(Self::Expired),
            _ => Err(DatabaseError::corrupt("memory remote request state")),
        }
    }
}

/// Whether `text` is 64 lowercase hexadecimal digits, the form of a rumor
/// ID.
fn is_rumor_id(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn fetch_remote(
    conn: &Connection,
    rumor_id: &str,
) -> Result<Option<MemoryRemoteRequest>, DatabaseError> {
    let mut stmt = conn.prepare_cached(
        "SELECT rumor_id, member, peer, state, answer, created_at, updated_at \
         FROM memory_remote_request WHERE rumor_id = ?1",
    )?;
    let mut rows = stmt.query(params![rumor_id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let member: String = row.get(1)?;
    let peer: String = row.get(2)?;
    let state: String = row.get(3)?;
    let created_at: i64 = row.get(5)?;
    let updated_at: i64 = row.get(6)?;
    Ok(Some(MemoryRemoteRequest {
        rumor_id: row.get(0)?,
        member: did_from_sql(&member)?,
        peer: did_from_sql(&peer)?,
        state: MemoryRemoteState::from_sql(&state)?,
        answer: row.get(4)?,
        created_at: time_from_sql(created_at)?,
        updated_at: time_from_sql(updated_at)?,
    }))
}

impl Store {
    /// Queues the answer to a federated memory request that read under a
    /// grant, checking the grant again in the same transaction (MG17).
    ///
    /// A grant can be revoked, or its grantor suspended, while the read
    /// runs. In one immediate transaction the grant must still be
    /// `active` and unexpired at `now`, name `read.namespace`, name
    /// `msg.peer` as its peer, and its grantor must be an `active` member.
    /// If so the message is queued with the checks of
    /// [`queue_federation_system_message`](Self::queue_federation_system_message)
    /// and one `memory_grant.read` record is appended: grant, grantor,
    /// grantee, peer, operation, namespace, result count, the request's
    /// event ID and the answer's rumor ID. If not, nothing is written and
    /// [`MemoryAnswerCommit::GrantGone`] is returned.
    ///
    /// # Errors
    ///
    /// [`FederationError::KindNotAllowed`] for a message not of
    /// [`MEMORY_ANSWER_KIND`], [`FederationError::UnknownPeer`],
    /// [`FederationError::PeerNotTrusted`],
    /// [`FederationError::DuplicateOutbox`] and
    /// [`FederationError::Database`]. Nothing is written on an error.
    pub fn queue_memory_answer(
        &mut self,
        read: &MemoryRead,
        msg: &NewOutboxMessage,
        now: UnixTime,
    ) -> Result<MemoryAnswerCommit, FederationError> {
        if msg.kind != MEMORY_ANSWER_KIND {
            return Err(FederationError::KindNotAllowed);
        }
        let tx = self.write()?;
        let grant = fetch_grant(&tx, read.grant_id)?.filter(|grant| {
            grant.is_live(now) && grant.allows(&read.namespace) && grant.peer == msg.peer
        });
        let Some(grant) = grant else {
            return Ok(MemoryAnswerCommit::GrantGone);
        };
        let grantor_active = is_active_member(&tx, grant.grantor)?;
        if !grantor_active {
            return Ok(MemoryAnswerCommit::GrantGone);
        }
        let entry = queue_outbox(&tx, Actor::System, msg, &AuditDetail::new(), now)?;
        let mut detail = grant_detail(&AuditDetail::new(), &grant);
        detail.insert("op".to_owned(), read.op.as_str().to_owned());
        detail.insert("namespace".to_owned(), read.namespace.clone());
        detail.insert("results".to_owned(), read.results.to_string());
        detail.insert("request".to_owned(), read.request_event.to_hex());
        detail.insert("rumor_id".to_owned(), msg.rumor_id.clone());
        detail.insert("outcome".to_owned(), "answered".to_owned());
        audit::append(&tx, now, Actor::System, action::MEMORY_GRANT_READ, &detail)?;
        tx.commit()?;
        Ok(MemoryAnswerCommit::Queued(entry))
    }

    /// Appends one `memory_grant.refused` record for a federated memory
    /// request that was not answered `ok`.
    ///
    /// The reason is local: the asker is sent only a status. A rumor ID
    /// that is not 64 lowercase hexadecimal digits is left out of the
    /// record.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn record_memory_refusal(
        &mut self,
        refusal: &MemoryRefusal<'_>,
        now: UnixTime,
    ) -> Result<(), DatabaseError> {
        let mut detail = AuditDetail::new();
        detail.insert("peer".to_owned(), refusal.peer.to_string());
        detail.insert("reason".to_owned(), refusal.reason.to_owned());
        if is_rumor_id(refusal.rumor_id) {
            detail.insert("rumor_id".to_owned(), refusal.rumor_id.to_owned());
        }
        if let Some(event) = refusal.request_event {
            detail.insert("request".to_owned(), event.to_hex());
        }
        if let Some(grantor) = refusal.grantor {
            detail.insert("grantor".to_owned(), grantor.to_string());
        }
        if let Some(grantee) = refusal.grantee {
            detail.insert("grantee".to_owned(), grantee.to_string());
        }
        detail.insert("outcome".to_owned(), "refused".to_owned());
        let tx = self.write()?;
        audit::append(
            &tx,
            now,
            Actor::System,
            action::MEMORY_GRANT_REFUSED,
            &detail,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Appends one `memory_grant.refused` record for a peer's refusals
    /// before any grant was identified ([`MemoryRefusalTally`]): the
    /// peer, `reason` (the reasons, comma-separated), `counts` (each
    /// `reason:count`), `count` (the total) and `since`. An empty tally
    /// writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn record_memory_refusal_tally(
        &mut self,
        tally: &MemoryRefusalTally<'_>,
        now: UnixTime,
    ) -> Result<(), DatabaseError> {
        if tally.counts.is_empty() {
            return Ok(());
        }
        let reasons: Vec<&str> = tally.counts.keys().copied().collect();
        let counts: Vec<String> = tally
            .counts
            .iter()
            .map(|(reason, count)| format!("{reason}:{count}"))
            .collect();
        let total = tally
            .counts
            .values()
            .fold(0u64, |sum, count| sum.saturating_add(*count));
        let mut detail = AuditDetail::new();
        detail.insert("peer".to_owned(), tally.peer.to_string());
        detail.insert("reason".to_owned(), reasons.join(","));
        detail.insert("counts".to_owned(), counts.join(","));
        detail.insert("count".to_owned(), total.to_string());
        detail.insert("since".to_owned(), tally.since.as_secs().to_string());
        detail.insert("outcome".to_owned(), "refused".to_owned());
        let tx = self.write()?;
        audit::append(
            &tx,
            now,
            Actor::System,
            action::MEMORY_GRANT_REFUSED,
            &detail,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Queues the node's status answer to a federated memory request
    /// refused before any grant was identified, without an audit record
    /// of its own: the refusal's [`MemoryRefusalTally`] counts it. Only
    /// [`MEMORY_ANSWER_KIND`] is taken, under the peer checks of
    /// [`queue_federation_system_message`](Self::queue_federation_system_message).
    ///
    /// # Errors
    ///
    /// [`FederationError::KindNotAllowed`] for any other kind;
    /// [`FederationError::UnknownPeer`], [`FederationError::PeerNotTrusted`]
    /// or [`FederationError::DuplicateOutbox`] as for that function;
    /// [`FederationError::Database`] if SQLite fails.
    pub fn queue_memory_status_answer(
        &mut self,
        msg: &NewOutboxMessage,
        now: UnixTime,
    ) -> Result<OutboxEntry, FederationError> {
        if msg.kind != MEMORY_ANSWER_KIND {
            return Err(FederationError::KindNotAllowed);
        }
        let tx = self.write()?;
        let entry = insert_outbox(&tx, msg, now)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Records the event ID of a federated memory request about to be
    /// executed, and returns whether it was new (MG15).
    ///
    /// `false` means the same signed request already arrived, in this or
    /// another rumor: the caller stops and sends nothing, since the first
    /// copy was answered. Rows are kept until
    /// [`prune_memory`](Self::prune_memory) removes them, which must be
    /// later than the signed request's freshness window.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn record_memory_request_seen(
        &mut self,
        event_id: EventId,
        now: UnixTime,
    ) -> Result<bool, DatabaseError> {
        let tx = self.write()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO memory_request_seen (event_id, received_at) VALUES (?1, ?2)",
            params![event_id.to_hex(), time_to_sql(now)?],
        )?;
        tx.commit()?;
        Ok(inserted == 1)
    }

    /// Queues a memory request a member asked this node to carry to a
    /// peer, and records it as pending, in one transaction (MG29).
    ///
    /// The member is the mutation's signer; that they are an `active`
    /// member is the caller's check. The replay check binds the operation
    /// ID to `federation.message_queued` and the peer, so a resend returns
    /// the stored response and queues nothing. The message is queued with
    /// the checks of
    /// [`queue_federation_system_message`](Self::queue_federation_system_message),
    /// under the member as actor, and one `pending` row is written under
    /// the rumor ID.
    ///
    /// # Errors
    ///
    /// [`FederationError::KindNotAllowed`] for a message not of
    /// [`MEMORY_REQUEST_KIND`], [`FederationError::UnknownPeer`],
    /// [`FederationError::PeerNotTrusted`],
    /// [`FederationError::DuplicateOutbox`],
    /// [`FederationError::OperationConflict`] and
    /// [`FederationError::Database`]. Nothing is written on an error.
    pub fn queue_memory_remote_request<F>(
        &mut self,
        mutation: &Mutation,
        msg: &NewOutboxMessage,
        respond: F,
    ) -> Result<Outcome<OutboxEntry>, FederationError>
    where
        F: FnOnce(&OutboxEntry) -> StoredResponse,
    {
        if msg.kind != MEMORY_REQUEST_KIND {
            return Err(FederationError::KindNotAllowed);
        }
        let tx = self.write()?;
        let bound = mutation.bound_to(format!("memory-remote:{}", msg.peer));
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::FEDERATION_MESSAGE_QUEUED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let now = bound.now();
        let member = Actor::Principal(bound.actor());
        let entry = queue_outbox(&tx, member, msg, &mutation_detail(&bound), now)?;
        tx.execute(
            "INSERT INTO memory_remote_request \
             (rumor_id, member, peer, state, answer, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 'pending', NULL, ?4, ?4)",
            params![
                msg.rumor_id,
                bound.actor().to_string(),
                msg.peer.to_string(),
                time_to_sql(now)?,
            ],
        )?;
        let response = respond(&entry);
        mutation::record(&tx, &bound, action::FEDERATION_MESSAGE_QUEUED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: entry,
            response,
        })
    }

    /// Stores the answer to a pending remote request, and returns whether
    /// it was stored.
    ///
    /// The row must be `pending`, its peer must be `sender` (the verified
    /// sender of the answer) and it must have been queued at or after
    /// `pending_since`, the caller's expiry bound. An answer for an
    /// unknown rumor, from another node, to a request already answered or
    /// to one that has expired changes nothing and returns `false`, and so
    /// does an answer for a member who is no longer `active`.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn record_memory_remote_answer(
        &mut self,
        rumor_id: &str,
        sender: DidNostr,
        answer: &str,
        pending_since: UnixTime,
        now: UnixTime,
    ) -> Result<bool, DatabaseError> {
        let tx = self.write()?;
        // The answer is one member's: it is not kept for a member who is
        // suspended or gone since asking (D07).
        let asked_by = fetch_remote(&tx, rumor_id)?.map(|request| request.member);
        let active = match asked_by {
            Some(member) => is_active_member(&tx, member)?,
            None => false,
        };
        if !active {
            return Ok(false);
        }
        let changed = tx.execute(
            "UPDATE memory_remote_request SET state = 'answered', answer = ?3, updated_at = ?5 \
             WHERE rumor_id = ?1 AND peer = ?2 AND state = 'pending' AND created_at >= ?4",
            params![
                rumor_id,
                sender.to_string(),
                answer,
                time_to_sql(pending_since)?,
                time_to_sql(now)?,
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Returns one remote request by its rumor ID.
    ///
    /// Only the member who asked may be shown it; the caller compares
    /// [`MemoryRemoteRequest::member`] with the signer.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn memory_remote_request(
        &self,
        rumor_id: &str,
    ) -> Result<Option<MemoryRemoteRequest>, DatabaseError> {
        if self.schema < STEP6_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_remote(&self.conn, rumor_id)
    }

    /// Deletes a remote request once its answer has been read by the
    /// member who asked, and returns whether a row went.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn delete_memory_remote_request(
        &mut self,
        rumor_id: &str,
        member: DidNostr,
    ) -> Result<bool, DatabaseError> {
        let tx = self.write()?;
        let deleted = tx.execute(
            "DELETE FROM memory_remote_request WHERE rumor_id = ?1 AND member = ?2",
            params![rumor_id, member.to_string()],
        )?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    /// Deletes at most `batch` executed-request records received before
    /// `seen_cutoff` and at most `batch` remote requests last changed
    /// before `remote_cutoff`, whatever their state, returning how many of
    /// each went.
    ///
    /// Call it repeatedly until both counts are below `batch`. The
    /// controller passes one hour ago and ten minutes ago. `seen_cutoff`
    /// must be further back than the signed request's freshness window,
    /// or a pruned request replayed inside the window would run again.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn prune_memory(
        &mut self,
        seen_cutoff: UnixTime,
        remote_cutoff: UnixTime,
        batch: usize,
    ) -> Result<(usize, usize), DatabaseError> {
        if self.schema < STEP6_SCHEMA_VERSION {
            return Ok((0, 0));
        }
        let batch = to_sql_int(u64::try_from(batch).map_err(|_| DatabaseError::out_of_range())?)?;
        let tx = self.write()?;
        let seen = tx.execute(
            "DELETE FROM memory_request_seen WHERE rowid IN \
             (SELECT rowid FROM memory_request_seen WHERE received_at < ?1 \
              ORDER BY received_at LIMIT ?2)",
            params![time_to_sql(seen_cutoff)?, batch],
        )?;
        let remote = tx.execute(
            "DELETE FROM memory_remote_request WHERE rowid IN \
             (SELECT rowid FROM memory_remote_request WHERE updated_at < ?1 \
              ORDER BY updated_at LIMIT ?2)",
            params![time_to_sql(remote_cutoff)?, batch],
        )?;
        tx.commit()?;
        Ok((seen, remote))
    }
}
