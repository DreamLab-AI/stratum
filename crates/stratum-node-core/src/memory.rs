//! Memory access from a federated node (Step 4e): the grant a member signs,
//! the request a grantee signs, and the answer the granting node sends back.
//!
//! A member grants one principal on one trusted peer node read access to
//! named memory namespaces. The grant is the body of a signed
//! `POST /api/v1/memory/grants` ([`MemoryGrantRequest`]). A read is a
//! NIP-98 authorisation signed by the grantee for
//! [`MEMORY_FEDERATED_PATH`] on the granting node, carried with its exact
//! body in a federation rumor of kind [`MEMORY_REQUEST_KIND`]
//! ([`MemoryRequestEnvelope`], [`MemoryRequestBody`]). The answer is one
//! rumor of kind [`MEMORY_ANSWER_KIND`] ([`MemoryAnswer`]).
//!
//! Request types deny unknown members and serialise their members in
//! declaration order, so a client signs exactly the bytes it sends. Views
//! and answers ignore members they do not name.
//!
//! This module checks shapes and bounds only. Whether a peer is trusted, a
//! grant exists, a member is in good standing or a signature verifies is
//! decided by the node.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::did::DidNostr;
use crate::federation::MAX_FEDERATION_CONTENT_BYTES;
use crate::id::{EventId, OperationId, UnixTime};

/// Rumor kind of a federated memory request.
///
/// **Provisional**, pending the operator's decision on the two kind
/// numbers. It is in the ephemeral range (20000 to 29999) and was absent
/// from the NIP kind registry when chosen (8 December 2026). The rumor
/// only ever travels inside a NIP-59 gift wrap. An administrator allows
/// memory access for a peer by adding this kind and
/// [`MEMORY_ANSWER_KIND`] to that peer's allowed kinds, so trusting a peer
/// for messages does not trust it for memory.
pub const MEMORY_REQUEST_KIND: u16 = 24510;

/// Rumor kind of the answer to a federated memory request.
///
/// **Provisional**, as [`MEMORY_REQUEST_KIND`] is, and always the request
/// kind plus one.
pub const MEMORY_ANSWER_KIND: u16 = MEMORY_REQUEST_KIND + 1;

/// Version written as `v` in a [`MemoryRequestEnvelope`] and a
/// [`MemoryAnswer`]. Any other value is refused.
pub const MEMORY_WIRE_VERSION: u32 = 1;

/// Path of the URL a grantee signs a federated memory request for:
/// the granting node's canonical origin followed by this path.
///
/// It is a name both nodes agree on so the signed-request verifier can be
/// used unchanged. It is not an HTTP route; the gate answers 404 for it.
pub const MEMORY_FEDERATED_PATH: &str = "/api/v1/memory/federated";

/// Most namespaces one grant may name.
pub const MAX_MEMORY_GRANT_NAMESPACES: usize = 16;

/// Longest namespace name, in UTF-8 bytes.
pub const MAX_MEMORY_NAMESPACE_BYTES: usize = 128;

/// Longest time a grant may run from the moment it is made: 90 days, in
/// seconds.
pub const MAX_MEMORY_GRANT_SECS: u64 = 90 * 24 * 60 * 60;

/// Most live grants one member may hold.
pub const MAX_MEMORY_GRANTS_PER_MEMBER: usize = 32;

/// Longest `authorization` member of a [`MemoryRequestEnvelope`], in bytes.
pub const MAX_MEMORY_AUTHORIZATION_BYTES: usize = 2048;

/// Longest `body` member of a [`MemoryRequestEnvelope`], in bytes.
pub const MAX_MEMORY_REQUEST_BODY_BYTES: usize = 1024;

/// Longest search query, in UTF-8 bytes.
pub const MAX_MEMORY_QUERY_BYTES: usize = 512;

/// Longest key of a retrieve, in UTF-8 bytes.
pub const MAX_MEMORY_KEY_BYTES: usize = 256;

/// Number of results a search asks for when its body names no `limit`.
pub const DEFAULT_MEMORY_SEARCH_LIMIT: u32 = 5;

/// Most results a search may ask for.
pub const MAX_MEMORY_SEARCH_LIMIT: u32 = 10;

/// Most characters of a stored value a search result carries as its
/// snippet.
pub const MAX_MEMORY_SNIPPET_CHARS: usize = 300;

/// Most UTF-8 bytes of a stored value a retrieve carries; a longer value
/// is cut on a character boundary. It is sized so one value fits a single
/// answer of [`MAX_FEDERATION_CONTENT_BYTES`].
pub const MAX_MEMORY_VALUE_BYTES: usize = 3000;

/// Whether `kind` is one of the two memory rumor kinds.
///
/// A node keeps the content of these kinds out of its inbox table, so
/// neither a query nor an answer rests there.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{
///     is_memory_kind, DEFAULT_FEDERATION_KIND, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
/// };
///
/// assert!(is_memory_kind(MEMORY_REQUEST_KIND));
/// assert!(is_memory_kind(MEMORY_ANSWER_KIND));
/// assert!(!is_memory_kind(DEFAULT_FEDERATION_KIND));
/// ```
pub const fn is_memory_kind(kind: u16) -> bool {
    kind == MEMORY_REQUEST_KIND || kind == MEMORY_ANSWER_KIND
}

/// Whether `name` may be granted or asked for as a memory namespace.
///
/// A name is 1 to [`MAX_MEMORY_NAMESPACE_BYTES`] bytes, holds no control
/// character, and is never exactly `"*"`, which a memory server reads as
/// every namespace. Whether the namespace exists is not checked.
///
/// # Examples
///
/// ```
/// use stratum_node_core::is_valid_memory_namespace;
///
/// assert!(is_valid_memory_namespace("project-notes"));
/// assert!(!is_valid_memory_namespace(""));
/// assert!(!is_valid_memory_namespace("*"));
/// assert!(!is_valid_memory_namespace("two\nlines"));
/// ```
pub fn is_valid_memory_namespace(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_MEMORY_NAMESPACE_BYTES
        && name != "*"
        && !name.chars().any(char::is_control)
}

/// What a memory grant allows. Only reading exists.
///
/// The text form is `"read"`; any other value fails to parse.
///
/// # Examples
///
/// ```
/// use stratum_node_core::MemoryAccess;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// assert_eq!(serde_json::to_string(&MemoryAccess::Read)?, "\"read\"");
/// assert!(serde_json::from_str::<MemoryAccess>("\"write\"").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum MemoryAccess {
    /// Search and retrieve within the granted namespaces.
    Read,
}

impl MemoryAccess {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
        }
    }
}

impl fmt::Display for MemoryAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The body of `POST /api/v1/memory/grants`: a member grants one principal
/// on one trusted peer read access to named namespaces of their memory.
///
/// The grantor is the request's signer and is never a member of the body.
/// The signed request is the grant: the node keeps the `Authorization`
/// value and these exact bytes, and the request's event ID is the grant's
/// identifier.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use stratum_node_core::{DidNostr, MemoryAccess, MemoryGrantRequest, UnixTime};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let peer = DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")?;
/// let grantor = DidNostr::from_hex("f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9")?;
/// let grantee = DidNostr::from_hex("e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13")?;
/// let now = UnixTime::from_secs(1_800_000_000);
///
/// let body = MemoryGrantRequest {
///     node,
///     peer,
///     grantee,
///     namespaces: vec!["plans".to_owned(), "notes".to_owned(), "plans".to_owned()],
///     access: MemoryAccess::Read,
///     expires_at: now.checked_add(Duration::from_secs(86_400)).ok_or("overflow")?,
///     operation_id: "grant-1".parse()?,
/// };
/// // The node stores the names sorted, each once.
/// assert_eq!(body.validate(grantor, now)?, ["notes", "plans"]);
/// // A grantee cannot be the member who grants.
/// assert!(body.validate(grantee, now).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGrantRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The trusted peer node the grantee asks through.
    pub peer: DidNostr,
    /// The principal on that peer who may read. The granting node cannot
    /// know whether it is a member there.
    pub grantee: DidNostr,
    /// The namespaces granted: 1 to [`MAX_MEMORY_GRANT_NAMESPACES`] names,
    /// each passing [`is_valid_memory_namespace`].
    pub namespaces: Vec<String>,
    /// What is granted.
    pub access: MemoryAccess,
    /// When the grant stops working. Required, in the future and at most
    /// [`MAX_MEMORY_GRANT_SECS`] ahead.
    pub expires_at: UnixTime,
    /// The member's operation ID.
    pub operation_id: OperationId,
}

impl MemoryGrantRequest {
    /// Checks the body's own rules and returns the namespaces as the node
    /// stores them: sorted bytewise, each once.
    ///
    /// `grantor` is the verified signer of the request and `now` the
    /// node's time. The `node` member, the peer's standing and the
    /// grantor's standing are the node's to check.
    ///
    /// # Errors
    ///
    /// Returns the first rule broken: a grantee who is the grantor or the
    /// peer node, a namespace count outside 1 to
    /// [`MAX_MEMORY_GRANT_NAMESPACES`], a name
    /// [`is_valid_memory_namespace`] refuses, or an expiry that is not
    /// after `now` or is more than [`MAX_MEMORY_GRANT_SECS`] after it.
    pub fn validate(
        &self,
        grantor: DidNostr,
        now: UnixTime,
    ) -> Result<Vec<String>, MemoryGrantError> {
        if self.grantee == grantor {
            return Err(MemoryGrantError::GranteeIsGrantor);
        }
        if self.grantee == self.peer {
            return Err(MemoryGrantError::GranteeIsPeer);
        }
        if self.namespaces.is_empty() || self.namespaces.len() > MAX_MEMORY_GRANT_NAMESPACES {
            return Err(MemoryGrantError::NamespaceCount);
        }
        if !self
            .namespaces
            .iter()
            .all(|name| is_valid_memory_namespace(name))
        {
            return Err(MemoryGrantError::Namespace);
        }
        if self.expires_at <= now {
            return Err(MemoryGrantError::Expired);
        }
        if self.expires_at.as_secs() - now.as_secs() > MAX_MEMORY_GRANT_SECS {
            return Err(MemoryGrantError::ExpiresTooLate);
        }
        let mut namespaces = self.namespaces.clone();
        namespaces.sort_unstable();
        namespaces.dedup();
        Ok(namespaces)
    }
}

/// Why a [`MemoryGrantRequest`] was refused by its own rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum MemoryGrantError {
    /// The grantee is the member who signed the grant.
    #[error("the grantee is the grantor")]
    GranteeIsGrantor,
    /// The grantee is the peer node's own key.
    #[error("the grantee is the peer node")]
    GranteeIsPeer,
    /// No namespace, or more than [`MAX_MEMORY_GRANT_NAMESPACES`].
    #[error("a grant names 1 to 16 namespaces")]
    NamespaceCount,
    /// A namespace is empty, too long, holds a control character or is
    /// `"*"`.
    #[error("invalid namespace name")]
    Namespace,
    /// `expires_at` is not after the node's time.
    #[error("the grant has already expired")]
    Expired,
    /// `expires_at` is more than [`MAX_MEMORY_GRANT_SECS`] ahead.
    #[error("the grant expires more than 90 days ahead")]
    ExpiresTooLate,
}

/// Whether a stored grant can still be used.
///
/// Expiry is not a state: a grant past `expires_at` stays `active` and is
/// refused by comparing the time at each request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MemoryGrantState {
    /// The grant is in force until it expires.
    Active,
    /// The grant was revoked and never works again.
    Revoked,
}

impl MemoryGrantState {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
        }
    }
}

impl fmt::Display for MemoryGrantState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What revoked a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MemoryGrantRevocation {
    /// The grantor revoked it.
    Member,
    /// The administrator withdrew trust from the peer. Trusting the peer
    /// again restores nothing.
    PeerWithdrawn,
    /// The grantor was removed from the node or archived.
    MemberRemoved,
    /// A newer grant for the same grantor, peer and grantee replaced it.
    Replaced,
}

impl MemoryGrantRevocation {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::PeerWithdrawn => "peer_withdrawn",
            Self::MemberRemoved => "member_removed",
            Self::Replaced => "replaced",
        }
    }
}

impl fmt::Display for MemoryGrantRevocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One grant as `GET /api/v1/memory/grants` shows it to its grantor.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{MemoryGrantState, MemoryGrantView};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: MemoryGrantView = serde_json::from_str(concat!(
///     r#"{"grant_id":"abababababababababababababababababababababababababababababababab","#,
///     r#""grantor":"did:nostr:f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9","#,
///     r#""peer":"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5","#,
///     r#""grantee":"did:nostr:e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13","#,
///     r#""namespaces":["notes"],"access":"read","expires_at":1800086400,"#,
///     r#""state":"active","created_at":1800000000,"updated_at":1800000000}"#,
/// ))?;
/// assert_eq!(view.state, MemoryGrantState::Active);
/// assert_eq!(view.revoked_reason, None);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemoryGrantView {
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
    /// Whether the grant is in force. An expired grant still reads
    /// `active`; compare `expires_at`.
    pub state: MemoryGrantState,
    /// What revoked the grant; absent while it is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<MemoryGrantRevocation>,
    /// When the grant was made.
    pub created_at: UnixTime,
    /// When the grant last changed.
    pub updated_at: UnixTime,
}

/// The operation a federated memory request asks for. No write exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum MemoryOp {
    /// Search one namespace for a query.
    Search,
    /// Read one entry of one namespace by key.
    Retrieve,
}

impl MemoryOp {
    /// Wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Retrieve => "retrieve",
        }
    }
}

impl fmt::Display for MemoryOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The body a grantee signs for one federated memory request.
///
/// The grantee signs a NIP-98 authorisation for method `POST` and the
/// granting node's canonical origin followed by [`MEMORY_FEDERATED_PATH`],
/// whose `payload` tag is the SHA-256 of this body's exact bytes. `node`
/// and `peer` bind the request to one pair of nodes, so it cannot be
/// replayed through another peer or to another node that shares an origin.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, MemoryOp, MemoryOperation, MemoryRequestBody};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body = MemoryRequestBody {
///     node: DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?,
///     peer: DidNostr::from_hex("c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5")?,
///     grantor: DidNostr::from_hex("f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9")?,
///     op: MemoryOp::Search,
///     namespace: "project-notes".to_owned(),
///     query: Some("release plan".to_owned()),
///     limit: None,
///     key: None,
/// };
/// assert_eq!(
///     body.operation()?,
///     MemoryOperation::Search { query: "release plan", limit: 5 }
/// );
/// assert!(serde_json::to_string(&body)?.ends_with(r#""namespace":"project-notes","query":"release plan"}"#));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryRequestBody {
    /// The granting node the request is addressed to.
    pub node: DidNostr,
    /// The asking node that carries the request.
    pub peer: DidNostr,
    /// The member whose memory is asked for.
    pub grantor: DidNostr,
    /// The operation.
    pub op: MemoryOp,
    /// The one namespace read. Always required.
    pub namespace: String,
    /// The search text; required for a search, absent for a retrieve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// How many results a search asks for; absent for a retrieve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// The key; required for a retrieve, absent for a search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl MemoryRequestBody {
    /// Checks the namespace and the members of the operation, and returns
    /// the operation with its default applied.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryRequestError::Namespace`] for a name
    /// [`is_valid_memory_namespace`] refuses,
    /// [`MemoryRequestError::UnexpectedField`] for a member that belongs
    /// to the other operation, and [`MemoryRequestError::Query`],
    /// [`MemoryRequestError::Limit`] or [`MemoryRequestError::Key`] for a
    /// member that is missing or out of bounds.
    pub fn operation(&self) -> Result<MemoryOperation<'_>, MemoryRequestError> {
        if !is_valid_memory_namespace(&self.namespace) {
            return Err(MemoryRequestError::Namespace);
        }
        match self.op {
            MemoryOp::Search => {
                if self.key.is_some() {
                    return Err(MemoryRequestError::UnexpectedField);
                }
                let query = self
                    .query
                    .as_deref()
                    .filter(|query| !query.is_empty() && query.len() <= MAX_MEMORY_QUERY_BYTES)
                    .ok_or(MemoryRequestError::Query)?;
                let limit = self.limit.unwrap_or(DEFAULT_MEMORY_SEARCH_LIMIT);
                if !(1..=MAX_MEMORY_SEARCH_LIMIT).contains(&limit) {
                    return Err(MemoryRequestError::Limit);
                }
                Ok(MemoryOperation::Search { query, limit })
            }
            MemoryOp::Retrieve => {
                if self.query.is_some() || self.limit.is_some() {
                    return Err(MemoryRequestError::UnexpectedField);
                }
                let key = self
                    .key
                    .as_deref()
                    .filter(|key| !key.is_empty() && key.len() <= MAX_MEMORY_KEY_BYTES)
                    .ok_or(MemoryRequestError::Key)?;
                Ok(MemoryOperation::Retrieve { key })
            }
        }
    }
}

/// A checked operation of a [`MemoryRequestBody`], borrowing its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MemoryOperation<'a> {
    /// Search the namespace.
    Search {
        /// The search text, 1 to [`MAX_MEMORY_QUERY_BYTES`] bytes.
        query: &'a str,
        /// Results asked for, 1 to [`MAX_MEMORY_SEARCH_LIMIT`].
        limit: u32,
    },
    /// Read one entry.
    Retrieve {
        /// The key, 1 to [`MAX_MEMORY_KEY_BYTES`] bytes.
        key: &'a str,
    },
}

/// Why a federated memory request was refused by its own shape.
///
/// No variant carries text from the request, so a refusal is safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum MemoryRequestError {
    /// The rumor content is over [`MAX_FEDERATION_CONTENT_BYTES`].
    #[error("request content is over the federation content limit")]
    ContentTooLong,
    /// The content is not the envelope's JSON, or holds an unknown member.
    #[error("malformed memory request envelope")]
    Malformed,
    /// The envelope's `v` is not [`MEMORY_WIRE_VERSION`].
    #[error("unsupported memory request version")]
    Version,
    /// `authorization` is over [`MAX_MEMORY_AUTHORIZATION_BYTES`].
    #[error("authorization is over 2048 bytes")]
    AuthorizationTooLong,
    /// `body` is over [`MAX_MEMORY_REQUEST_BODY_BYTES`].
    #[error("body is over 1024 bytes")]
    BodyTooLong,
    /// The namespace is empty, too long, holds a control character or is
    /// `"*"`.
    #[error("invalid namespace name")]
    Namespace,
    /// A search has no query, an empty one or one over
    /// [`MAX_MEMORY_QUERY_BYTES`].
    #[error("a search needs a query of 1 to 512 bytes")]
    Query,
    /// A search's limit is outside 1 to [`MAX_MEMORY_SEARCH_LIMIT`].
    #[error("a search limit is 1 to 10")]
    Limit,
    /// A retrieve has no key, an empty one or one over
    /// [`MAX_MEMORY_KEY_BYTES`].
    #[error("a retrieve needs a key of 1 to 256 bytes")]
    Key,
    /// The body holds a member that belongs to the other operation.
    #[error("the body holds a member of the other operation")]
    UnexpectedField,
}

/// The content of a memory request rumor: the grantee's `Authorization`
/// value and the exact body it covers.
///
/// The text form is
/// `{"v":1,"authorization":"Nostr …","body":"<exact JSON text>"}`. The
/// body travels as a string, never re-serialised, so the digest in the
/// authorisation's `payload` tag still matches on the granting node.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{MemoryRequestEnvelope, MemoryRequestError};
///
/// # fn main() -> Result<(), MemoryRequestError> {
/// let envelope = MemoryRequestEnvelope::new("Nostr abc".to_owned(), r#"{"op":"search"}"#.to_owned());
/// envelope.check()?;
/// let content = envelope.to_content();
/// assert_eq!(content, r#"{"v":1,"authorization":"Nostr abc","body":"{\"op\":\"search\"}"}"#);
///
/// let parsed = MemoryRequestEnvelope::parse(&content)?;
/// assert_eq!(parsed.authorization(), "Nostr abc");
/// assert_eq!(parsed.body(), r#"{"op":"search"}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemoryRequestEnvelope {
    authorization: String,
    body: String,
}

#[derive(Serialize)]
struct EnvelopeOut<'a> {
    v: u32,
    authorization: &'a str,
    body: &'a str,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeIn {
    v: u32,
    authorization: String,
    body: String,
}

impl MemoryRequestEnvelope {
    /// Pairs an `Authorization` value with the exact body it was signed
    /// over. Nothing is checked; call [`check`](Self::check) before
    /// sending.
    pub const fn new(authorization: String, body: String) -> Self {
        Self {
            authorization,
            body,
        }
    }

    /// The grantee's `Authorization: Nostr …` value.
    pub fn authorization(&self) -> &str {
        &self.authorization
    }

    /// The exact body text the authorisation covers.
    pub fn body(&self) -> &str {
        &self.body
    }

    /// Checks the size caps: each member against its own, and the encoded
    /// envelope against the rumor content limit, measured as it sits in
    /// the rumor ([`memory_content_encoded_len`]).
    ///
    /// The last check matters because the body is escaped when it is
    /// written as a JSON string, and the envelope is escaped again in the
    /// rumor, so members inside their caps can still encode to more than
    /// one rumor holds.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryRequestError::AuthorizationTooLong`],
    /// [`MemoryRequestError::BodyTooLong`] or
    /// [`MemoryRequestError::ContentTooLong`].
    pub fn check(&self) -> Result<(), MemoryRequestError> {
        if self.authorization.len() > MAX_MEMORY_AUTHORIZATION_BYTES {
            return Err(MemoryRequestError::AuthorizationTooLong);
        }
        if self.body.len() > MAX_MEMORY_REQUEST_BODY_BYTES {
            return Err(MemoryRequestError::BodyTooLong);
        }
        if memory_content_encoded_len(&self.to_content()) > MAX_FEDERATION_CONTENT_BYTES {
            return Err(MemoryRequestError::ContentTooLong);
        }
        Ok(())
    }

    /// Writes the envelope as rumor content.
    ///
    /// # Panics
    ///
    /// Does not panic: `serde_json` has no failure path for a struct of
    /// strings and an integer.
    pub fn to_content(&self) -> String {
        serde_json::to_string(&EnvelopeOut {
            v: MEMORY_WIRE_VERSION,
            authorization: &self.authorization,
            body: &self.body,
        })
        .expect("serde_json cannot fail on strings and an integer")
    }

    /// Reads rumor content received from a peer and applies the size caps.
    ///
    /// The signature, the body's members and the grant are not looked at.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryRequestError::ContentTooLong`] before anything is
    /// parsed, [`MemoryRequestError::Malformed`] for text that is not the
    /// envelope, [`MemoryRequestError::Version`] for another `v`, and
    /// what [`check`](Self::check) returns.
    pub fn parse(content: &str) -> Result<Self, MemoryRequestError> {
        if content.len() > MAX_FEDERATION_CONTENT_BYTES {
            return Err(MemoryRequestError::ContentTooLong);
        }
        let raw: EnvelopeIn =
            serde_json::from_str(content).map_err(|_| MemoryRequestError::Malformed)?;
        if raw.v != MEMORY_WIRE_VERSION {
            return Err(MemoryRequestError::Version);
        }
        let envelope = Self::new(raw.authorization, raw.body);
        envelope.check()?;
        Ok(envelope)
    }
}

/// The outcome a memory answer reports.
///
/// A missing grant, an expired or revoked one, a grantor who is unknown or
/// not in good standing and an ungranted namespace all answer `refused`,
/// so an asker learns nothing about which it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum MemoryAnswerStatus {
    /// The read ran; `results` holds what it found, which may be nothing.
    Ok,
    /// The request was not allowed. No reason is given.
    Refused,
    /// The request's signature was outside the freshness window. The two
    /// nodes' clocks may disagree.
    Stale,
    /// The grant's request rate was exceeded; ask again later.
    Busy,
    /// The member's memory could not be read in time.
    Unavailable,
}

impl MemoryAnswerStatus {
    /// Wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Refused => "refused",
            Self::Stale => "stale",
            Self::Busy => "busy",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for MemoryAnswerStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One entry of a memory answer.
///
/// A search result carries `score` and `snippet`, the first
/// [`MAX_MEMORY_SNIPPET_CHARS`] characters of the value. A retrieve
/// result carries `value`, at most [`MAX_MEMORY_VALUE_BYTES`] bytes of it,
/// and `value_bytes` when it was cut. Absent members are not written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryResult {
    /// The namespace the entry is in: the one the request named.
    pub namespace: String,
    /// The entry's key.
    pub key: String,
    /// The search score; higher is closer. Absent for a retrieve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// The start of the value, for a search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// The value, possibly cut, for a retrieve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The stored value's full length in bytes, when `value` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_bytes: Option<u64>,
}

/// The content of a memory answer rumor.
///
/// The text form of an `ok` answer is
/// `{"v":1,"status":"ok","truncated":false,"results":[…]}`. Every other
/// status is written as `{"v":1,"status":"<status>"}` and nothing more:
/// `truncated` and `results` are never written beside it, whatever the
/// fields hold, so every refusal is the same bytes.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{MemoryAnswer, MemoryAnswerStatus, MemoryResult};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let answer = MemoryAnswer::ok(vec![MemoryResult {
///     namespace: "project-notes".to_owned(),
///     key: "plan".to_owned(),
///     score: Some(0.71),
///     snippet: Some("ship on Friday".to_owned()),
///     value: None,
///     value_bytes: None,
/// }]);
/// let content = answer.to_content();
/// assert!(content.starts_with(r#"{"v":1,"status":"ok","truncated":false,"results":[{"#));
/// assert_eq!(serde_json::from_str::<MemoryAnswer>(&content)?, answer);
///
/// let refused = MemoryAnswer::status(MemoryAnswerStatus::Refused);
/// assert_eq!(refused.to_content(), r#"{"v":1,"status":"refused"}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryAnswer {
    /// The outcome.
    pub status: MemoryAnswerStatus,
    /// Whether results were dropped, or a retrieved value cut, to fit.
    pub truncated: bool,
    /// What was found. Empty unless `status` is `ok`.
    pub results: Vec<MemoryResult>,
}

#[derive(Serialize)]
struct AnswerOut<'a> {
    v: u32,
    status: MemoryAnswerStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    results: Option<&'a [MemoryResult]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerIn {
    v: u32,
    status: MemoryAnswerStatus,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    results: Vec<MemoryResult>,
}

impl MemoryAnswer {
    /// An `ok` answer holding `results`, not truncated.
    pub const fn ok(results: Vec<MemoryResult>) -> Self {
        Self {
            status: MemoryAnswerStatus::Ok,
            truncated: false,
            results,
        }
    }

    /// An answer with `status` and no results.
    pub const fn status(status: MemoryAnswerStatus) -> Self {
        Self {
            status,
            truncated: false,
            results: Vec::new(),
        }
    }

    /// Writes the answer as rumor content.
    ///
    /// The result may be longer than a rumor holds; pass the answer
    /// through [`fit_memory_answer`] first.
    ///
    /// # Panics
    ///
    /// Does not panic: `serde_json` has no failure path for these
    /// members. A score that is not finite is written as `null`.
    pub fn to_content(&self) -> String {
        serde_json::to_string(self).expect("serde_json cannot fail on a memory answer")
    }
}

impl Serialize for MemoryAnswer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ok = self.status == MemoryAnswerStatus::Ok;
        AnswerOut {
            v: MEMORY_WIRE_VERSION,
            status: self.status,
            truncated: ok.then_some(self.truncated),
            results: ok.then_some(self.results.as_slice()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MemoryAnswer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = AnswerIn::deserialize(deserializer)?;
        if raw.v != MEMORY_WIRE_VERSION {
            return Err(serde::de::Error::custom(
                "unsupported memory answer version",
            ));
        }
        if raw.status == MemoryAnswerStatus::Ok {
            Ok(Self {
                status: raw.status,
                truncated: raw.truncated,
                results: raw.results,
            })
        } else {
            Ok(Self::status(raw.status))
        }
    }
}

/// The length of `content` as it sits in a rumor's JSON: the content
/// string escaped, without its two quotes. Never less than the raw length.
///
/// This is the measure memory content is held to. A raw 4,096 bytes of
/// characters JSON escapes (quotes, backslashes, control characters)
/// grows past the signer's 16 KiB request bound once the rumor is sealed
/// and wrapped, so neither node's signer would take it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::memory_content_encoded_len;
///
/// assert_eq!(memory_content_encoded_len("plain"), 5);
/// assert_eq!(memory_content_encoded_len("a\nb"), 4);
/// assert_eq!(memory_content_encoded_len("\"q\""), 5);
/// ```
pub fn memory_content_encoded_len(content: &str) -> usize {
    serde_json::to_string(content).map_or(usize::MAX, |quoted| quoted.len().saturating_sub(2))
}

/// Whether an answer's content fits one rumor, measured as
/// [`memory_content_encoded_len`].
fn answer_fits(answer: &MemoryAnswer) -> bool {
    memory_content_encoded_len(&answer.to_content()) <= MAX_FEDERATION_CONTENT_BYTES
}

/// Fits an answer to one rumor: at most [`MAX_FEDERATION_CONTENT_BYTES`]
/// of content, measured as it sits in the rumor
/// ([`memory_content_encoded_len`]), which is never less than its raw
/// length.
///
/// An answer that already fits is returned unchanged. Otherwise
/// `truncated` is set and something is always removed, so the flag is
/// never untrue: results are dropped from the end while more than one
/// remains, and a lone result whose `value` is still too long is cut to
/// the longest prefix that fits, on a character boundary, with
/// `value_bytes` keeping the stored length. A lone result that cannot fit
/// at all is dropped. Nothing is split across messages. The function is
/// pure: the same answer always gives the same bytes.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{
///     fit_memory_answer, memory_content_encoded_len, MemoryAnswer, MemoryResult,
///     MAX_FEDERATION_CONTENT_BYTES,
/// };
///
/// let row = |index: usize| MemoryResult {
///     namespace: "notes".to_owned(),
///     key: format!("key-{index}"),
///     score: Some(0.5),
///     snippet: Some("s".repeat(900)),
///     value: None,
///     value_bytes: None,
/// };
/// let fitted = fit_memory_answer(MemoryAnswer::ok((0..10).map(row).collect()));
/// assert!(fitted.truncated);
/// assert_eq!(fitted.results.len(), 4);
/// assert_eq!(fitted.results[3].key, "key-3");
/// assert!(memory_content_encoded_len(&fitted.to_content()) <= MAX_FEDERATION_CONTENT_BYTES);
///
/// // A lone value of newlines is cut, not dropped.
/// let value = MemoryResult {
///     namespace: "notes".to_owned(),
///     key: "plan".to_owned(),
///     score: None,
///     snippet: None,
///     value: Some("\n".repeat(3000)),
///     value_bytes: None,
/// };
/// let fitted = fit_memory_answer(MemoryAnswer::ok(vec![value]));
/// assert!(fitted.truncated);
/// assert_eq!(fitted.results[0].value_bytes, Some(3000));
/// assert!(!fitted.results[0].value.as_deref().unwrap_or_default().is_empty());
/// ```
///
/// # Panics
///
/// Does not panic: see [`MemoryAnswer::to_content`].
pub fn fit_memory_answer(mut answer: MemoryAnswer) -> MemoryAnswer {
    if answer.status != MemoryAnswerStatus::Ok || answer_fits(&answer) {
        return answer;
    }
    answer.truncated = true;
    if answer.results.len() > 1 {
        answer.results.pop();
        while answer.results.len() > 1 && !answer_fits(&answer) {
            answer.results.pop();
        }
        if answer_fits(&answer) {
            return answer;
        }
    }
    let Some(mut lone) = answer.results.pop() else {
        return answer;
    };
    let Some(value) = lone.value.take() else {
        return answer;
    };
    lone.value_bytes = lone.value_bytes.or_else(|| u64::try_from(value.len()).ok());
    answer.results.push(lone);
    // The longest prefix shorter than the whole whose answer fits; the
    // encoding grows with the prefix, so a binary search finds it.
    let ends: Vec<usize> = value.char_indices().map(|(start, _)| start).collect();
    let try_end = |answer: &mut MemoryAnswer, end: usize| {
        answer.results[0].value = Some(value[..end].to_owned());
        answer_fits(answer)
    };
    let (mut low, mut high) = (0usize, ends.len().saturating_sub(1));
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if try_end(&mut answer, ends[mid]) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let end = ends.get(low).copied().unwrap_or(0);
    if end == 0 || !try_end(&mut answer, end) {
        answer.results.clear();
    }
    answer
}

/// The most grants `GET /api/v1/memory/grants` lists: the signer's newest
/// 64, live and revoked.
pub const MAX_MEMORY_GRANT_LIST: usize = 64;

/// How long the asking node waits for an answer: a request still pending
/// 120 seconds after it was queued reads `expired`, and a later answer is
/// dropped.
pub const MEMORY_REMOTE_PENDING_SECS: u64 = 120;

/// How long the asking node keeps an answer nobody has read: 10 minutes.
pub const MEMORY_REMOTE_ANSWERED_SECS: u64 = 600;

/// The answer to `GET /api/v1/memory/grants`: the signer's own grants,
/// newest first, at most [`MAX_MEMORY_GRANT_LIST`].
///
/// # Examples
///
/// ```
/// use stratum_node_core::MemoryGrantList;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let list: MemoryGrantList = serde_json::from_str(r#"{"grants":[]}"#)?;
/// assert!(list.grants.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemoryGrantList {
    /// The grants, newest first.
    pub grants: Vec<MemoryGrantView>,
}

/// The body of `POST /api/v1/memory/grants/{grant_id}/revoke`, signed by
/// the grantor.
///
/// # Examples
///
/// ```
/// use stratum_node_core::MemoryGrantRevokeRequest;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let body: MemoryGrantRevokeRequest = serde_json::from_str(concat!(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","#,
///     r#""operation_id":"revoke-1"}"#,
/// ))?;
/// assert_eq!(body.operation_id.as_str(), "revoke-1");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryGrantRevokeRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// Idempotency: a resend returns the stored response.
    pub operation_id: OperationId,
}

/// The body of `POST /api/v1/memory/remote` on the asking node: a member
/// asks their own node to carry a federated memory request to a peer.
///
/// `authorization` and `body` are the request as the grantee signed it for
/// the granting node (see [`MemoryRequestEnvelope`]); the asking node
/// checks their sizes, not the signature, which only the granting node
/// can judge.
///
/// # Examples
///
/// ```
/// use stratum_node_core::RemoteMemoryRequest;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let body: RemoteMemoryRequest = serde_json::from_str(concat!(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","#,
///     r#""peer":"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5","#,
///     r#""authorization":"Nostr e30=","body":"{}","operation_id":"ask-1"}"#,
/// ))?;
/// assert_eq!(body.envelope().body(), "{}");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteMemoryRequest {
    /// The asking node: the one the request is addressed to.
    pub node: DidNostr,
    /// The granting node to carry the request to.
    pub peer: DidNostr,
    /// The grantee's NIP-98 `Authorization` value for the granting node.
    pub authorization: String,
    /// The exact body the grantee signed.
    pub body: String,
    /// Idempotency: a resend returns the stored response.
    pub operation_id: OperationId,
}

impl RemoteMemoryRequest {
    /// The envelope the request travels in.
    pub fn envelope(&self) -> MemoryRequestEnvelope {
        MemoryRequestEnvelope::new(self.authorization.clone(), self.body.clone())
    }
}

/// The answer to `POST /api/v1/memory/remote` (202): the rumor the request
/// left in, by which its answer is read.
///
/// # Examples
///
/// ```
/// use stratum_node_core::RemoteMemoryQueued;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let queued: RemoteMemoryQueued = serde_json::from_str(concat!(
///     r#"{"rumor_id":"abababababababababababababababababababababababababababababababab","#,
///     r#""peer":"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5"}"#,
/// ))?;
/// assert_eq!(queued.rumor_id.len(), 64);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteMemoryQueued {
    /// The request's rumor ID, 64 lowercase hexadecimal digits.
    pub rumor_id: String,
    /// The granting node asked.
    pub peer: DidNostr,
}

/// Where a remote memory request stands, as the member who asked is shown
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RemoteMemoryState {
    /// No answer yet, and fewer than [`MEMORY_REMOTE_PENDING_SECS`] have
    /// passed.
    Pending,
    /// The answer arrived; it is shown once and then deleted.
    Answered,
    /// No answer arrived in time; a later one is dropped.
    Expired,
}

impl RemoteMemoryState {
    /// Wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Expired => "expired",
        }
    }
}

impl fmt::Display for RemoteMemoryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The answer to `GET /api/v1/memory/remote/{rumor_id}`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{MemoryAnswerStatus, RemoteMemoryState, RemoteMemoryView};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: RemoteMemoryView = serde_json::from_str(concat!(
///     r#"{"rumor_id":"abababababababababababababababababababababababababababababababab","#,
///     r#""peer":"did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5","#,
///     r#""state":"answered","answer":{"v":1,"status":"refused"}}"#,
/// ))?;
/// assert_eq!(view.state, RemoteMemoryState::Answered);
/// assert_eq!(view.answer.map(|a| a.status), Some(MemoryAnswerStatus::Refused));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteMemoryView {
    /// The request's rumor ID.
    pub rumor_id: String,
    /// The granting node asked.
    pub peer: DidNostr,
    /// Where the request stands.
    pub state: RemoteMemoryState,
    /// The granting node's answer, when `state` is `answered`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<MemoryAnswer>,
}
