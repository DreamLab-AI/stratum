//! Memory grants (Step 4e): a member's grant of read access to named
//! memory namespaces for one principal on one trusted federation peer.
//!
//! A grant is made by the member's own signed request and its identifier
//! is that request's event ID. One grant per grantor, peer and grantee is
//! live at a time; a newer one replaces it in the same transaction. A
//! grant is revoked by its grantor, by a newer grant, by the
//! administrator withdrawing the peer, or by the grantor's archive or
//! removal, each inside the transaction that causes it. Suspension revokes
//! nothing: the caller refuses a suspended grantor at each request and the
//! grant works again on resume. Expiry is not a state; it is compared at
//! each read.

use rusqlite::{params, Connection, Row};
use stratum_node_core::{
    is_valid_memory_namespace, DidNostr, EventId, FederationDirection, MemberState, MemoryAccess,
    MemoryGrantRevocation, MemoryGrantState, MemoryGrantView, PeerState, UnixTime,
    MAX_MEMORY_GRANTS_PER_MEMBER, MAX_MEMORY_GRANT_NAMESPACES, MAX_MEMORY_GRANT_SECS,
    MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};

use crate::audit::{self, action, Actor, AuditDetail};
use crate::db::{did_from_sql, time_from_sql, time_to_sql, to_sql_int, DatabaseError};
use crate::error::MemoryGrantError;
use crate::federation::fetch_peer;
use crate::membership::{member, Member};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::DB_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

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
    let eligible = fetch_peer(tx, new.peer)?.is_some_and(|peer| {
        peer.state == PeerState::Trusted
            && peer.directions == FederationDirection::Both
            && peer.allowed_kinds.contains(&MEMORY_REQUEST_KIND)
            && peer.allowed_kinds.contains(&MEMORY_ANSWER_KIND)
    });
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
    /// included. The row is inserted under the request's event ID,
    /// `memory_grant.created` is appended and `respond`'s response stored.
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
        if self.schema < DB_SCHEMA_VERSION {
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
        if self.schema < DB_SCHEMA_VERSION {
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
        if self.schema < DB_SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(fetch_active(&self.conn, grantor, peer, grantee)?.filter(|grant| grant.is_live(now)))
    }
}
