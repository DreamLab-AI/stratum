//! Federation peer trust, NIP-59 rumor, and outbox/inbox wire types (Step 4a).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{DidNostr, OperationId, UnixTime};

/// Default NIP-59 rumor kind for benign structured node-to-node federation
/// messages (NIP-17 / NIP-59 direct message rumor).
pub const DEFAULT_FEDERATION_KIND: u16 = 14;

/// Rumor kind of a delivery receipt: the receiving node's statement, under
/// its own key, that it committed the message its one `e` tag names (D07).
///
/// **Provisional**, as the two memory kinds are: it is in the ephemeral
/// range and only ever travels inside a NIP-59 gift wrap. An administrator
/// allows it per peer by listing it in the peer's allowed kinds; the default
/// list does not hold it.
pub const FEDERATION_RECEIPT_KIND: u16 = 24512;

/// The whole content of a delivery receipt: a fixed word, as the signer
/// wraps no empty content. What the receipt says is its kind, its `e` tag and
/// the key that sealed it; a receiver does not read this.
pub const FEDERATION_RECEIPT_CONTENT: &str = "committed";

/// Whether the node that commits a message of `kind` answers it with a
/// delivery receipt, when both nodes allow [`FEDERATION_RECEIPT_KIND`].
///
/// Every kind but the receipt itself and the two memory kinds
/// ([`is_memory_kind`](crate::is_memory_kind)), whose exchange has its own
/// answer.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{
///     is_receipted_kind, DEFAULT_FEDERATION_KIND, FEDERATION_RECEIPT_KIND,
///     MEMORY_REQUEST_KIND,
/// };
///
/// assert!(is_receipted_kind(DEFAULT_FEDERATION_KIND));
/// assert!(!is_receipted_kind(FEDERATION_RECEIPT_KIND));
/// assert!(!is_receipted_kind(MEMORY_REQUEST_KIND));
/// ```
pub const fn is_receipted_kind(kind: u16) -> bool {
    kind != FEDERATION_RECEIPT_KIND && !crate::memory::is_memory_kind(kind)
}

/// NIP-59 seal event kind (signed by the true sender node key).
pub const NIP59_SEAL_KIND: u16 = 13;

/// NIP-59 gift-wrap event kind (signed by a fresh ephemeral key).
pub const NIP59_GIFT_WRAP_KIND: u16 = 1059;

/// Maximum length of a federation message's content (4 KiB), measured as
/// it sits in the rumor ([`federation_content_encoded_len`]), so the doubly
/// encrypted NIP-59 gift wrap fits inside the signer's 16 KiB request
/// limit at the receiving node.
pub const MAX_FEDERATION_CONTENT_BYTES: usize = 4 * 1024;

/// The length of `content` as it sits in a rumor's JSON: the content
/// string escaped, without its two quotes. Never less than the raw length.
///
/// This is the measure federation content is held to, for the
/// administrator's messages and for the memory kinds alike. A raw 4,096
/// bytes of characters JSON escapes (quotes, backslashes, control
/// characters) grows past the signer's 16 KiB request bound once the rumor
/// is sealed and wrapped, so the receiving node's signer would refuse to
/// open it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::federation_content_encoded_len;
///
/// assert_eq!(federation_content_encoded_len("plain"), 5);
/// assert_eq!(federation_content_encoded_len("a\nb"), 4);
/// assert_eq!(federation_content_encoded_len("\"q\""), 5);
/// ```
pub fn federation_content_encoded_len(content: &str) -> usize {
    serde_json::to_string(content).map_or(usize::MAX, |quoted| quoted.len().saturating_sub(2))
}

/// Whether `content` fits one federation rumor: at most
/// [`MAX_FEDERATION_CONTENT_BYTES`] as measured by
/// [`federation_content_encoded_len`].
///
/// # Examples
///
/// ```
/// use stratum_node_core::{federation_content_fits, MAX_FEDERATION_CONTENT_BYTES};
///
/// assert!(federation_content_fits(&"x".repeat(MAX_FEDERATION_CONTENT_BYTES)));
/// assert!(!federation_content_fits(&"\"".repeat(MAX_FEDERATION_CONTENT_BYTES)));
/// ```
pub fn federation_content_fits(content: &str) -> bool {
    federation_content_encoded_len(content) <= MAX_FEDERATION_CONTENT_BYTES
}

/// Maximum number of allowed kinds configured on one peer.
pub const MAX_PEER_ALLOWED_KINDS: usize = 16;

/// Permitted message flow direction for a trusted federation peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FederationDirection {
    /// Only inbound messages from this peer are accepted.
    Inbound,
    /// Only outbound messages to this peer are permitted.
    Outbound,
    /// Both inbound and outbound messages are permitted.
    Both,
}

impl FederationDirection {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
            Self::Both => "both",
        }
    }

    /// Whether inbound messages from this peer are permitted.
    pub const fn allows_inbound(self) -> bool {
        matches!(self, Self::Inbound | Self::Both)
    }

    /// Whether outbound messages to this peer are permitted.
    pub const fn allows_outbound(self) -> bool {
        matches!(self, Self::Outbound | Self::Both)
    }
}

impl fmt::Display for FederationDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Invalid [`FederationDirection`] spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("direction must be inbound, outbound or both")]
pub struct ParseDirectionError;

impl FromStr for FederationDirection {
    type Err = ParseDirectionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "inbound" => Ok(Self::Inbound),
            "outbound" => Ok(Self::Outbound),
            "both" => Ok(Self::Both),
            _ => Err(ParseDirectionError),
        }
    }
}

/// Trust state of a declared federation peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PeerState {
    /// Actively trusted for its configured directions and kinds.
    Trusted,
    /// Trust has been withdrawn by the administrator; no messages cross.
    Withdrawn,
}

impl PeerState {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Withdrawn => "withdrawn",
        }
    }
}

impl fmt::Display for PeerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Delivery state of an outbound federation message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutboxState {
    /// Persisted and awaiting delivery or retry.
    Queued,
    /// Accepted by the peer's relay (NIP-20 `OK true`). Final for a peer
    /// that sends no delivery receipt.
    Published,
    /// Committed by the peer's node, which said so in a delivery receipt
    /// ([`FEDERATION_RECEIPT_KIND`]).
    Committed,
    /// Permanently failed or peer withdrawn before delivery.
    Failed,
}

impl OutboxState {
    /// Wire and storage spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Published => "published",
            Self::Committed => "committed",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for OutboxState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validates a federation relay URL (`wss://<host>[:<port>][/<path>]`).
///
/// Only `wss://` is accepted on the wire: plaintext `ws://` is refused so
/// node-to-node federation traffic always traverses TLS (ADR D14).
pub fn is_valid_relay_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("wss://") else {
        return false;
    };
    if rest.is_empty() || rest.len() > 256 {
        return false;
    }
    if rest
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

/// Unsigned NIP-59 rumor carried inside a kind `13` seal and kind `1059` wrap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationRumor {
    /// Canonical NIP-01 SHA-256 event ID (64 lowercase hex).
    pub id: String,
    /// Sender node's 64-char hex public key (must equal seal `pubkey`).
    pub pubkey: String,
    /// Creation time in whole Unix seconds.
    pub created_at: u64,
    /// Rumor kind (e.g. `14`).
    pub kind: u16,
    /// NIP-01 tags (e.g. `[["p", "<recipient_node_hex>"]]`).
    pub tags: Vec<Vec<String>>,
    /// Inert UTF-8 payload.
    pub content: String,
}

impl FederationRumor {
    /// Computes the canonical NIP-01 rumor ID (`sha256([0, pubkey, created_at, kind, tags, content])`).
    ///
    /// # Errors
    ///
    /// Returns a JSON serialization error only if serialization fails (infallible for valid strings).
    pub fn compute_id(
        pubkey: &str,
        created_at: u64,
        kind: u16,
        tags: &[Vec<String>],
        content: &str,
    ) -> Result<String, serde_json::Error> {
        let canonical = serde_json::to_string(&(0u8, pubkey, created_at, kind, tags, content))?;
        let digest = Sha256::digest(canonical.as_bytes());
        Ok(hex::encode(digest))
    }

    /// Recomputes and returns whether `self.id` matches the canonical NIP-01 digest.
    pub fn has_valid_id(&self) -> bool {
        Self::compute_id(
            &self.pubkey,
            self.created_at,
            self.kind,
            &self.tags,
            &self.content,
        )
        .is_ok_and(|expected| expected == self.id)
    }
}

/// Request body of `POST /api/v1/federation/peers`: administrator-signed peer
/// introduction binding both node identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddPeerRequest {
    /// This node's DID (prevents replaying a peer introduction across nodes).
    pub node: DidNostr,
    /// Remote peer node's DID.
    pub peer: DidNostr,
    /// TLS Nostr relay URL (`wss://...`) shared with the peer.
    pub relay_url: String,
    /// Permitted flow direction(s).
    pub directions: FederationDirection,
    /// Allowed rumor kinds (non-empty, e.g. `[14]`).
    pub allowed_kinds: Vec<u16>,
    /// Idempotency operation ID.
    pub operation_id: OperationId,
}

/// Request body of `POST /api/v1/restore/release`: the administrator's
/// signed decision to release a restored node from its hold, binding this
/// node's identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseHoldRequest {
    /// This node's DID.
    pub node: DidNostr,
    /// Idempotency operation ID.
    pub operation_id: OperationId,
}

/// Answer to `POST /api/v1/restore/release`, stored against the operation
/// ID: a resend of the request returns it unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseHoldResponse {
    /// Always `true`: the hold is released.
    pub released: bool,
    /// The sequence number of the `node.restore_released` audit record.
    pub audit_sequence: u64,
}

/// Request body of `POST /api/v1/federation/peers/{peer}/withdraw`:
/// administrator-signed peer withdrawal binding both node identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawPeerRequest {
    /// This node's DID.
    pub node: DidNostr,
    /// Remote peer node's DID.
    pub peer: DidNostr,
    /// Idempotency operation ID.
    pub operation_id: OperationId,
}

/// One federation peer entry returned by the administrator API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationPeerView {
    /// Remote peer node DID.
    pub peer: DidNostr,
    /// TLS Nostr relay URL (`wss://...`).
    pub relay_url: String,
    /// Permitted directions.
    pub directions: FederationDirection,
    /// Allowed rumor kinds.
    pub allowed_kinds: Vec<u16>,
    /// Current trust state (`trusted` or `withdrawn`).
    pub state: PeerState,
    /// Last update time (Unix seconds).
    pub updated_at: UnixTime,
}

/// Response body of `GET /api/v1/federation/peers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerList {
    /// Effective `federation.egress_enabled` flag (false when restored & unverified).
    pub egress_enabled: bool,
    /// Known peers (trusted and withdrawn).
    pub peers: Vec<FederationPeerView>,
}

/// Request body of `POST /api/v1/federation/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendFederationMessageRequest {
    /// This node's DID.
    pub node: DidNostr,
    /// Target trusted peer node DID.
    pub peer: DidNostr,
    /// Rumor kind (must be permitted for this peer; typically `14`).
    pub kind: u16,
    /// Inert UTF-8 message payload: at most
    /// [`MAX_FEDERATION_CONTENT_BYTES`] as it sits in the rumor
    /// ([`federation_content_encoded_len`]).
    pub content: String,
    /// Optional local/remote member DID named inside the rumor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_member: Option<DidNostr>,
    /// Idempotency operation ID.
    pub operation_id: OperationId,
}

/// One outbound message in the durable outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxMessageView {
    /// Stable NIP-59 rumor ID (64 lowercase hex).
    pub rumor_id: String,
    /// Target peer node DID.
    pub peer: DidNostr,
    /// Rumor kind.
    pub kind: u16,
    /// Delivery state.
    pub state: OutboxState,
    /// Delivery attempts so far.
    pub attempts: u32,
    /// Whether the relay acknowledged with NIP-20 `OK true`.
    pub relay_ok: bool,
    /// Last delivery error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Queued time.
    pub created_at: UnixTime,
    /// Last state update time.
    pub updated_at: UnixTime,
}

/// One verified inbound message committed to the durable inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxMessageView {
    /// Verified sender node DID (seal signer).
    pub sender: DidNostr,
    /// Local recipient node DID.
    pub recipient: DidNostr,
    /// Stable NIP-59 rumor ID (deduplication key with sender + recipient).
    pub rumor_id: String,
    /// Rumor kind.
    pub kind: u16,
    /// Inert UTF-8 content.
    pub content: String,
    /// Optional member DID named inside the rumor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_member: Option<DidNostr>,
    /// Sender-recorded creation time.
    pub created_at: UnixTime,
    /// Local commit time.
    pub received_at: UnixTime,
}

/// Response body of `GET /api/v1/federation/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationMessageList {
    /// Outbound messages, newest first.
    pub outbox: Vec<OutboxMessageView>,
    /// Verified inbound messages, newest first.
    pub inbox: Vec<InboxMessageView>,
}

#[cfg(test)]
mod tests {
    use super::{is_valid_relay_url, FederationRumor, OutboxState};

    #[test]
    fn every_outbox_state_is_spelt_the_same_on_the_wire_and_in_storage() {
        for (state, text) in [
            (OutboxState::Queued, "queued"),
            (OutboxState::Published, "published"),
            (OutboxState::Committed, "committed"),
            (OutboxState::Failed, "failed"),
        ] {
            assert_eq!(state.as_str(), text);
            assert_eq!(
                serde_json::to_string(&state).expect("json"),
                format!("\"{text}\"")
            );
        }
    }

    #[test]
    fn relay_url_requires_wss() {
        assert!(is_valid_relay_url("wss://192.0.2.1:7469"), "wss IP:port");
        assert!(is_valid_relay_url("wss://relay.lan:7469/nostr"), "wss path");
        assert!(!is_valid_relay_url("ws://192.0.2.1:7469"), "ws refused");
        assert!(
            !is_valid_relay_url("https://192.0.2.1:7469"),
            "https refused"
        );
        assert!(
            !is_valid_relay_url("wss://user@192.0.2.1:7469"),
            "userinfo refused"
        );
    }

    #[test]
    fn rumor_id_is_deterministic_and_verified() {
        let pubkey = "a".repeat(64);
        let tags = vec![vec!["p".to_owned(), "b".repeat(64)]];
        let id = FederationRumor::compute_id(&pubkey, 1_700_000_000, 14, &tags, "hello")
            .expect("compute id");
        assert_eq!(id.len(), 64, "64 hex chars");
        let rumor = FederationRumor {
            id,
            pubkey,
            created_at: 1_700_000_000,
            kind: 14,
            tags,
            content: "hello".to_owned(),
        };
        assert!(rumor.has_valid_id(), "valid id");
    }
}
