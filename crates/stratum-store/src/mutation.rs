//! The request context every mutating operation takes, the stored response
//! and the replay table.

use rusqlite::{params, Connection, OptionalExtension};
use stratum_node_core::{DidNostr, EventId, OperationId, Sha256Digest, UnixTime, VerifiedRequest};

use crate::db::{self, time_to_sql, DatabaseError};

/// The verified facts about one mutating request.
///
/// The controller verifies the signed request with `stratum-node-core` and
/// builds a `Mutation` from the result. Every mutating store method takes
/// one, checks the replay table first in the same transaction as the
/// mutation, and records the response there on success, so the replay check
/// cannot be skipped or separated from the write it guards.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{EventId, NostrSecretKey, OperationId, Sha256Digest, UnixTime};
/// use stratum_store::Mutation;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let admin = NostrSecretKey::from_hex(&"07".repeat(32))?.public();
/// let body = br#"{"node":"...","operation_id":"apply-1"}"#;
/// let mutation = Mutation::new(EventId::from_bytes([1; 32]), admin, UnixTime::from_secs(1_700_000_000))
///     .with_request_sha256(Sha256Digest::of(body))
///     .with_operation_id("apply-1".parse::<OperationId>()?);
/// assert_eq!(mutation.actor(), admin);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutation {
    event_id: EventId,
    actor: DidNostr,
    now: UnixTime,
    request_sha256: Option<Sha256Digest>,
    operation_id: Option<OperationId>,
    /// The route target the store binds the operation ID to, for a
    /// mutation whose target is not in its body; set only by the store.
    target: Option<Target>,
    /// The member a workspace-slot operation is about, when its route names
    /// one in the path; set by the route through [`Mutation::within_member`].
    member: Option<DidNostr>,
}

/// What a targeted operation is bound to, and the domain tag of its
/// fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    tag: &'static [u8],
    text: String,
}

/// Domain tag of a targeted operation's fingerprint: SHA-256 over this tag,
/// the target, a NUL and the request digest. Used for invitations.
const TARGET_FINGERPRINT_TAG: &[u8] = b"stratum-store/operation-target/v1\0";

/// Domain tag of a member operation's fingerprint, whose target names the
/// member and its generation (schema 3). A Step 2 operation, fingerprinted
/// under the version 1 tag without a generation, does not match one
/// fingerprinted under this tag, so retrying it after the upgrade is a
/// conflict rather than a replay.
const MEMBER_FINGERPRINT_TAG: &[u8] = b"stratum-store/operation-member/v2\0";

/// Domain tag of a member-scoped workspace-slot operation's fingerprint,
/// whose target names the slot and the member. A slot wipe or release that
/// finished under the slot-only binding (`TARGET_FINGERPRINT_TAG`) does not
/// match one fingerprinted under this tag, so retrying it after the upgrade
/// is a conflict rather than a replay: the same step 3 accepted for member
/// operations (`MEMBER_FINGERPRINT_TAG`).
const SLOT_MEMBER_FINGERPRINT_TAG: &[u8] = b"stratum-store/operation-slot-member/v1\0";

impl Mutation {
    /// Builds a context from a verified event ID, its signer and the current
    /// time.
    pub fn new(event_id: EventId, actor: DidNostr, now: UnixTime) -> Self {
        Self {
            event_id,
            actor,
            now,
            request_sha256: None,
            operation_id: None,
            target: None,
            member: None,
        }
    }

    /// Builds a context from a request verified by
    /// [`stratum_node_core::verify_request`]: its event ID, signer and
    /// payload digest.
    pub fn from_verified(request: &VerifiedRequest, now: UnixTime) -> Self {
        Self {
            event_id: request.event_id(),
            actor: request.signer(),
            now,
            request_sha256: request.payload(),
            operation_id: None,
            target: None,
            member: None,
        }
    }

    /// Sets the SHA-256 of the request body, which decides whether a reused
    /// operation ID is a retry or a conflict.
    #[must_use]
    pub fn with_request_sha256(mut self, digest: Sha256Digest) -> Self {
        self.request_sha256 = Some(digest);
        self
    }

    /// Sets the operation ID carried in the request body.
    #[must_use]
    pub fn with_operation_id(mut self, operation_id: OperationId) -> Self {
        self.operation_id = Some(operation_id);
        self
    }

    /// Marks the mutation as one about `member`'s workspace slot, for a
    /// route that names the member in its path (`wipe-workspace`,
    /// `release-workspace`). The store then binds the operation ID to the
    /// slot **and** the member, so an ID that finished for one member's slot
    /// is a conflict, not a replay, for another member's request that
    /// names the same slot with the same body.
    #[must_use]
    pub fn within_member(mut self, member: DidNostr) -> Self {
        self.member = Some(member);
        self
    }

    /// The member the mutation names in its route path, if any.
    pub(crate) fn member(&self) -> Option<DidNostr> {
        self.member
    }

    /// Returns the verified event ID.
    pub fn event_id(&self) -> EventId {
        self.event_id
    }

    /// Returns the verified signer.
    pub fn actor(&self) -> DidNostr {
        self.actor
    }

    /// Returns the time the caller supplied.
    pub fn now(&self) -> UnixTime {
        self.now
    }

    /// Returns the SHA-256 of the request body, if set.
    pub fn request_sha256(&self) -> Option<Sha256Digest> {
        self.request_sha256
    }

    /// Returns the operation ID, if set.
    pub fn operation_id(&self) -> Option<&OperationId> {
        self.operation_id.as_ref()
    }

    /// The same mutation bound to `target`, the object a route names in its
    /// path rather than its body (an invitation, a member), so that one
    /// operation ID cannot be replayed against another target.
    pub(crate) fn bound_to(&self, target: String) -> Self {
        Self {
            target: Some(Target {
                tag: TARGET_FINGERPRINT_TAG,
                text: target,
            }),
            ..self.clone()
        }
    }

    /// The same mutation bound to `slot`, and to the member it is about
    /// when [`within_member`](Self::within_member) named one.
    pub(crate) fn bound_to_slot(&self, slot: &str) -> Self {
        match self.member {
            Some(member) => Self {
                target: Some(Target {
                    tag: SLOT_MEMBER_FINGERPRINT_TAG,
                    text: format!("workspace-slot:{slot}:member:{}", member.to_hex()),
                }),
                ..self.clone()
            },
            None => self.bound_to(format!("workspace-slot:{slot}")),
        }
    }

    /// The same mutation bound to one member's generation, so that one
    /// operation ID cannot be replayed against another member or against
    /// a later membership of the same key. The action is compared
    /// separately, and the request digest is part of the fingerprint.
    /// `generation` is `None` when the key holds no membership.
    pub(crate) fn bound_to_member(&self, did: DidNostr, generation: Option<u64>) -> Self {
        Self {
            target: Some(Target {
                tag: MEMBER_FINGERPRINT_TAG,
                text: format!("member:{}:{}", did.to_hex(), generation.unwrap_or(0)),
            }),
            ..self.clone()
        }
    }

    /// What the replay table stores and compares for this request: the
    /// request digest, or, for a mutation bound to a target, a digest over
    /// the target and the request digest. `None` without a request digest.
    fn fingerprint(&self) -> Option<Sha256Digest> {
        let digest = self.request_sha256?;
        let Some(target) = &self.target else {
            return Some(digest);
        };
        let mut input = Vec::with_capacity(target.tag.len() + target.text.len() + 1 + 32);
        input.extend_from_slice(target.tag);
        input.extend_from_slice(target.text.as_bytes());
        input.push(0);
        input.extend_from_slice(digest.as_bytes());
        Some(Sha256Digest::of(&input))
    }
}

/// The response the controller sent for a committed mutation, stored so a
/// repeat of the same request returns it byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StoredResponse {
    status: u16,
    body: Vec<u8>,
}

impl StoredResponse {
    /// Wraps an HTTP status code and the exact response body bytes.
    pub fn new(status: u16, body: Vec<u8>) -> Self {
        Self { status, body }
    }

    /// Returns the HTTP status code.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Returns the exact response body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Consumes the response and returns the body bytes.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }
}

/// The result of a mutating store method.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome<T> {
    /// The mutation executed and committed now.
    Fresh {
        /// What the mutation produced.
        value: T,
        /// The response that was stored with it.
        response: StoredResponse,
    },
    /// The request was seen before. Nothing executed; this is the response
    /// stored when it first committed.
    Replayed(StoredResponse),
}

impl<T> Outcome<T> {
    /// Returns the response to send, fresh or stored.
    pub fn response(&self) -> &StoredResponse {
        match self {
            Self::Fresh { response, .. } | Self::Replayed(response) => response,
        }
    }

    /// Consumes the outcome and returns the response to send.
    pub fn into_response(self) -> StoredResponse {
        match self {
            Self::Fresh { response, .. } | Self::Replayed(response) => response,
        }
    }

    /// Returns `true` when nothing executed because the request was seen
    /// before.
    pub fn is_replayed(&self) -> bool {
        matches!(self, Self::Replayed(_))
    }
}

/// An operation ID that was already used by a different request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("operation id already used by a different request")]
pub struct OperationConflictError;

pub(crate) enum ReplayCheck {
    Fresh,
    Replayed(StoredResponse),
}

pub(crate) enum ReplayCheckError {
    Conflict,
    Database(DatabaseError),
}

impl From<DatabaseError> for ReplayCheckError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for ReplayCheckError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.into())
    }
}

/// A stored request found by its operation ID.
struct PriorOperation {
    actor: String,
    digest: Option<Vec<u8>>,
    action: String,
    status: i64,
    body: Vec<u8>,
}

/// Looks the request up by event ID, then by operation ID, inside the
/// caller's write transaction.
///
/// A seen event ID returns its stored response. A seen operation ID returns
/// the stored response only when the signer, the request fingerprint (the
/// body digest, bound to the target for a targeted mutation) and the action
/// all match: a re-signed retry of the same request to the same operation
/// and target. Any other reuse of the operation ID is a conflict. A re-signed
/// retry is also recorded under its own event ID, with no operation ID, so
/// [`stored_response`] answers for it; the caller commits that row.
pub(crate) fn check(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
) -> Result<ReplayCheck, ReplayCheckError> {
    if let Some(stored) = stored_response(conn, mutation.event_id)? {
        return Ok(ReplayCheck::Replayed(stored));
    }
    match lookup_operation(conn, mutation, action)? {
        Some(response) => {
            insert(conn, mutation, None, action, &response)?;
            Ok(ReplayCheck::Replayed(response))
        }
        None => Ok(ReplayCheck::Fresh),
    }
}

/// Whether the object a request names holds work of the kind the operation
/// would do now (a wipe still to run), for [`check_pending`] and
/// [`peek_pending`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    /// It does not: a finished operation found by ID is a retry.
    None,
    /// It does: a finished operation found by ID is another one's.
    Waiting,
}

/// As [`check`], for a request that has work to do now: `work` says the
/// object it names (a slot) holds work of the kind the operation would do
/// (a wipe still to run). The request's own event ID still gets its stored
/// answer, but a finished operation found only by operation ID cannot be
/// this request's retry, because the work it finished is not the work now
/// waiting (a later membership generation reused the ID): that is a
/// conflict, so the stored answer is not returned in place of the work.
pub(crate) fn check_pending(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
    work: Work,
) -> Result<ReplayCheck, ReplayCheckError> {
    if work == Work::Waiting && stored_response(conn, mutation.event_id)?.is_none() {
        if lookup_operation(conn, mutation, action)?.is_some() {
            return Err(ReplayCheckError::Conflict);
        }
        return Ok(ReplayCheck::Fresh);
    }
    check(conn, mutation, action)
}

/// As [`peek`], with the `work` rule of [`check_pending`].
pub(crate) fn peek_pending(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
    work: Work,
) -> Result<Option<StoredResponse>, ReplayCheckError> {
    if work == Work::Waiting && stored_response(conn, mutation.event_id)?.is_none() {
        if lookup_operation(conn, mutation, action)?.is_some() {
            return Err(ReplayCheckError::Conflict);
        }
        return Ok(None);
    }
    peek(conn, mutation, action)
}

/// Looks the request up by event ID, then by operation ID, as [`check`]
/// does, and writes nothing.
pub(crate) fn peek(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
) -> Result<Option<StoredResponse>, ReplayCheckError> {
    if let Some(stored) = stored_response(conn, mutation.event_id)? {
        return Ok(Some(stored));
    }
    lookup_operation(conn, mutation, action)
}

/// The operation-ID half of [`check`]: the stored response of a matching
/// earlier request, `None` for an unused operation ID, or a conflict.
fn lookup_operation(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
) -> Result<Option<StoredResponse>, ReplayCheckError> {
    let Some(operation_id) = &mutation.operation_id else {
        return Ok(None);
    };
    let row: Option<PriorOperation> = conn
        .prepare_cached(
            "SELECT actor, request_sha256, action, status, response FROM request \
             WHERE operation_id = ?1",
        )?
        .query_row(params![operation_id.as_str()], |row| {
            Ok(PriorOperation {
                actor: row.get(0)?,
                digest: row.get(1)?,
                action: row.get(2)?,
                status: row.get(3)?,
                body: row.get(4)?,
            })
        })
        .optional()?;
    let Some(prior) = row else {
        return Ok(None);
    };
    let same_actor = db::did_from_sql(&prior.actor)? == mutation.actor;
    let same_body = match (&prior.digest, mutation.fingerprint()) {
        (Some(stored), Some(presented)) => stored.as_slice() == presented.as_bytes().as_slice(),
        _ => false,
    };
    let same_action = prior.action == action;
    if !(same_actor && same_body && same_action) {
        return Err(ReplayCheckError::Conflict);
    }
    Ok(Some(StoredResponse::new(
        status_from_sql(prior.status)?,
        prior.body,
    )))
}

/// Returns the stored response for an event ID, if it was seen.
pub(crate) fn stored_response(
    conn: &Connection,
    event_id: EventId,
) -> Result<Option<StoredResponse>, DatabaseError> {
    let row: Option<(i64, Vec<u8>)> = conn
        .prepare_cached("SELECT status, response FROM request WHERE event_id = ?1")?
        .query_row(params![&event_id.as_bytes()[..]], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    row.map(|(status, body)| Ok(StoredResponse::new(status_from_sql(status)?, body)))
        .transpose()
}

/// Records the response for a committed mutation in the caller's
/// transaction.
pub(crate) fn record(
    conn: &Connection,
    mutation: &Mutation,
    action: &str,
    response: &StoredResponse,
) -> Result<(), DatabaseError> {
    insert(
        conn,
        mutation,
        mutation.operation_id.as_ref(),
        action,
        response,
    )
}

fn insert(
    conn: &Connection,
    mutation: &Mutation,
    operation_id: Option<&OperationId>,
    action: &str,
    response: &StoredResponse,
) -> Result<(), DatabaseError> {
    conn.prepare_cached(
        "INSERT INTO request \
         (event_id, operation_id, actor, request_sha256, action, status, response, recorded_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        &mutation.event_id.as_bytes()[..],
        operation_id.map(OperationId::as_str),
        mutation.actor.to_string(),
        mutation.fingerprint().map(|d| d.as_bytes().to_vec()),
        action,
        i64::from(response.status),
        response.body,
        time_to_sql(mutation.now)?,
    ])?;
    Ok(())
}

fn status_from_sql(status: i64) -> Result<u16, DatabaseError> {
    u16::try_from(status).map_err(|_| DatabaseError::corrupt("response status"))
}
