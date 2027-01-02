//! Node-to-node federation peers, durable outbox and deduplicated inbox
//! (Step 4a).

use rusqlite::{params, Connection, OptionalExtension, Row};
use stratum_node_core::{
    is_memory_kind, is_receipted_kind, is_valid_relay_url, DidNostr, FederationDirection,
    OutboxState, PeerState, Sha256Digest, UnixTime, FEDERATION_RECEIPT_KIND, MEMORY_ANSWER_KIND,
};

use crate::audit::{self, action, Actor, AppendAuditError, AuditDetail, Checkpoint};
use crate::db::{
    did_from_sql, from_sql_int, time_from_sql, time_to_sql, to_sql_int, DatabaseError,
};
use crate::error::FederationError;
use crate::membership::{is_active_member, require_administrator, AdminRefusal};
use crate::mutation::{self, Mutation, Outcome, ReplayCheck, StoredResponse};
use crate::schema::STEP5_SCHEMA_VERSION;
use crate::store::{mutation_detail, Store};

/// Maximum length of `last_error` stored on an outbox entry.
const MAX_OUTBOX_ERROR_LEN: usize = 512;

/// `last_error` of a message cancelled because its peer was withdrawn.
const WITHDRAWN_BEFORE_DELIVERY: &str = "peer withdrawn before delivery";

/// A federation peer row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationPeer {
    /// The peer node's DID (`did:nostr:<hex>`).
    pub peer: DidNostr,
    /// The `wss://` relay URL used to exchange gift-wrapped events.
    pub relay_url: String,
    /// Permitted message directions.
    pub directions: FederationDirection,
    /// Allowed inner rumor kinds.
    pub allowed_kinds: Vec<u16>,
    /// Current trust state (`trusted` or `withdrawn`).
    pub state: PeerState,
    /// Last modification timestamp.
    pub updated_at: UnixTime,
}

/// Parameters for introducing or updating a federation peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPeer {
    /// The peer node's DID.
    pub peer: DidNostr,
    /// The `wss://` relay URL.
    pub relay_url: String,
    /// Permitted directions.
    pub directions: FederationDirection,
    /// Allowed inner rumor kinds (must be non-empty).
    pub allowed_kinds: Vec<u16>,
}

/// A durable outbound federation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    /// Canonical 64-hex rumor ID.
    pub rumor_id: String,
    /// Recipient peer node DID.
    pub peer: DidNostr,
    /// Inner rumor kind.
    pub kind: u16,
    /// Serialised NIP-59 kind `1059` gift wrap event JSON.
    pub wrap_json: String,
    /// Delivery state (`queued`, `published`, `committed` or `failed`).
    pub state: OutboxState,
    /// Number of publish attempts made.
    pub attempts: u64,
    /// Whether the relay returned NIP-20 `OK true`.
    pub relay_ok: bool,
    /// Last delivery error, if any.
    pub last_error: Option<String>,
    /// Earliest timestamp for the next delivery attempt.
    pub next_retry_at: UnixTime,
    /// Time the message was queued.
    pub created_at: UnixTime,
    /// Time of the last state change.
    pub updated_at: UnixTime,
}

/// Parameters for queuing an outbound federation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutboxMessage {
    /// Canonical 64-hex rumor ID.
    pub rumor_id: String,
    /// Target peer node DID.
    pub peer: DidNostr,
    /// Inner rumor kind.
    pub kind: u16,
    /// Serialised NIP-59 kind `1059` gift wrap event JSON.
    pub wrap_json: String,
}

/// A committed inbound federation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxEntry {
    /// Verified sender node DID (from NIP-59 seal author).
    pub sender: DidNostr,
    /// Local recipient node DID.
    pub recipient: DidNostr,
    /// Canonical 64-hex rumor ID.
    pub rumor_id: String,
    /// Inner rumor kind.
    pub kind: u16,
    /// Plaintext content from the verified inner rumor. Always empty for
    /// the two memory kinds (Step 4e): their content is never stored, so
    /// for those rows `rumor_id` cannot be recomputed from the row.
    pub content: String,
    /// Optional recipient member DID.
    pub recipient_member: Option<DidNostr>,
    /// Rumor creation timestamp.
    pub created_at: UnixTime,
    /// Local commit timestamp.
    pub received_at: UnixTime,
}

/// Parameters for committing a verified inbound federation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewInboxMessage {
    /// Verified sender node DID (from NIP-59 seal author).
    pub sender: DidNostr,
    /// Local recipient node DID.
    pub recipient: DidNostr,
    /// Canonical 64-hex rumor ID.
    pub rumor_id: String,
    /// Inner rumor kind.
    pub kind: u16,
    /// Plaintext content from the verified inner rumor.
    pub content: String,
    /// The member the message names as its recipient; `None` when it names
    /// none and is for the node itself.
    pub recipient_member: Option<NamedRecipient>,
    /// Rumor creation timestamp.
    pub created_at: UnixTime,
}

/// The member an inbound message names as its recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NamedRecipient {
    /// A DID, member of this node or not.
    Member(DidNostr),
    /// The message names a recipient that cannot be read, or more than one.
    /// Never taken: it was meant for somebody, and not for the node.
    Unreadable,
}

/// Result of attempting to commit a verified inbound federation message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InboxCommit {
    /// The message was accepted and durably committed to the inbox.
    Committed(InboxEntry),
    /// A message with the same `(sender, recipient, rumor_id)` was already
    /// committed; no duplicate row was written.
    Duplicate,
    /// The sender is unknown, withdrawn, not allowed inbound, or the kind is
    /// not permitted; zero inbox rows were written and a rejection was audited.
    Rejected {
        /// Short machine-readable reason recorded in the audit log.
        reason: String,
    },
}

/// Why a message of `kind` is refused from `peer` as the peer's row stands,
/// or `None` when it is allowed.
pub(crate) fn inbound_refusal(peer: Option<&FederationPeer>, kind: u16) -> Option<&'static str> {
    match peer {
        None => Some("unknown_peer"),
        Some(p) if p.state != PeerState::Trusted => Some("peer_withdrawn"),
        Some(p) if !p.directions.allows_inbound() => Some("direction_not_allowed"),
        Some(p) if !p.allowed_kinds.contains(&kind) => Some("kind_not_allowed"),
        Some(_) => None,
    }
}

fn admin_refusal(refusal: AdminRefusal) -> FederationError {
    match refusal {
        AdminRefusal::NotBound => FederationError::NotBound,
        AdminRefusal::NotAdministrator => FederationError::NotAdministrator,
        AdminRefusal::Database(error) => FederationError::Database(error),
    }
}

fn bound_peer(mutation: &Mutation, peer: DidNostr) -> Mutation {
    mutation.bound_to(format!("federation-peer:{peer}"))
}

fn direction_from_sql(raw: &str) -> Result<FederationDirection, DatabaseError> {
    match raw {
        "inbound" => Ok(FederationDirection::Inbound),
        "outbound" => Ok(FederationDirection::Outbound),
        "both" => Ok(FederationDirection::Both),
        _ => Err(DatabaseError::corrupt("federation direction")),
    }
}

fn peer_state_from_sql(raw: &str) -> Result<PeerState, DatabaseError> {
    match raw {
        "trusted" => Ok(PeerState::Trusted),
        "withdrawn" => Ok(PeerState::Withdrawn),
        _ => Err(DatabaseError::corrupt("federation peer state")),
    }
}

fn outbox_state_from_sql(raw: &str) -> Result<OutboxState, DatabaseError> {
    match raw {
        "queued" => Ok(OutboxState::Queued),
        "published" => Ok(OutboxState::Published),
        "committed" => Ok(OutboxState::Committed),
        "failed" => Ok(OutboxState::Failed),
        _ => Err(DatabaseError::corrupt("federation outbox state")),
    }
}

fn decode_kinds(raw: &str) -> Result<Vec<u16>, DatabaseError> {
    serde_json::from_str(raw).map_err(|_| DatabaseError::corrupt("federation allowed kinds"))
}

fn encode_kinds(kinds: &[u16]) -> Result<String, DatabaseError> {
    let mut sorted = kinds.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    serde_json::to_string(&sorted).map_err(|_| DatabaseError::corrupt("federation allowed kinds"))
}

fn row_to_peer(row: &Row<'_>) -> Result<FederationPeer, DatabaseError> {
    let peer: String = row.get(0)?;
    let relay_url: String = row.get(1)?;
    let directions: String = row.get(2)?;
    let allowed_kinds: String = row.get(3)?;
    let state: String = row.get(4)?;
    let updated_at: i64 = row.get(5)?;
    Ok(FederationPeer {
        peer: did_from_sql(&peer)?,
        relay_url,
        directions: direction_from_sql(&directions)?,
        allowed_kinds: decode_kinds(&allowed_kinds)?,
        state: peer_state_from_sql(&state)?,
        updated_at: time_from_sql(updated_at)?,
    })
}

fn row_to_outbox(row: &Row<'_>) -> Result<OutboxEntry, DatabaseError> {
    let rumor_id: String = row.get(0)?;
    let peer: String = row.get(1)?;
    let kind_raw: i64 = row.get(2)?;
    let wrap_json: String = row.get(3)?;
    let state: String = row.get(4)?;
    let attempts: i64 = row.get(5)?;
    let relay_ok: i64 = row.get(6)?;
    let last_error: Option<String> = row.get(7)?;
    let next_retry_at: i64 = row.get(8)?;
    let created_at: i64 = row.get(9)?;
    let updated_at: i64 = row.get(10)?;
    let kind = u16::try_from(kind_raw).map_err(|_| DatabaseError::corrupt("federation kind"))?;
    Ok(OutboxEntry {
        rumor_id,
        peer: did_from_sql(&peer)?,
        kind,
        wrap_json,
        state: outbox_state_from_sql(&state)?,
        attempts: from_sql_int(attempts, "federation attempts")?,
        relay_ok: relay_ok != 0,
        last_error,
        next_retry_at: time_from_sql(next_retry_at)?,
        created_at: time_from_sql(created_at)?,
        updated_at: time_from_sql(updated_at)?,
    })
}

fn row_to_inbox(row: &Row<'_>) -> Result<InboxEntry, DatabaseError> {
    let sender: String = row.get(0)?;
    let recipient: String = row.get(1)?;
    let rumor_id: String = row.get(2)?;
    let kind_raw: i64 = row.get(3)?;
    let content: String = row.get(4)?;
    let recipient_member: Option<String> = row.get(5)?;
    let created_at: i64 = row.get(6)?;
    let received_at: i64 = row.get(7)?;
    let kind = u16::try_from(kind_raw).map_err(|_| DatabaseError::corrupt("federation kind"))?;
    let recipient_member = recipient_member.as_deref().map(did_from_sql).transpose()?;
    Ok(InboxEntry {
        sender: did_from_sql(&sender)?,
        recipient: did_from_sql(&recipient)?,
        rumor_id,
        kind,
        content,
        recipient_member,
        created_at: time_from_sql(created_at)?,
        received_at: time_from_sql(received_at)?,
    })
}

pub(crate) fn fetch_peer(
    tx: &Connection,
    peer: DidNostr,
) -> Result<Option<FederationPeer>, DatabaseError> {
    let mut stmt = tx.prepare(
        "SELECT peer, relay_url, directions, allowed_kinds, state, updated_at \
         FROM federation_peer WHERE peer = ?1",
    )?;
    let mut rows = stmt.query(params![peer.to_string()])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_peer(row)?)),
        None => Ok(None),
    }
}

pub(crate) fn fetch_outbox(
    tx: &Connection,
    rumor_id: &str,
) -> Result<Option<OutboxEntry>, DatabaseError> {
    let mut stmt = tx.prepare(
        "SELECT rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, \
                last_error, next_retry_at, created_at, updated_at \
         FROM federation_outbox WHERE rumor_id = ?1",
    )?;
    let mut rows = stmt.query(params![rumor_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_outbox(row)?)),
        None => Ok(None),
    }
}

/// Queues a wrapped message in the caller's transaction: the peer checks
/// of [`Store::queue_federation_message`], the duplicate check, the outbox
/// row and the `federation.message_queued` record, whose detail starts
/// from `base`.
pub(crate) fn queue_outbox(
    tx: &Connection,
    actor: Actor,
    msg: &NewOutboxMessage,
    base: &AuditDetail,
    now: UnixTime,
) -> Result<OutboxEntry, FederationError> {
    let entry = insert_outbox(tx, msg, now)?;
    let mut detail = base.clone();
    detail.insert("peer".to_owned(), msg.peer.to_string());
    detail.insert("rumor_id".to_owned(), msg.rumor_id.clone());
    detail.insert("kind".to_owned(), msg.kind.to_string());
    detail.insert(
        "outcome".to_owned(),
        OutboxState::Queued.as_str().to_owned(),
    );
    audit::append(tx, now, actor, action::FEDERATION_MESSAGE_QUEUED, &detail)?;
    Ok(entry)
}

/// The peer checks of [`queue_outbox`] and the outbox row, without the
/// audit record: the peer is known, trusted, allows outbound and the kind,
/// and the rumor is not queued already.
pub(crate) fn insert_outbox(
    tx: &Connection,
    msg: &NewOutboxMessage,
    now: UnixTime,
) -> Result<OutboxEntry, FederationError> {
    let peer = fetch_peer(tx, msg.peer)?.ok_or(FederationError::UnknownPeer)?;
    if peer.state != PeerState::Trusted
        || !peer.directions.allows_outbound()
        || !peer.allowed_kinds.contains(&msg.kind)
    {
        return Err(FederationError::PeerNotTrusted);
    }
    if fetch_outbox(tx, &msg.rumor_id)?.is_some() {
        return Err(FederationError::DuplicateOutbox);
    }
    tx.execute(
        "INSERT INTO federation_outbox \
         (rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, last_error, \
          next_retry_at, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, 'queued', 0, 0, NULL, ?5, ?5, ?5)",
        params![
            msg.rumor_id,
            msg.peer.to_string(),
            i64::from(msg.kind),
            msg.wrap_json,
            time_to_sql(now)?,
        ],
    )?;
    Ok(fetch_outbox(tx, &msg.rumor_id)?.ok_or(DatabaseError::corrupt("federation row"))?)
}

/// Cancels every message still queued for `peer` in the caller's
/// transaction and returns how many there were. Each becomes `failed`, so
/// the sender reads the reason in the outbox and the prune removes it in
/// time.
fn cancel_queued(tx: &Connection, peer: DidNostr, now: UnixTime) -> Result<usize, DatabaseError> {
    Ok(tx.execute(
        "UPDATE federation_outbox \
         SET state = 'failed', last_error = ?2, updated_at = ?3 \
         WHERE peer = ?1 AND state = 'queued'",
        params![
            peer.to_string(),
            WITHDRAWN_BEFORE_DELIVERY,
            time_to_sql(now)?
        ],
    )?)
}

fn truncate_error(err: &str) -> String {
    if err.len() <= MAX_OUTBOX_ERROR_LEN {
        return err.to_owned();
    }
    let mut end = MAX_OUTBOX_ERROR_LEN;
    while !err.is_char_boundary(end) {
        end -= 1;
    }
    err[..end].to_owned()
}

impl Store {
    /// Lists every federation peer ordered by peer DID.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn federation_peers(&self) -> Result<Vec<FederationPeer>, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT peer, relay_url, directions, allowed_kinds, state, updated_at \
             FROM federation_peer ORDER BY peer ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row_to_peer(row)?);
        }
        Ok(out)
    }

    /// Returns one federation peer by DID.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn federation_peer(&self, peer: DidNostr) -> Result<Option<FederationPeer>, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(None);
        }
        fetch_peer(&self.conn, peer)
    }

    /// Introduces a new trusted federation peer or updates / re-introduces an
    /// existing one (administrator-signed).
    ///
    /// When the peer as written is no longer eligible for memory grants
    /// (a memory kind is missing or the direction is not both), every live
    /// grant naming it is revoked in the same transaction with reason
    /// `peer_withdrawn` (Step 4e), so restoring the kinds later restores
    /// none of them.
    ///
    /// Trusting a withdrawn peer again sends nothing queued before: any
    /// message still queued for it is cancelled, as
    /// [`withdraw_federation_peer`](Self::withdraw_federation_peer) does.
    ///
    /// # Errors
    ///
    /// Returns [`FederationError`] if no administrator is bound, the signer is
    /// not the administrator, the relay URL or allowed kinds are invalid, or
    /// SQLite fails.
    pub fn upsert_federation_peer<F>(
        &mut self,
        mutation: &Mutation,
        peer: &NewPeer,
        respond: F,
    ) -> Result<Outcome<FederationPeer>, FederationError>
    where
        F: FnOnce(&FederationPeer) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_peer(mutation, peer.peer);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::FEDERATION_PEER_ADDED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        if !is_valid_relay_url(&peer.relay_url) {
            return Err(FederationError::InvalidRelayUrl);
        }
        if peer.allowed_kinds.is_empty() {
            return Err(FederationError::EmptyAllowedKinds);
        }
        let kinds_json = encode_kinds(&peer.allowed_kinds)?;
        let now_sql = time_to_sql(bound.now())?;
        let was_withdrawn =
            fetch_peer(&tx, peer.peer)?.is_some_and(|known| known.state == PeerState::Withdrawn);
        let cancelled = if was_withdrawn {
            cancel_queued(&tx, peer.peer, bound.now())?
        } else {
            0
        };
        tx.execute(
            "INSERT INTO federation_peer (peer, relay_url, directions, allowed_kinds, state, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 'trusted', ?5) \
             ON CONFLICT(peer) DO UPDATE SET \
               relay_url = excluded.relay_url, \
               directions = excluded.directions, \
               allowed_kinds = excluded.allowed_kinds, \
               state = 'trusted', \
               updated_at = excluded.updated_at",
            params![
                peer.peer.to_string(),
                peer.relay_url,
                peer.directions.as_str(),
                kinds_json,
                now_sql,
            ],
        )?;
        let mut detail = mutation_detail(&bound);
        detail.insert("peer".to_owned(), peer.peer.to_string());
        detail.insert("relay_url".to_owned(), peer.relay_url.clone());
        detail.insert("directions".to_owned(), peer.directions.as_str().to_owned());
        detail.insert("allowed_kinds".to_owned(), kinds_json);
        detail.insert("outcome".to_owned(), PeerState::Trusted.as_str().to_owned());
        if cancelled > 0 {
            detail.insert("messages_cancelled".to_owned(), cancelled.to_string());
        }
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::FEDERATION_PEER_ADDED,
            &detail,
        )?;
        let value = fetch_peer(&tx, peer.peer)?.ok_or(DatabaseError::corrupt("federation row"))?;
        if !crate::memory::memory_eligible(&value) {
            let mut cause = mutation_detail(&bound);
            cause.insert("cause".to_owned(), "peer_ineligible".to_owned());
            crate::memory::revoke_grants(
                &tx,
                crate::memory::GrantScope::Peer(peer.peer),
                stratum_node_core::MemoryGrantRevocation::PeerWithdrawn,
                Actor::Principal(admin),
                &cause,
                bound.now(),
            )?;
        }
        let response = respond(&value);
        mutation::record(&tx, &bound, action::FEDERATION_PEER_ADDED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Withdraws trust from a federation peer (administrator-signed).
    ///
    /// Every live memory grant that names the peer is revoked in the same
    /// transaction, with reason `peer_withdrawn` and one
    /// `memory_grant.revoked` record each (Step 4e).
    ///
    /// Every message still queued for the peer is cancelled in the same
    /// transaction (D07): it becomes `failed` with `last_error` "peer
    /// withdrawn before delivery", and the `federation.peer_withdrawn`
    /// record carries their number as `messages_cancelled`. Messages for
    /// other peers, and ones already published, are not touched.
    ///
    /// # Errors
    ///
    /// Returns [`FederationError`] if no administrator is bound, the signer is
    /// not the administrator, the peer is unknown or already withdrawn, or
    /// SQLite fails.
    pub fn withdraw_federation_peer<F>(
        &mut self,
        mutation: &Mutation,
        peer: DidNostr,
        respond: F,
    ) -> Result<Outcome<FederationPeer>, FederationError>
    where
        F: FnOnce(&FederationPeer) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_peer(mutation, peer);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::FEDERATION_PEER_WITHDRAWN)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let existing = fetch_peer(&tx, peer)?.ok_or(FederationError::UnknownPeer)?;
        if existing.state == PeerState::Withdrawn {
            return Err(FederationError::AlreadyWithdrawn);
        }
        tx.execute(
            "UPDATE federation_peer SET state = 'withdrawn', updated_at = ?2 WHERE peer = ?1",
            params![peer.to_string(), time_to_sql(bound.now())?],
        )?;
        let cancelled = cancel_queued(&tx, peer, bound.now())?;
        crate::receipt::clear_due(&tx, peer)?;
        let mut detail = mutation_detail(&bound);
        detail.insert("peer".to_owned(), peer.to_string());
        detail.insert("messages_cancelled".to_owned(), cancelled.to_string());
        detail.insert(
            "outcome".to_owned(),
            PeerState::Withdrawn.as_str().to_owned(),
        );
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::FEDERATION_PEER_WITHDRAWN,
            &detail,
        )?;
        // Step 4e: every live memory grant that names the peer goes with
        // it, in this transaction, so trusting the peer again restores
        // none of them.
        let mut cause = mutation_detail(&bound);
        cause.insert("cause".to_owned(), "peer_withdrawal".to_owned());
        crate::memory::revoke_grants(
            &tx,
            crate::memory::GrantScope::Peer(peer),
            stratum_node_core::MemoryGrantRevocation::PeerWithdrawn,
            Actor::Principal(admin),
            &cause,
            bound.now(),
        )?;
        let value = fetch_peer(&tx, peer)?.ok_or(DatabaseError::corrupt("federation row"))?;
        let response = respond(&value);
        mutation::record(&tx, &bound, action::FEDERATION_PEER_WITHDRAWN, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Queues a wrapped outbound federation message for a trusted peer
    /// (administrator-signed).
    ///
    /// # Errors
    ///
    /// Returns [`FederationError`] if the signer is not the administrator, the
    /// peer is unknown or not trusted for outbound delivery of this kind, the
    /// rumor is already queued, or SQLite fails.
    pub fn queue_federation_message<F>(
        &mut self,
        mutation: &Mutation,
        msg: &NewOutboxMessage,
        respond: F,
    ) -> Result<Outcome<OutboxEntry>, FederationError>
    where
        F: FnOnce(&OutboxEntry) -> StoredResponse,
    {
        let tx = self.write()?;
        let bound = bound_peer(mutation, msg.peer);
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::FEDERATION_MESSAGE_QUEUED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let peer = fetch_peer(&tx, msg.peer)?.ok_or(FederationError::UnknownPeer)?;
        if peer.state != PeerState::Trusted
            || !peer.directions.allows_outbound()
            || !peer.allowed_kinds.contains(&msg.kind)
        {
            return Err(FederationError::PeerNotTrusted);
        }
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM federation_outbox WHERE rumor_id = ?1",
                params![msg.rumor_id],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(FederationError::DuplicateOutbox);
        }
        let now_sql = time_to_sql(bound.now())?;
        tx.execute(
            "INSERT INTO federation_outbox \
             (rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, last_error, \
              next_retry_at, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 'queued', 0, 0, NULL, ?5, ?5, ?5)",
            params![
                msg.rumor_id,
                msg.peer.to_string(),
                i64::from(msg.kind),
                msg.wrap_json,
                now_sql,
            ],
        )?;
        let mut detail = mutation_detail(&bound);
        detail.insert("peer".to_owned(), msg.peer.to_string());
        detail.insert("rumor_id".to_owned(), msg.rumor_id.clone());
        detail.insert("kind".to_owned(), msg.kind.to_string());
        detail.insert(
            "outcome".to_owned(),
            OutboxState::Queued.as_str().to_owned(),
        );
        audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::FEDERATION_MESSAGE_QUEUED,
            &detail,
        )?;
        let value =
            fetch_outbox(&tx, &msg.rumor_id)?.ok_or(DatabaseError::corrupt("federation row"))?;
        let response = respond(&value);
        mutation::record(&tx, &bound, action::FEDERATION_MESSAGE_QUEUED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh { value, response })
    }

    /// Queues a wrapped outbound federation message without an
    /// administrator's signature, for a message the node itself sends:
    /// the answer to a federated memory request, under `actor` (the node,
    /// [`Actor::System`]). A member's request goes by
    /// [`queue_memory_remote_request`](Self::queue_memory_remote_request).
    ///
    /// It makes the same peer checks as
    /// [`queue_federation_message`](Self::queue_federation_message) (the
    /// peer is known, `trusted`, allows outbound delivery and allows the
    /// kind), refuses a rumor already in the outbox, and appends the same
    /// `federation.message_queued` record, under `actor`. There is no
    /// replay table entry: the caller decides who may send and how often.
    /// Whether the node's egress is enabled is the caller's check, as it
    /// is for the administrator's route. Only the answer kind
    /// ([`MEMORY_ANSWER_KIND`]) is queued here: any other kind needs the
    /// administrator's route or its own function.
    ///
    /// # Errors
    ///
    /// [`FederationError::KindNotAllowed`], [`FederationError::UnknownPeer`],
    /// [`FederationError::PeerNotTrusted`],
    /// [`FederationError::DuplicateOutbox`] and
    /// [`FederationError::Database`]. Nothing is written on an error.
    pub fn queue_federation_system_message(
        &mut self,
        actor: Actor,
        msg: &NewOutboxMessage,
        now: UnixTime,
    ) -> Result<OutboxEntry, FederationError> {
        if msg.kind != MEMORY_ANSWER_KIND {
            return Err(FederationError::KindNotAllowed);
        }
        let tx = self.write()?;
        let entry = queue_outbox(&tx, actor, msg, &AuditDetail::new(), now)?;
        tx.commit()?;
        Ok(entry)
    }

    /// Returns queued outbound messages due for delivery at or before `now`
    /// whose target peer is still trusted and permits outbound delivery.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn due_federation_outbox(
        &self,
        now: UnixTime,
        limit: usize,
    ) -> Result<Vec<(OutboxEntry, String)>, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT o.rumor_id, o.peer, o.kind, o.wrap_json, o.state, o.attempts, o.relay_ok, \
                    o.last_error, o.next_retry_at, o.created_at, o.updated_at, p.relay_url \
             FROM federation_outbox o \
             JOIN federation_peer p ON p.peer = o.peer \
             WHERE o.state = 'queued' \
               AND o.next_retry_at <= ?1 \
               AND p.state = 'trusted' \
               AND p.directions IN ('outbound', 'both') \
             ORDER BY o.next_retry_at ASC, o.created_at ASC \
             LIMIT ?2",
        )?;
        let limit_u64 = u64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?;
        let mut rows = stmt.query(params![time_to_sql(now)?, to_sql_int(limit_u64)?])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let entry = row_to_outbox(row)?;
            let relay_url: String = row.get(11)?;
            out.push((entry, relay_url));
        }
        Ok(out)
    }

    /// Whether the message `rumor_id` is still queued for a peer that is
    /// trusted and permits outbound delivery. The worker asks before each
    /// send, because the batch it read may be older than a withdrawal.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn federation_message_is_sendable(&self, rumor_id: &str) -> Result<bool, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM federation_outbox o \
             JOIN federation_peer p ON p.peer = o.peer \
             WHERE o.rumor_id = ?1 AND o.state = 'queued' \
               AND p.state = 'trusted' AND p.directions IN ('outbound', 'both'))",
            params![rumor_id],
            |row| row.get(0),
        )?)
    }

    /// Marks a queued outbound message as published after NIP-20 `OK true`.
    /// A message the peer's receipt has already made `committed` keeps that
    /// state, and the relay's answer is recorded all the same.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn mark_federation_published(
        &mut self,
        rumor_id: &str,
        now: UnixTime,
    ) -> Result<Option<OutboxEntry>, DatabaseError> {
        let tx = self.write()?;
        let now_sql = time_to_sql(now)?;
        let changed = tx.execute(
            "UPDATE federation_outbox \
             SET state = CASE state WHEN 'queued' THEN 'published' ELSE state END, \
                 attempts = attempts + 1, relay_ok = 1, last_error = NULL, updated_at = ?2 \
             WHERE rumor_id = ?1 \
               AND (state = 'queued' OR (state = 'committed' AND relay_ok = 0))",
            params![rumor_id, now_sql],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let entry = fetch_outbox(&tx, rumor_id)?.ok_or(DatabaseError::corrupt("federation row"))?;
        let mut detail = AuditDetail::new();
        detail.insert("peer".to_owned(), entry.peer.to_string());
        detail.insert("rumor_id".to_owned(), entry.rumor_id.clone());
        detail.insert("attempts".to_owned(), entry.attempts.to_string());
        detail.insert(
            "outcome".to_owned(),
            OutboxState::Published.as_str().to_owned(),
        );
        audit::append(
            &tx,
            now,
            Actor::System,
            action::FEDERATION_MESSAGE_DELIVERED,
            &detail,
        )?;
        tx.commit()?;
        Ok(Some(entry))
    }

    /// Records a failed publish attempt and schedules the next retry.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn record_federation_retry(
        &mut self,
        rumor_id: &str,
        error: &str,
        next_retry_at: UnixTime,
        now: UnixTime,
    ) -> Result<Option<OutboxEntry>, DatabaseError> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE federation_outbox \
             SET attempts = attempts + 1, last_error = ?2, next_retry_at = ?3, updated_at = ?4 \
             WHERE rumor_id = ?1 AND state = 'queued'",
            params![
                rumor_id,
                truncate_error(error),
                time_to_sql(next_retry_at)?,
                time_to_sql(now)?,
            ],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let entry = fetch_outbox(&tx, rumor_id)?.ok_or(DatabaseError::corrupt("federation row"))?;
        tx.commit()?;
        Ok(Some(entry))
    }

    /// Commits a verified inbound federation message to the inbox if the sender
    /// is currently trusted for inbound delivery and allows the kind,
    /// deduplicating by `(sender, recipient, rumor_id)`.
    ///
    /// A message that names a member as its recipient is taken only while
    /// that member is `active` (D07); one that names no member is the
    /// node's own. If the sender is unknown, withdrawn, disallowed inbound,
    /// the kind is not permitted or the named recipient is not an active
    /// member, writes nothing and returns [`InboxCommit::Rejected`];
    /// the caller counts it and records the tally with
    /// [`record_federation_rejections`](Self::record_federation_rejections).
    ///
    /// A message of a receipted kind from a peer that may be sent delivery
    /// receipts is marked as due one in the same transaction
    /// ([`due_federation_receipts`](Self::due_federation_receipts)).
    ///
    /// For the two memory kinds (Step 4e,
    /// [`is_memory_kind`](stratum_node_core::is_memory_kind)) the row is
    /// committed with **empty content**, and the returned entry is the row
    /// as stored, so neither a query nor an answer rests in the inbox or
    /// appears in a listing. `rumor_id` is still the sender's digest over
    /// the real content: for these rows it deduplicates and correlates
    /// but cannot be recomputed from the row. The caller acts on the
    /// content it passed in, not on the returned entry.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn commit_federation_inbox(
        &mut self,
        msg: &NewInboxMessage,
        now: UnixTime,
    ) -> Result<InboxCommit, DatabaseError> {
        let tx = self.write()?;
        let peer = fetch_peer(&tx, msg.sender)?;
        let rejection_reason = match inbound_refusal(peer.as_ref(), msg.kind) {
            Some(reason) => Some(reason),
            // Last, so the membership is looked at for a trusted peer only:
            // to anyone else every recipient, member or not, is one refusal.
            None => match msg.recipient_member {
                None => None,
                Some(NamedRecipient::Member(did)) if is_active_member(&tx, did)? => None,
                Some(_) => Some("recipient_not_member"),
            },
        };
        if let Some(reason) = rejection_reason {
            // Nothing is appended here: a sender that is unknown, withdrawn
            // or not allowed needs no trust to deliver a wrap, so a record
            // per message would let any party write the audit without limit.
            // The caller counts the rejection and writes one record per
            // sender a minute (`record_federation_rejections`).
            return Ok(InboxCommit::Rejected {
                reason: reason.to_owned(),
            });
        }

        let recipient_member = match msg.recipient_member {
            Some(NamedRecipient::Member(did)) => Some(did),
            Some(NamedRecipient::Unreadable) | None => None,
        };
        // A memory request or answer is acted on by the caller and never
        // stored.
        let content = if is_memory_kind(msg.kind) {
            ""
        } else {
            msg.content.as_str()
        };
        // Decided here, in the transaction that commits the row, so a stop
        // before the receipt is sent does not lose it.
        let receipt = if is_receipted_kind(msg.kind)
            && peer.is_some_and(|p| {
                p.directions.allows_outbound() && p.allowed_kinds.contains(&FEDERATION_RECEIPT_KIND)
            }) {
            "due"
        } else {
            "none"
        };
        let now_sql = time_to_sql(now)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO federation_inbox \
             (sender, recipient, rumor_id, kind, content, recipient_member, created_at, \
              received_at, receipt) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                msg.sender.to_string(),
                msg.recipient.to_string(),
                msg.rumor_id,
                i64::from(msg.kind),
                content,
                recipient_member.map(|d| d.to_string()),
                time_to_sql(msg.created_at)?,
                now_sql,
                receipt,
            ],
        )?;
        if inserted == 0 {
            tx.commit()?;
            return Ok(InboxCommit::Duplicate);
        }

        let mut detail = AuditDetail::new();
        detail.insert("sender".to_owned(), msg.sender.to_string());
        detail.insert("rumor_id".to_owned(), msg.rumor_id.clone());
        detail.insert("kind".to_owned(), msg.kind.to_string());
        detail.insert("outcome".to_owned(), "committed".to_owned());
        audit::append(
            &tx,
            now,
            Actor::System,
            action::FEDERATION_MESSAGE_RECEIVED,
            &detail,
        )?;
        tx.commit()?;
        Ok(InboxCommit::Committed(InboxEntry {
            sender: msg.sender,
            recipient: msg.recipient,
            rumor_id: msg.rumor_id.clone(),
            kind: msg.kind,
            content: content.to_owned(),
            recipient_member,
            created_at: msg.created_at,
            received_at: now,
        }))
    }

    /// Appends one `federation.message_rejected` record for the inbound
    /// messages refused from one sender since its last record: the `sender`
    /// (`other` for senders the caller could not track separately), `reason`
    /// (the reasons, comma-separated), `counts` (each `reason:count`),
    /// `count` (the total) and `since`. An empty tally writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn record_federation_rejections(
        &mut self,
        sender: Option<DidNostr>,
        since: UnixTime,
        counts: &std::collections::BTreeMap<&'static str, u64>,
        now: UnixTime,
    ) -> Result<(), DatabaseError> {
        if counts.is_empty() {
            return Ok(());
        }
        let reasons: Vec<&str> = counts.keys().copied().collect();
        let each: Vec<String> = counts
            .iter()
            .map(|(reason, count)| format!("{reason}:{count}"))
            .collect();
        let total = counts
            .values()
            .fold(0u64, |sum, count| sum.saturating_add(*count));
        let mut detail = AuditDetail::new();
        detail.insert(
            "sender".to_owned(),
            sender.map_or_else(|| "other".to_owned(), |did| did.to_string()),
        );
        detail.insert("reason".to_owned(), reasons.join(","));
        detail.insert("counts".to_owned(), each.join(","));
        detail.insert("count".to_owned(), total.to_string());
        detail.insert("since".to_owned(), since.as_secs().to_string());
        let tx = self.write()?;
        audit::append(
            &tx,
            now,
            Actor::System,
            action::FEDERATION_MESSAGE_REJECTED,
            &detail,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lists at most `limit` outbound federation messages, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn federation_outbox(&self, limit: usize) -> Result<Vec<OutboxEntry>, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let limit = to_sql_int(u64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?)?;
        let mut stmt = self.conn.prepare(
            "SELECT rumor_id, peer, kind, wrap_json, state, attempts, relay_ok, \
                    last_error, next_retry_at, created_at, updated_at \
             FROM federation_outbox ORDER BY created_at DESC, rumor_id ASC LIMIT ?1",
        )?;
        let mut rows = stmt.query(params![limit])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row_to_outbox(row)?);
        }
        Ok(out)
    }

    /// Lists at most `limit` committed inbound federation messages, newest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails or stored data is corrupt.
    pub fn federation_inbox(&self, limit: usize) -> Result<Vec<InboxEntry>, DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let limit = to_sql_int(u64::try_from(limit).map_err(|_| DatabaseError::out_of_range())?)?;
        let mut stmt = self.conn.prepare(
            "SELECT sender, recipient, rumor_id, kind, content, recipient_member, \
                    created_at, received_at \
             FROM federation_inbox ORDER BY received_at DESC, rumor_id ASC LIMIT ?1",
        )?;
        let mut rows = stmt.query(params![limit])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row_to_inbox(row)?);
        }
        Ok(out)
    }

    /// Deletes at most `batch` inbound messages received before `cutoff`
    /// and at most `batch` outbound messages in a final state (`published`,
    /// `committed` or `failed`) last updated before `cutoff`, returning how many of
    /// each went. A queued message is never deleted, whatever its age.
    ///
    /// Call it repeatedly until both counts are below `batch`; each call is
    /// one short write transaction. The caller must refuse inbound wraps
    /// older than its replay window, which must be shorter than the
    /// retention behind `cutoff`, or a pruned message replayed by a relay
    /// would be committed again.
    ///
    /// # Errors
    ///
    /// Returns [`DatabaseError`] if SQLite fails.
    pub fn prune_federation(
        &mut self,
        cutoff: UnixTime,
        batch: usize,
    ) -> Result<(usize, usize), DatabaseError> {
        if self.schema < STEP5_SCHEMA_VERSION {
            return Ok((0, 0));
        }
        let cutoff = time_to_sql(cutoff)?;
        let batch = to_sql_int(u64::try_from(batch).map_err(|_| DatabaseError::out_of_range())?)?;
        let tx = self.write()?;
        let inbox = tx.execute(
            "DELETE FROM federation_inbox WHERE rowid IN \
             (SELECT rowid FROM federation_inbox WHERE received_at < ?1 \
              ORDER BY received_at LIMIT ?2)",
            params![cutoff, batch],
        )?;
        let outbox = tx.execute(
            "DELETE FROM federation_outbox WHERE rowid IN \
             (SELECT rowid FROM federation_outbox \
              WHERE state IN ('published', 'committed', 'failed') AND updated_at < ?1 \
              ORDER BY updated_at LIMIT ?2)",
            params![cutoff, batch],
        )?;
        tx.commit()?;
        Ok((inbox, outbox))
    }
}

/// The value of the `hold` key a `node.restored` record carries: the restore
/// hold lasts until an explicit release (Step 5, 5a). A restore recorded
/// before then has no such key.
pub const RESTORE_HOLD_UNTIL_RELEASE: &str = "until_release";

/// The detail key a `node.restored` record carries its hold rule in, and a
/// `config.applied` record made under a hold says it did not end it in.
pub const RESTORE_HOLD_KEY: &str = "hold";

/// The value of the `hold` key on a `config.applied` record made while the
/// node was held.
pub(crate) const RESTORE_HOLD_KEPT: &str = "kept";

/// How the audit chain leaves the node after a restore (Step 5, 5a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestoreHold {
    /// Not held: never restored, or released.
    None,
    /// Held until the administrator's release, which needs a recorded pass
    /// of `verify-restore` for this restore. Nothing else ends it.
    UntilRelease,
}

impl RestoreHold {
    /// Whether the node is held.
    #[must_use]
    pub fn is_held(self) -> bool {
        self != Self::None
    }
}

/// One restore, identified by its `node.restored` audit record: the chain
/// hash covers that record and every record before it, so no other restore,
/// of this backup or another, has the same identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreRecord {
    sequence: u64,
    hash: Sha256Digest,
    manifest_event: Option<String>,
}

impl RestoreRecord {
    /// The record's sequence number in the audit chain.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The record's chain hash.
    #[must_use]
    pub fn hash(&self) -> Sha256Digest {
        self.hash
    }

    /// The manifest event of the backup that was restored, in lower-case
    /// hex. `None` if the record does not name one.
    #[must_use]
    pub fn manifest_event(&self) -> Option<&str> {
        self.manifest_event.as_deref()
    }
}

/// What the audit chain says of the last restore.
pub(crate) struct RestoreState {
    pub(crate) hold: RestoreHold,
    /// The last restore, held or released.
    restore: Option<RestoreRecord>,
    /// The sequence of the first `node.restore_verified` record that names
    /// that restore by sequence and hash.
    verified: Option<u64>,
}

/// Reads the hold from the audit chain: the last `node.restored` record is
/// later than the last `node.restore_released` record.
///
/// A restore recorded before Step 5 (no `hold` key) was also ended by a
/// configuration apply. A node such an apply released under an older build
/// stays released, so an upgrade never re-holds it; an apply since then
/// carries `hold = kept` when the node is held, and ends nothing.
pub(crate) fn restore_state(conn: &Connection) -> Result<RestoreState, DatabaseError> {
    const PAGE: usize = 512;
    let mut from = 0;
    let mut restore: Option<(RestoreRecord, bool)> = None;
    let mut verified = None;
    let mut ended = false;
    loop {
        let entries = audit::entries(conn, from, PAGE)?;
        let Some(last) = entries.last() else { break };
        let next = last.sequence().saturating_add(1);
        for entry in &entries {
            let record = entry.record();
            let detail = record.detail();
            match record.action() {
                action::NODE_RESTORED => {
                    let explicit = detail
                        .get(RESTORE_HOLD_KEY)
                        .is_some_and(|v| v == RESTORE_HOLD_UNTIL_RELEASE);
                    let found = RestoreRecord {
                        sequence: entry.sequence(),
                        hash: entry.hash(),
                        manifest_event: detail.get("manifest_event").cloned(),
                    };
                    restore = Some((found, explicit));
                    verified = None;
                    ended = false;
                }
                action::NODE_RESTORE_RELEASED => ended = true,
                action::NODE_RESTORE_VERIFIED => {
                    let names_it = restore.as_ref().is_some_and(|(r, _)| {
                        detail.get("restore_sequence") == Some(&r.sequence.to_string())
                            && detail.get("restore_hash") == Some(&r.hash.to_string())
                    });
                    if names_it && verified.is_none() {
                        verified = Some(entry.sequence());
                    }
                }
                action::CONFIG_APPLIED => {
                    let legacy = restore.as_ref().is_some_and(|(_, explicit)| !explicit);
                    if legacy && !detail.contains_key(RESTORE_HOLD_KEY) {
                        ended = true;
                    }
                }
                _ => {}
            }
        }
        if entries.len() < PAGE {
            break;
        }
        from = next;
    }
    let hold = if restore.is_some() && !ended {
        RestoreHold::UntilRelease
    } else {
        RestoreHold::None
    };
    Ok(RestoreState {
        hold,
        restore: restore.map(|(record, _)| record),
        verified,
    })
}

impl Store {
    /// How the node is held after a restore, if it is: restored from a
    /// backup and not yet released (see [`Store::release_restore_hold`]).
    /// Derived from the audit chain, so it survives a restart and is part
    /// of what a backup carries.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`] if the audit chain cannot be read.
    pub fn restore_hold(&self) -> Result<RestoreHold, DatabaseError> {
        restore_state(&self.conn).map(|state| state.hold)
    }

    /// The restore that holds the node, or `None` when it is not held.
    ///
    /// # Errors
    ///
    /// [`DatabaseError`] if the audit chain cannot be read.
    pub fn held_restore(&self) -> Result<Option<RestoreRecord>, DatabaseError> {
        restore_state(&self.conn).map(|state| state.restore.filter(|_| state.hold.is_held()))
    }

    /// Records that `verify-restore` passed for `restore`, which must be the
    /// restore that holds the node now: one `node.restore_verified` record
    /// naming it by sequence and chain hash. Returns the record's sequence;
    /// a restore already recorded as verified gets no second record.
    ///
    /// The caller has made the checks. This is the only writer of the record
    /// that [`release_restore_hold`](Self::release_restore_hold) requires.
    ///
    /// # Errors
    ///
    /// [`FederationError::RestoreNotHeld`] when the node is not held by that
    /// restore; [`FederationError::AuditChain`] when the chain does not
    /// verify; [`FederationError::Database`] for storage failures.
    pub fn record_restore_verified(
        &mut self,
        now: UnixTime,
        restore: &RestoreRecord,
    ) -> Result<u64, FederationError> {
        let tx = self.write()?;
        audit::verify(&tx).map_err(FederationError::AuditChain)?;
        let state = restore_state(&tx)?;
        if !state.hold.is_held() || state.restore.as_ref() != Some(restore) {
            return Err(FederationError::RestoreNotHeld);
        }
        if let Some(sequence) = state.verified {
            return Ok(sequence);
        }
        let mut detail = AuditDetail::new();
        detail.insert("restore_sequence".to_owned(), restore.sequence.to_string());
        detail.insert("restore_hash".to_owned(), restore.hash.to_string());
        if let Some(event) = &restore.manifest_event {
            detail.insert("manifest_event".to_owned(), event.clone());
        }
        let checkpoint = audit::append(
            &tx,
            now,
            Actor::Operator,
            action::NODE_RESTORE_VERIFIED,
            &detail,
        )?;
        tx.commit()?;
        Ok(checkpoint.sequence())
    }

    /// Records that this node was restored from a backup, with the
    /// `hold = until_release` marker: from now on only
    /// [`release_restore_hold`](Self::release_restore_hold) ends the hold,
    /// not a configuration apply. `detail` carries the restore's own fields;
    /// the marker is added here, so no caller can write a restore record
    /// without it (`node.restored` is a reserved action).
    ///
    /// # Errors
    ///
    /// [`AppendAuditError::Database`] for storage failures.
    pub fn record_restore(
        &mut self,
        now: UnixTime,
        actor: Actor,
        detail: &AuditDetail,
    ) -> Result<Checkpoint, AppendAuditError> {
        let mut detail = detail.clone();
        detail.insert(
            RESTORE_HOLD_KEY.to_owned(),
            RESTORE_HOLD_UNTIL_RELEASE.to_owned(),
        );
        self.append_restore_record(now, actor, &detail)
    }

    /// Plants a restore record as a build before Step 5 wrote it (no `hold`
    /// marker), so a test can prove what holds and releases it. Not part of a normal
    /// build.
    ///
    /// # Errors
    ///
    /// [`AppendAuditError::Database`] for storage failures.
    #[cfg(feature = "test-support")]
    pub fn record_restore_before_step_5(
        &mut self,
        now: UnixTime,
        actor: Actor,
    ) -> Result<Checkpoint, AppendAuditError> {
        self.append_restore_record(now, actor, &AuditDetail::new())
    }

    fn append_restore_record(
        &mut self,
        now: UnixTime,
        actor: Actor,
        detail: &AuditDetail,
    ) -> Result<Checkpoint, AppendAuditError> {
        let tx = self.write()?;
        let checkpoint = audit::append(&tx, now, actor, action::NODE_RESTORED, detail)?;
        tx.commit().map_err(DatabaseError::from)?;
        Ok(checkpoint)
    }

    /// Releases the restore hold: the administrator's signed decision that
    /// the original node is gone and this one may federate as its
    /// identity. One `node.restore_released` record, naming the restore it
    /// releases. The operation is bound to that restore, so a backup taken
    /// after this release and restored later is held again and a resend of
    /// this request cannot release it.
    ///
    /// The release needs a pass of `verify-restore` recorded for that same
    /// restore ([`record_restore_verified`](Self::record_restore_verified))
    /// in a chain that verifies. Without one it is
    /// [`FederationError::RestoreNotVerified`] and the node stays held; a
    /// pass for an earlier restore does not count.
    ///
    /// A resend of the same operation answers with the stored response
    /// whatever the hold is by then; any other use of the operation ID is
    /// [`FederationError::OperationConflict`]. A node that is not held is
    /// [`FederationError::RestoreNotHeld`].
    ///
    /// # Errors
    ///
    /// See [`FederationError`].
    pub fn release_restore_hold<F>(
        &mut self,
        mutation: &Mutation,
        respond: F,
    ) -> Result<Outcome<u64>, FederationError>
    where
        F: FnOnce(u64) -> StoredResponse,
    {
        let tx = self.write()?;
        let state = restore_state(&tx)?;
        // Bound to the last restore record, held or not, so a resend after
        // the release still finds its stored answer.
        let bound = mutation.bound_to(match &state.restore {
            Some(restore) => format!("restore-hold:{}", restore.sequence),
            None => "restore-hold:none".to_owned(),
        });
        if let ReplayCheck::Replayed(stored) =
            mutation::check(&tx, &bound, action::NODE_RESTORE_RELEASED)?
        {
            tx.commit()?;
            return Ok(Outcome::Replayed(stored));
        }
        let admin = require_administrator(&tx, &bound).map_err(admin_refusal)?;
        let Some(restore) = state.restore.filter(|_| state.hold.is_held()) else {
            return Err(FederationError::RestoreNotHeld);
        };
        // The pass is only as good as the chain that holds it.
        audit::verify(&tx).map_err(FederationError::AuditChain)?;
        let Some(verified) = state.verified else {
            return Err(FederationError::RestoreNotVerified);
        };
        let mut detail = mutation_detail(&bound);
        detail.insert("restore_sequence".to_owned(), restore.sequence.to_string());
        detail.insert("verified_sequence".to_owned(), verified.to_string());
        let checkpoint = audit::append(
            &tx,
            bound.now(),
            Actor::Principal(admin),
            action::NODE_RESTORE_RELEASED,
            &detail,
        )?;
        let response = respond(checkpoint.sequence());
        mutation::record(&tx, &bound, action::NODE_RESTORE_RELEASED, &response)?;
        tx.commit()?;
        Ok(Outcome::Fresh {
            value: checkpoint.sequence(),
            response,
        })
    }
}

#[cfg(test)]
mod tests {
    use stratum_node_core::{
        ChallengeId, ClaimBody, ClaimFields, EventId, NostrSecretKey, Revision, Sha256Digest,
    };

    use super::*;

    fn bound_store() -> (tempfile::TempDir, Store, DidNostr, DidNostr, DidNostr) {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = Store::open(dir.path().join("stratum.db")).expect("open");
        let now = UnixTime::from_secs(1_700_000_000);
        let node = NostrSecretKey::from_hex(&"11".repeat(32)).unwrap().public();
        let admin = NostrSecretKey::from_hex(&"22".repeat(32)).unwrap().public();
        let peer = NostrSecretKey::from_hex(&"33".repeat(32)).unwrap().public();
        store.set_node_did_if_absent(node, now).unwrap();
        store
            .install_bootstrap_token(b"bootstrap-token-for-federation-test", now)
            .unwrap();
        let cfg = "[node]\nname = \"test\"\n";
        let body = ClaimBody::new(ClaimFields {
            nonce: ChallengeId::from_bytes([1; 16]),
            node,
            claimant: admin,
            expires_at: UnixTime::from_secs(1_700_000_300),
            base_revision: Revision::new(0),
            config_sha256: Sha256Digest::of(cfg.as_bytes()),
        });
        store.create_challenge(&body, cfg, now, 16).unwrap();
        let m = Mutation::new(EventId::from_bytes([1; 32]), admin, now)
            .with_request_sha256(body.sha256());
        store
            .claim(
                &m,
                &body,
                Some(b"bootstrap-token-for-federation-test"),
                |_| StoredResponse::new(200, b"{}".to_vec()),
            )
            .unwrap();
        (dir, store, node, admin, peer)
    }

    #[test]
    fn peer_outbox_retry_and_publish() {
        let (_dir, mut store, _node, admin, peer) = bound_store();
        let now = UnixTime::from_secs(1_700_000_100);

        let m1 = Mutation::new(EventId::from_bytes([2; 32]), admin, now);
        let added = store
            .upsert_federation_peer(
                &m1,
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.1:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| StoredResponse::new(200, b"ok".to_vec()),
            )
            .unwrap();
        assert!(!added.is_replayed());
        assert_eq!(store.federation_peers().unwrap().len(), 1);

        let rumor_id = "aa".repeat(32);
        let m2 = Mutation::new(EventId::from_bytes([3; 32]), admin, now);
        let queued = store
            .queue_federation_message(
                &m2,
                &NewOutboxMessage {
                    rumor_id: rumor_id.clone(),
                    peer,
                    kind: 14,
                    wrap_json: "{\"id\":\"wrap\"}".to_owned(),
                },
                |_| StoredResponse::new(202, b"queued".to_vec()),
            )
            .unwrap();
        assert!(!queued.is_replayed());

        let due = store.due_federation_outbox(now, 10).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, "wss://192.0.2.1:7469");
        let retry_at = UnixTime::from_secs(1_700_000_105);
        let retried = store
            .record_federation_retry(&rumor_id, "connection refused", retry_at, now)
            .unwrap()
            .unwrap();
        assert_eq!(retried.attempts, 1);
        assert_eq!(store.due_federation_outbox(now, 10).unwrap().len(), 0);
        assert_eq!(store.due_federation_outbox(retry_at, 10).unwrap().len(), 1);

        let published = store
            .mark_federation_published(&rumor_id, retry_at)
            .unwrap()
            .unwrap();
        assert_eq!(published.state, OutboxState::Published);
        assert!(published.relay_ok);
        assert_eq!(published.attempts, 2);
        store.verify_audit().expect("audit chain valid");
    }

    /// Trusts `peer` for kind 14 in both directions.
    fn trust_peer(store: &mut Store, event: u8, admin: DidNostr, peer: DidNostr, at: u64) {
        store
            .upsert_federation_peer(
                &Mutation::new(
                    EventId::from_bytes([event; 32]),
                    admin,
                    UnixTime::from_secs(at),
                ),
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.1:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| StoredResponse::new(200, b"ok".to_vec()),
            )
            .unwrap();
    }

    /// Queues the message `<event>` repeated, for `peer`; returns its rumor ID.
    fn queue_for(store: &mut Store, event: u8, admin: DidNostr, peer: DidNostr, at: u64) -> String {
        let rumor_id = format!("{event:02x}").repeat(32);
        store
            .queue_federation_message(
                &Mutation::new(
                    EventId::from_bytes([event; 32]),
                    admin,
                    UnixTime::from_secs(at),
                ),
                &NewOutboxMessage {
                    rumor_id: rumor_id.clone(),
                    peer,
                    kind: 14,
                    wrap_json: "{}".to_owned(),
                },
                |_| StoredResponse::new(202, b"queued".to_vec()),
            )
            .unwrap();
        rumor_id
    }

    /// Each outbox row's rumor ID, state and last error, sorted.
    fn outbox_states(store: &Store) -> Vec<(String, OutboxState, Option<String>)> {
        let mut rows: Vec<_> = store
            .federation_outbox(100)
            .unwrap()
            .into_iter()
            .map(|row| (row.rumor_id, row.state, row.last_error))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    /// The details of every record of `action`, oldest first.
    fn details(store: &Store, action: &str) -> Vec<AuditDetail> {
        store
            .audit_entries(0, 1000)
            .unwrap()
            .iter()
            .filter(|entry| entry.record().action() == action)
            .map(|entry| entry.record().detail().clone())
            .collect()
    }

    #[test]
    fn d07_withdrawing_a_peer_cancels_exactly_its_queued_messages() {
        const AT: u64 = 1_700_000_100;
        let (_dir, mut store, other, admin, peer) = bound_store();
        trust_peer(&mut store, 2, admin, peer, AT);
        trust_peer(&mut store, 3, admin, other, AT);
        let sent = queue_for(&mut store, 0x10, admin, peer, AT);
        let first = queue_for(&mut store, 0x11, admin, peer, AT);
        let retrying = queue_for(&mut store, 0x12, admin, peer, AT);
        let kept = queue_for(&mut store, 0x20, admin, other, AT);
        store
            .mark_federation_published(&sent, UnixTime::from_secs(AT + 1))
            .unwrap();
        store
            .record_federation_retry(
                &retrying,
                "connection refused",
                UnixTime::from_secs(AT + 900),
                UnixTime::from_secs(AT + 1),
            )
            .unwrap();
        assert!(store.federation_message_is_sendable(&first).unwrap());

        let withdrawal = Mutation::new(
            EventId::from_bytes([4; 32]),
            admin,
            UnixTime::from_secs(AT + 10),
        );
        store
            .withdraw_federation_peer(&withdrawal, peer, |_| {
                StoredResponse::new(200, b"ok".to_vec())
            })
            .unwrap();

        let told = Some("peer withdrawn before delivery".to_owned());
        let after = vec![
            (sent, OutboxState::Published, None),
            (first.clone(), OutboxState::Failed, told.clone()),
            (retrying, OutboxState::Failed, told),
            (kept.clone(), OutboxState::Queued, None),
        ];
        assert_eq!(outbox_states(&store), after);
        assert!(!store.federation_message_is_sendable(&first).unwrap());
        assert!(store.federation_message_is_sendable(&kept).unwrap());
        let records = details(&store, action::FEDERATION_PEER_WITHDRAWN);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["messages_cancelled"], "2");

        // Trusted again: only the other peer's message is due.
        trust_peer(&mut store, 5, admin, peer, AT + 20);
        let due: Vec<String> = store
            .due_federation_outbox(UnixTime::from_secs(AT + 10_000), 10)
            .unwrap()
            .into_iter()
            .map(|(entry, _)| entry.rumor_id)
            .collect();
        assert_eq!(due, [kept]);
        assert_eq!(outbox_states(&store), after);
        // And a new message to it goes as before.
        let fresh = queue_for(&mut store, 0x13, admin, peer, AT + 21);
        assert!(store.federation_message_is_sendable(&fresh).unwrap());
        store.verify_audit().expect("audit chain valid");
    }

    #[test]
    fn d07_trusting_a_withdrawn_peer_again_cancels_what_an_older_build_left_queued() {
        const AT: u64 = 1_700_000_100;
        let (_dir, mut store, other, admin, peer) = bound_store();
        trust_peer(&mut store, 2, admin, peer, AT);
        trust_peer(&mut store, 3, admin, other, AT);
        let old = queue_for(&mut store, 0x11, admin, peer, AT);
        let kept = queue_for(&mut store, 0x20, admin, other, AT);
        // A withdrawal as a build before this rule wrote it.
        store
            .conn
            .execute(
                "UPDATE federation_peer SET state = 'withdrawn' WHERE peer = ?1",
                params![peer.to_string()],
            )
            .unwrap();
        trust_peer(&mut store, 4, admin, peer, AT + 20);
        let states = outbox_states(&store);
        assert_eq!((&states[0].0, states[0].1), (&old, OutboxState::Failed));
        assert_eq!((&states[1].0, states[1].1), (&kept, OutboxState::Queued));
        let records = details(&store, action::FEDERATION_PEER_ADDED);
        assert_eq!(records.last().unwrap()["messages_cancelled"], "1");

        // An update of a peer that is trusted cancels nothing.
        let live = queue_for(&mut store, 0x12, admin, peer, AT + 21);
        trust_peer(&mut store, 5, admin, peer, AT + 22);
        assert!(store.federation_message_is_sendable(&live).unwrap());
        assert!(!details(&store, action::FEDERATION_PEER_ADDED)
            .last()
            .unwrap()
            .contains_key("messages_cancelled"));
    }

    #[test]
    fn inbox_dedup_and_peer_withdrawal() {
        let (_dir, mut store, node, admin, peer) = bound_store();
        let now = UnixTime::from_secs(1_700_000_100);
        let later = UnixTime::from_secs(1_700_000_200);

        let m1 = Mutation::new(EventId::from_bytes([2; 32]), admin, now);
        store
            .upsert_federation_peer(
                &m1,
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.1:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| StoredResponse::new(200, b"ok".to_vec()),
            )
            .unwrap();

        let in_msg = NewInboxMessage {
            sender: peer,
            recipient: node,
            rumor_id: "bb".repeat(32),
            kind: 14,
            content: "hello".to_owned(),
            recipient_member: None,
            created_at: now,
        };
        assert!(matches!(
            store.commit_federation_inbox(&in_msg, now).unwrap(),
            InboxCommit::Committed(_)
        ));
        assert_eq!(
            store.commit_federation_inbox(&in_msg, now).unwrap(),
            InboxCommit::Duplicate
        );
        assert_eq!(store.federation_inbox(100).unwrap().len(), 1);

        let m3 = Mutation::new(EventId::from_bytes([4; 32]), admin, later);
        store
            .withdraw_federation_peer(&m3, peer, |_| StoredResponse::new(200, b"ok".to_vec()))
            .unwrap();

        let m4 = Mutation::new(EventId::from_bytes([5; 32]), admin, later);
        let send_err = store
            .queue_federation_message(
                &m4,
                &NewOutboxMessage {
                    rumor_id: "cc".repeat(32),
                    peer,
                    kind: 14,
                    wrap_json: "{}".to_owned(),
                },
                |_| StoredResponse::new(202, b"".to_vec()),
            )
            .unwrap_err();
        assert_eq!(send_err, FederationError::PeerNotTrusted);

        let rejected = store
            .commit_federation_inbox(
                &NewInboxMessage {
                    rumor_id: "dd".repeat(32),
                    ..in_msg
                },
                later,
            )
            .unwrap();
        assert_eq!(
            rejected,
            InboxCommit::Rejected {
                reason: "peer_withdrawn".to_owned()
            }
        );
        assert_eq!(store.federation_inbox(100).unwrap().len(), 1);
        store.verify_audit().expect("audit chain valid");
    }

    #[test]
    fn prune_removes_old_final_rows_in_batches_and_keeps_the_rest() {
        let (_dir, mut store, node, admin, peer) = bound_store();
        let old = UnixTime::from_secs(1_700_000_100);
        let recent = UnixTime::from_secs(1_700_900_000);
        let cutoff = UnixTime::from_secs(1_700_500_000);

        let m1 = Mutation::new(EventId::from_bytes([2; 32]), admin, old);
        store
            .upsert_federation_peer(
                &m1,
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.1:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| StoredResponse::new(200, b"ok".to_vec()),
            )
            .unwrap();
        // Three outbound: two published long ago, one still queued.
        for (i, publish) in [(10u8, true), (11, true), (12, false)] {
            let rumor_id = format!("{i:02x}").repeat(32);
            let m = Mutation::new(EventId::from_bytes([i; 32]), admin, old);
            store
                .queue_federation_message(
                    &m,
                    &NewOutboxMessage {
                        rumor_id: rumor_id.clone(),
                        peer,
                        kind: 14,
                        wrap_json: "{}".to_owned(),
                    },
                    |_| StoredResponse::new(202, b"queued".to_vec()),
                )
                .unwrap();
            if publish {
                store.mark_federation_published(&rumor_id, old).unwrap();
            }
        }
        // Four inbound: three old, one recent.
        for (i, at) in [(20u8, old), (21, old), (22, old), (23, recent)] {
            let msg = NewInboxMessage {
                sender: peer,
                recipient: node,
                rumor_id: format!("{i:02x}").repeat(32),
                kind: 14,
                content: "x".to_owned(),
                recipient_member: None,
                created_at: at,
            };
            store.commit_federation_inbox(&msg, at).unwrap();
        }

        assert_eq!(store.prune_federation(cutoff, 2).unwrap(), (2, 2));
        assert_eq!(store.prune_federation(cutoff, 2).unwrap(), (1, 0));
        assert_eq!(store.prune_federation(cutoff, 2).unwrap(), (0, 0));

        let inbox = store.federation_inbox(100).unwrap();
        assert_eq!(inbox.len(), 1, "the recent message stays");
        assert_eq!(inbox[0].rumor_id, "17".repeat(32));
        let outbox = store.federation_outbox(100).unwrap();
        assert_eq!(outbox.len(), 1, "a queued message is never pruned");
        assert_eq!(outbox[0].state, OutboxState::Queued);
        store.verify_audit().expect("audit chain valid");
    }

    #[test]
    fn listing_returns_at_most_the_limit_newest_first() {
        let (_dir, mut store, node, admin, peer) = bound_store();
        let m1 = Mutation::new(
            EventId::from_bytes([2; 32]),
            admin,
            UnixTime::from_secs(1_700_000_000),
        );
        store
            .upsert_federation_peer(
                &m1,
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.1:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| StoredResponse::new(200, b"ok".to_vec()),
            )
            .unwrap();
        for i in 0..5u8 {
            let at = UnixTime::from_secs(1_700_000_000 + u64::from(i));
            let msg = NewInboxMessage {
                sender: peer,
                recipient: node,
                rumor_id: format!("{:02x}", 0x30 + i).repeat(32),
                kind: 14,
                content: format!("m{i}"),
                recipient_member: None,
                created_at: at,
            };
            store.commit_federation_inbox(&msg, at).unwrap();
        }
        let inbox = store.federation_inbox(2).unwrap();
        assert_eq!(
            inbox.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            ["m4", "m3"]
        );
    }

    /// Appends a record of `action`; a restore of Step 5 carries `hold`.
    const STEP_5: &[(&str, &str)] = &[(RESTORE_HOLD_KEY, RESTORE_HOLD_UNTIL_RELEASE)];

    fn note(store: &Store, action: &str, at: u64, detail: &[(&str, &str)]) {
        let detail: AuditDetail = detail
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        audit::append(
            &store.conn,
            UnixTime::from_secs(at),
            Actor::System,
            action,
            &detail,
        )
        .expect("audit record");
    }

    fn release(
        store: &mut Store,
        event: u8,
        operation: &str,
        admin: DidNostr,
    ) -> Result<Outcome<u64>, FederationError> {
        let m = Mutation::new(
            EventId::from_bytes([event; 32]),
            admin,
            UnixTime::from_secs(1_700_001_000 + u64::from(event)),
        )
        .with_request_sha256(Sha256Digest::of(operation.as_bytes()))
        .with_operation_id(operation.parse().expect("operation id"));
        store.release_restore_hold(&m, |seq| {
            StoredResponse::new(200, format!("{{\"audit_sequence\":{seq}}}").into_bytes())
        })
    }

    /// Records a pass of `verify-restore` for the restore that holds.
    fn verified(store: &mut Store, at: u64) -> u64 {
        let restore = store.held_restore().unwrap().expect("held");
        store
            .record_restore_verified(UnixTime::from_secs(at), &restore)
            .unwrap()
    }

    #[test]
    fn the_hold_reads_the_restore_release_and_apply_records_as_stated() {
        let (_dir, store, ..) = bound_store();
        assert_eq!(
            store.restore_hold().unwrap(),
            RestoreHold::None,
            "never restored"
        );
        // A restore recorded before Step 5 carries no `hold` key.
        note(&store, action::NODE_RESTORED, 1, &[]);
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::UntilRelease);
        // An apply an older build made ended it, and an upgrade does not
        // hold the node again.
        note(&store, action::CONFIG_APPLIED, 1, &[]);
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::None);
        // An apply made under a hold since then says that it ended nothing.
        note(&store, action::NODE_RESTORED, 1, &[]);
        note(
            &store,
            action::CONFIG_APPLIED,
            1,
            &[(RESTORE_HOLD_KEY, RESTORE_HOLD_KEPT)],
        );
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::UntilRelease);
        // A restore since carries the key, and no apply ever ended it.
        note(&store, action::NODE_RESTORED, 2, STEP_5);
        note(&store, action::CONFIG_APPLIED, 2, &[]);
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::UntilRelease);
        assert!(store.restore_hold().unwrap().is_held());
    }

    /// The apply itself writes the marker, so it cannot end a hold whose
    /// restore record carries no key.
    #[test]
    fn d08_an_apply_under_a_hold_keeps_it_and_says_so() {
        let (_dir, mut store, _node, admin, _peer) = bound_store();
        let apply = |store: &mut Store, event: u8| {
            let m = Mutation::new(
                EventId::from_bytes([event; 32]),
                admin,
                UnixTime::from_secs(1_700_000_500),
            );
            let base = store.head_revision().unwrap();
            store
                .apply_config(&m, base, "[node]\nname = \"next\"\n", |_| {
                    StoredResponse::new(200, b"{}".to_vec())
                })
                .unwrap();
            let last = store.audit_entries(0, 1000).unwrap().pop().unwrap();
            assert_eq!(last.record().action(), action::CONFIG_APPLIED);
            last.record().detail().get(RESTORE_HOLD_KEY).cloned()
        };
        assert_eq!(apply(&mut store, 40), None, "not held: no marker");
        note(&store, action::NODE_RESTORED, 1, &[]);
        assert_eq!(
            apply(&mut store, 41).as_deref(),
            Some(RESTORE_HOLD_KEPT),
            "held: the record says the hold stays"
        );
        assert!(store.restore_hold().unwrap().is_held());
    }

    #[test]
    fn d08_a_release_needs_a_pass_for_the_restore_that_holds() {
        let (_dir, mut store, _node, admin, _peer) = bound_store();
        note(&store, action::NODE_RESTORED, 1, STEP_5);
        assert_eq!(
            release(&mut store, 10, "none", admin).unwrap_err(),
            FederationError::RestoreNotVerified,
            "no record of a pass"
        );
        let first = store.held_restore().unwrap().expect("held");
        let at = verified(&mut store, 2);
        assert_eq!(verified(&mut store, 3), at, "a second pass writes nothing");

        // Restored again: the first restore's pass is an old one.
        note(&store, action::NODE_RESTORED, 4, STEP_5);
        assert_eq!(
            release(&mut store, 11, "old-pass", admin).unwrap_err(),
            FederationError::RestoreNotVerified
        );
        assert_eq!(
            store
                .record_restore_verified(UnixTime::from_secs(5), &first)
                .unwrap_err(),
            FederationError::RestoreNotHeld,
            "a pass for a restore that no longer holds the node is not recorded"
        );
        // Records that name another restore, or not this one in full.
        let held = store.held_restore().unwrap().expect("held");
        let (sequence, hash) = (held.sequence().to_string(), held.hash().to_string());
        let other = first.hash().to_string();
        for detail in [
            vec![("restore_sequence", sequence.as_str())],
            vec![("restore_hash", hash.as_str())],
            vec![
                ("restore_sequence", sequence.as_str()),
                ("restore_hash", other.as_str()),
            ],
        ] {
            note(&store, action::NODE_RESTORE_VERIFIED, 6, &detail);
            assert_eq!(
                release(&mut store, 12, "mismatch", admin).unwrap_err(),
                FederationError::RestoreNotVerified,
                "{detail:?}"
            );
        }
        assert!(store.restore_hold().unwrap().is_held());

        let at = verified(&mut store, 7);
        release(&mut store, 13, "verified", admin).unwrap();
        let last = store.audit_entries(0, 1000).unwrap().pop().unwrap();
        assert_eq!(last.record().action(), action::NODE_RESTORE_RELEASED);
        assert_eq!(
            last.record().detail().get("verified_sequence"),
            Some(&at.to_string()),
            "the release names the pass it relied on"
        );
        assert_eq!(store.held_restore().unwrap(), None);
    }

    /// A pass recorded in a chain that does not verify is no pass, and a
    /// record that cannot be read leaves the hold unknown, not off.
    #[test]
    fn d08_a_chain_that_does_not_verify_keeps_the_hold() {
        let (_dir, mut store, _node, admin, _peer) = bound_store();
        note(&store, action::NODE_RESTORED, 1, STEP_5);
        let at = i64::try_from(verified(&mut store, 2)).unwrap();
        let hash_of = |store: &Store| -> Vec<u8> {
            store
                .conn
                .query_row("SELECT hash FROM audit WHERE seq = ?1", [at], |r| r.get(0))
                .unwrap()
        };
        let good = hash_of(&store);
        let guards: Vec<String> = {
            let mut found = store
                .conn
                .prepare(
                    "SELECT name FROM sqlite_schema WHERE type = 'trigger' AND tbl_name = 'audit'",
                )
                .unwrap();
            let names = found.query_map([], |r| r.get(0)).unwrap();
            names.map(Result::unwrap).collect()
        };
        for name in guards {
            store
                .conn
                .execute_batch(&format!("DROP TRIGGER \"{name}\""))
                .unwrap();
        }
        let set = |store: &Store, column: &str, value: &[u8]| {
            store
                .conn
                .execute(
                    &format!("UPDATE audit SET {column} = ?1 WHERE seq = ?2"),
                    params![value, at],
                )
                .unwrap();
        };
        set(&store, "hash", &[7; 32]);
        assert!(matches!(
            release(&mut store, 10, "tampered", admin).unwrap_err(),
            FederationError::AuditChain(_)
        ));
        assert!(store.restore_hold().unwrap().is_held());

        set(&store, "hash", &good);
        set(&store, "record", b"not a record");
        assert!(store.restore_hold().is_err(), "unreadable, not released");
        assert!(matches!(
            release(&mut store, 11, "unreadable", admin).unwrap_err(),
            FederationError::Database(_)
        ));
    }

    /// D07: a named recipient must be an active member; the peer is judged
    /// first, so only a trusted one gets that far.
    #[test]
    fn d07_a_named_recipient_must_be_an_active_member() {
        let (_dir, mut store, node, admin, peer) = bound_store();
        let now = UnixTime::from_secs(1_700_000_100);
        let to = |recipient_member| NewInboxMessage {
            sender: peer,
            recipient: node,
            rumor_id: "ab".repeat(32),
            kind: 14,
            content: "hello".to_owned(),
            recipient_member,
            created_at: now,
        };
        let named = [
            Some(NamedRecipient::Member(admin)),
            Some(NamedRecipient::Unreadable),
        ];
        let reason = |store: &mut Store, msg: &NewInboxMessage| match store
            .commit_federation_inbox(msg, now)
            .unwrap()
        {
            InboxCommit::Rejected { reason } => Some(reason),
            _ => None,
        };
        for name in named {
            assert_eq!(
                reason(&mut store, &to(name)).as_deref(),
                Some("unknown_peer")
            );
        }
        let m = Mutation::new(EventId::from_bytes([2; 32]), admin, now);
        let new = NewPeer {
            peer,
            relay_url: "wss://192.0.2.1:7469".to_owned(),
            directions: FederationDirection::Both,
            allowed_kinds: vec![14],
        };
        store
            .upsert_federation_peer(&m, &new, |_| StoredResponse::new(200, b"ok".to_vec()))
            .unwrap();
        let before = store.audit_entries(0, 1000).unwrap().len();
        for name in named {
            assert_eq!(
                reason(&mut store, &to(name)).as_deref(),
                Some("recipient_not_member")
            );
        }
        assert_eq!(store.federation_inbox(10).unwrap().len(), 0);
        assert_eq!(store.audit_entries(0, 1000).unwrap().len(), before);
        assert_eq!(reason(&mut store, &to(None)), None, "the node's own");
    }

    #[test]
    fn a_release_ends_either_kind_of_hold_and_a_later_restore_holds_again() {
        let (_dir, mut store, _node, admin, _peer) = bound_store();
        note(&store, action::NODE_RESTORED, 1, &[]);
        verified(&mut store, 1);
        release(&mut store, 10, "release-legacy", admin).unwrap();
        assert_eq!(
            store.restore_hold().unwrap(),
            RestoreHold::None,
            "legacy, released"
        );
        note(&store, action::NODE_RESTORED, 2, STEP_5);
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::UntilRelease);
        verified(&mut store, 2);
        release(&mut store, 11, "release-explicit", admin).unwrap();
        assert_eq!(
            store.restore_hold().unwrap(),
            RestoreHold::None,
            "explicit, released"
        );
        note(&store, action::NODE_RESTORED, 3, STEP_5);
        assert_eq!(
            store.restore_hold().unwrap(),
            RestoreHold::UntilRelease,
            "a restore after a release holds again"
        );
    }

    #[test]
    fn release_answers_a_resend_from_the_store_and_refuses_what_is_not_held() {
        let (_dir, mut store, _node, admin, _peer) = bound_store();
        assert_eq!(
            release(&mut store, 10, "nothing", admin).unwrap_err(),
            FederationError::RestoreNotHeld,
            "a node that was never restored has nothing to release"
        );
        note(&store, action::NODE_RESTORED, 1, STEP_5);
        verified(&mut store, 1);
        let first = release(&mut store, 11, "release-1", admin).unwrap();
        assert!(!first.is_replayed());
        let again = release(&mut store, 12, "release-1", admin).unwrap();
        assert!(again.is_replayed(), "the same operation is a replay");
        assert_eq!(again.response(), first.response(), "with the stored answer");
        let releases = store
            .audit_entries(0, 1000)
            .unwrap()
            .into_iter()
            .filter(|e| e.record().action() == action::NODE_RESTORE_RELEASED)
            .count();
        assert_eq!(releases, 1, "one audit record");
        assert_eq!(
            release(&mut store, 13, "release-2", admin).unwrap_err(),
            FederationError::RestoreNotHeld,
            "a new operation on a released node"
        );
        // A backup taken after the release and restored later is held
        // again, and the old operation cannot release it.
        note(&store, action::NODE_RESTORED, 5, STEP_5);
        assert!(matches!(
            release(&mut store, 14, "release-1", admin),
            Err(FederationError::OperationConflict(_))
        ));
        assert!(store.restore_hold().unwrap().is_held());
    }

    #[test]
    fn only_the_administrator_may_release() {
        let (_dir, mut store, _node, _admin, peer) = bound_store();
        note(&store, action::NODE_RESTORED, 1, STEP_5);
        assert_eq!(
            release(&mut store, 10, "not-admin", peer).unwrap_err(),
            FederationError::NotAdministrator
        );
        assert!(store.restore_hold().unwrap().is_held());
    }

    #[test]
    fn a_caller_cannot_forge_a_release_or_a_verified_record() {
        let (_dir, mut store, ..) = bound_store();
        for reserved in [action::NODE_RESTORE_RELEASED, action::NODE_RESTORE_VERIFIED] {
            assert!(store
                .append_audit(
                    UnixTime::from_secs(1),
                    Actor::Operator,
                    reserved,
                    &AuditDetail::new(),
                )
                .is_err());
        }
    }

    #[test]
    fn a_caller_cannot_forge_a_restore_record_and_the_real_one_carries_the_hold() {
        let (_dir, mut store, ..) = bound_store();
        // A legacy-style record, without the marker, is refused.
        assert!(store
            .append_audit(
                UnixTime::from_secs(1),
                Actor::Operator,
                action::NODE_RESTORED,
                &AuditDetail::new(),
            )
            .is_err());
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::None);
        // The dedicated function adds the marker whatever the detail holds.
        store
            .record_restore(UnixTime::from_secs(2), Actor::Operator, &AuditDetail::new())
            .unwrap();
        assert_eq!(store.restore_hold().unwrap(), RestoreHold::UntilRelease);
    }
}
