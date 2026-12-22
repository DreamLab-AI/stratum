//! Wire types of the two signer sockets, shared by the signer and its clients.
//!
//! Both sockets speak HTTP/1.1 with JSON bodies, one request per connection.
//! Every error answer is `{"error":{"code","message"}}`; a
//! [`STALE_REVISION`](codes::STALE_REVISION) answer adds the key's current
//! `rev` and `state` beside `error`. Public keys travel as 64 lower-case hex
//! digits, never as `did:nostr:` text, except inside the node-purpose
//! manifests, which keep the form the controller's manifests already use.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use stratum_node_core::{
    DidNostr, EventId, FederationRumor, Revision, Sha256Digest, SignedEvent, UnixTime,
};

/// The file name of the administration socket in the `signer-admin` volume.
pub const ADMIN_SOCKET_NAME: &str = "signer-admin.sock";

/// The file name of the application socket in the `signer-app` volume.
pub const APP_SOCKET_NAME: &str = "signer-app.sock";

/// The error codes the signer sends, each with its HTTP status.
///
/// A code is the `error.code` member of an error answer. The statuses are
/// fixed: a client may match on the code alone.
pub mod codes {
    /// 404: no route has this method and path on this socket.
    pub const NOT_FOUND: &str = "not_found";
    /// 400: the request breaks the HTTP grammar or its body is not the
    /// route's JSON shape.
    pub const BAD_REQUEST: &str = "bad_request";
    /// 413: the request head and body exceed 16 KiB.
    pub const PAYLOAD_TOO_LARGE: &str = "payload_too_large";
    /// 408: the request did not arrive within 5 s.
    pub const REQUEST_TIMEOUT: &str = "request_timeout";
    /// 503: the socket already serves its maximum number of connections.
    pub const BUSY: &str = "busy";
    /// 404: no application key with this public key exists (the node key is
    /// not an application key).
    pub const UNKNOWN_KEY: &str = "unknown_key";
    /// 409: the request's key revision is at or below the key's, for another
    /// state; the answer carries the current `rev` and `state`.
    pub const STALE_REVISION: &str = "stale_revision";
    /// 409: a key for this installation exists with other attributes.
    pub const INSTALLATION_CONFLICT: &str = "installation_conflict";
    /// 409: the keystore holds the most application keys it may.
    pub const TOO_MANY_KEYS: &str = "too_many_keys";
    /// 409: the key has the most open windows it may.
    pub const TOO_MANY_WINDOWS: &str = "too_many_windows";
    /// 409: a window cannot be opened on a disabled key.
    pub const KEY_NOT_ENABLED: &str = "key_not_enabled";
    /// 400: a window's `until` is not in the future or is too far ahead.
    pub const BAD_WINDOW: &str = "bad_window";
    /// 403: the key is disabled, destroyed, unknown or the node key.
    pub const KEY_DISABLED: &str = "key_disabled";
    /// 403: no window is open for this key and lease.
    pub const NO_WINDOW: &str = "no_window";
    /// 403: the URL is not the key's origin followed by a non-ACL path in its
    /// owner's pod.
    pub const OUTSIDE_POD: &str = "outside_pod";
    /// 400: `payload_sha256` is malformed, present on `GET`, `HEAD` or
    /// `DELETE`, or absent on `PUT`.
    pub const PAYLOAD_RULE: &str = "payload_rule";
    /// 400: the method is not `GET`, `HEAD`, `PUT` or `DELETE`.
    pub const BAD_METHOD: &str = "bad_method";
    /// 400: a node-purpose content does not match its purpose's schema.
    pub const CONTENT_SCHEMA: &str = "content_schema";
    /// 400: a restore challenge is not 16 to 256 bytes of lower-case hex.
    pub const BAD_CHALLENGE: &str = "bad_challenge";
    /// 409: no export recipient is configured.
    pub const NO_RECIPIENTS: &str = "no_recipients";
    /// 400: a secret is refused: the name is outside the grammar, the
    /// request is not the owner's signed request for this installation, the
    /// value is not an `age` file for the signer's recipient of 1 to 4,096
    /// bytes, or the bytes hold a line break. The message never says which.
    pub const SECRET_INVALID: &str = "secret_invalid";
    /// 409: a request signed no later than the one stored for the name.
    pub const SECRET_STALE: &str = "secret_stale";
    /// 409: this lease has already been given this secret.
    pub const SECRET_RELEASED: &str = "secret_released";
    /// 404: no secret of this name is held for the key.
    pub const NO_SECRET: &str = "no_secret";
    /// 503: the signer was started without a secrets directory.
    pub const SECRETS_UNAVAILABLE: &str = "secrets_unavailable";
    /// 500: the signer failed; the message never names a secret.
    pub const INTERNAL: &str = "internal";
}

/// Serde for a public key as 64 lower-case hex digits.
pub(crate) mod hex_pk {
    use serde::{Deserialize, Deserializer, Serializer};
    use stratum_node_core::DidNostr;

    pub(crate) fn serialize<S: Serializer>(pk: &DidNostr, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&pk.to_hex())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DidNostr, D::Error> {
        let text = String::deserialize(d)?;
        DidNostr::from_hex(&text).map_err(serde::de::Error::custom)
    }
}

/// An identifier written as 32 lower-case hex digits (16 bytes).
macro_rules! hex16_type {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; 16]);

        impl $name {
            /// Wraps raw bytes.
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// Returns the raw bytes.
            pub const fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }

            /// Returns the 32 lower-case hex digits.
            pub fn to_hex(&self) -> String {
                hex::encode(self.0)
            }
        }

        impl FromStr for $name {
            type Err = ParseHexIdError;

            /// Parses exactly 32 lower-case hex digits.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                decode_hex16(text).map(Self).ok_or(ParseHexIdError { what: $what })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_hex())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.to_hex())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(&self.to_hex())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = String::deserialize(d)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

hex16_type!(
    /// The identifier of one lease, as the controller names it: 32
    /// lower-case hex digits.
    LeaseId,
    "lease"
);

hex16_type!(
    /// The identifier of one signer process: 16 random bytes drawn at
    /// start, so a restart is visible to every caller.
    BootId,
    "boot identifier"
);

fn decode_hex16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; 16];
    hex::decode_to_slice(text, &mut out).ok()?;
    Some(out)
}

/// The text is not 32 lower-case hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{what} must be 32 lower-case hex digits")]
pub struct ParseHexIdError {
    what: &'static str,
}

/// The state of an application key as the signer reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum KeyState {
    /// The key may sign within a window.
    Enabled,
    /// The key signs no request; restore challenges are still answered.
    Disabled,
    /// The key's record is gone.
    Destroyed,
}

impl KeyState {
    /// Returns the wire text: `enabled`, `disabled` or `destroyed`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Destroyed => "destroyed",
        }
    }
}

impl fmt::Display for KeyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `POST /v1/keys` on the administration socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKeyRequest {
    /// The installation the key belongs to: 1 to 64 of `a-z`, `0-9`, `-`.
    pub installation: String,
    /// The member who owns the installation.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's membership generation.
    pub generation: u64,
    /// The canonical origin the key may sign for: `http://` or `https://`, a
    /// lower-case host and an optional port, nothing after.
    pub origin: String,
}

/// The answer to `POST /v1/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateKeyResponse {
    /// The new key's public key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// The key's revision: 1 for a new key.
    pub rev: u64,
    /// The signer's boot identifier.
    pub boot: BootId,
}

/// The body of `POST /v1/keys/{pk}/enable`, `/disable` and `/destroy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionRequest {
    /// The key revision this change is made at.
    pub rev: u64,
}

/// The answer to an enable, disable or destroy, sent after the state is
/// synced to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyStateResponse {
    /// The key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// Its state now.
    pub state: KeyState,
    /// Its revision now.
    pub rev: u64,
    /// The signer's boot identifier.
    pub boot: BootId,
}

/// The extra members of a `stale_revision` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleRevision {
    /// The key's current revision.
    pub rev: u64,
    /// The key's current state.
    pub state: KeyState,
}

/// `POST /v1/keys/{pk}/window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenWindowRequest {
    /// The lease the window is for.
    pub lease: LeaseId,
    /// When the window closes by itself, in Unix seconds by the signer's
    /// clock: in the future, and at most a day ahead.
    pub until: u64,
}

/// The answer to a window open or close.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootResponse {
    /// The signer's boot identifier.
    pub boot: BootId,
}

/// One application key in `GET /v1/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyListEntry {
    /// The key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// Its installation.
    pub installation: String,
    /// Its owner.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation it was made in.
    pub generation: u64,
    /// The origin it may sign for.
    pub origin: String,
    /// Its state.
    pub state: KeyState,
    /// Its revision.
    pub rev: u64,
    /// How many unexpired windows it has.
    pub windows: u32,
}

/// The answer to `GET /v1/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyListResponse {
    /// The signer's boot identifier.
    pub boot: BootId,
    /// The node key's public key. Not in the contract's shape; added so
    /// readiness can name the node from this one route.
    #[serde(with = "hex_pk")]
    pub node: DidNostr,
    /// Every application key, ordered by public key.
    pub keys: Vec<KeyListEntry>,
    /// The names of files in the keystore that are not usable keys.
    pub damaged: Vec<String>,
}

/// One file entry of a [`BackupManifest`] or [`ArchiveManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    /// The file name inside the backup or archive directory.
    pub name: String,
    /// Lower-case hex SHA-256 of the file content.
    pub sha256: Sha256Digest,
    /// Size in bytes.
    pub size: u64,
}

/// The entry and byte counts of a pod archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodArchiveFacts {
    /// Directories and regular files in the archive.
    pub entries: u64,
    /// Total bytes of the regular files.
    pub bytes: u64,
}

/// The content schema of purpose `backup_manifest`: the backup manifest
/// Steps 1 to 3a define, field for field and in the same order, so the
/// signed content is the bytes the controller's own manifest serialises to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    /// The backup format name.
    pub format: String,
    /// The backup format version.
    pub format_version: u32,
    /// The node the backup belongs to; must be the signer's node key.
    pub node_did: DidNostr,
    /// When the backup was made.
    pub created_at: UnixTime,
    /// The head configuration revision inside the snapshot.
    pub config_revision: Revision,
    /// The snapshot's audit tail, as `<seq>:<hex>`.
    pub audit_checkpoint: String,
    /// The other files with their hashes and sizes.
    pub files: Vec<ManifestFile>,
    /// With a pod archive only (format 2, and format 3 on a node with
    /// pods): the pod archive's counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_archive: Option<PodArchiveFacts>,
    /// The public values of the recipients the keystore export in the
    /// backup is encrypted to, as [`ExportResponse::recipients`] names them
    /// (contract: "the answer names the recipients' public values so the
    /// backup manifest records them"). Empty, and then not serialised, in
    /// manifests written before Step 3b, so their signed content is
    /// unchanged. Covered by the manifest's signature like every other
    /// field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keystore_recipients: Vec<String>,
}

/// The content schema of purpose `archive_manifest`: the member archive
/// manifest Step 3a defines, field for field and in the same order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveManifest {
    /// The archive format name.
    pub format: String,
    /// The archive format version.
    pub format_version: u32,
    /// The node that took the archive; must be the signer's node key.
    pub node_did: DidNostr,
    /// The member whose pod data it holds.
    pub member: DidNostr,
    /// The member's generation when it was taken.
    pub generation: u64,
    /// The suspension number it was taken in.
    pub suspension: u64,
    /// When it was taken.
    pub created_at: UnixTime,
    /// Directories and regular files in the archive.
    pub entries: u64,
    /// Total bytes of the regular files, unpacked.
    pub bytes: u64,
    /// The encrypted file's name, SHA-256 and size.
    pub archive: ManifestFile,
}

/// The content schema of purpose `audit_checkpoint`: the position the
/// node's audit log had reached at `created_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditCheckpoint {
    /// The checkpoint format name.
    pub format: String,
    /// The checkpoint format version.
    pub format_version: u32,
    /// The node whose log it is; must be the signer's node key.
    pub node_did: DidNostr,
    /// When the position was read.
    pub created_at: UnixTime,
    /// The log's tail, as `<seq>:<hex>`.
    pub checkpoint: String,
    /// Its place in the order the node wrote its checkpoints in, from 1. The
    /// clock can be set back; this only grows.
    pub number: u64,
    /// The event id of the checkpoint the node wrote before this one, or
    /// `None` for its first.
    pub previous: Option<EventId>,
}

/// The content schema of purpose `restore_proof`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreProofContent {
    /// The challenge, 16 to 256 bytes as lower-case hex.
    pub challenge: String,
}

/// `POST /v1/node/sign`: a purpose and its content. The caller supplies no
/// kind and no tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "purpose", content = "content", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub enum NodeSignRequest {
    /// Sign a backup manifest.
    BackupManifest(BackupManifest),
    /// Answer a restore challenge with the node key.
    RestoreProof(RestoreProofContent),
    /// Sign a member archive manifest.
    ArchiveManifest(ArchiveManifest),
    /// Sign the position the audit log has reached.
    AuditCheckpoint(AuditCheckpoint),
    /// Sign the post-quantum recipient secrets are encrypted to. The
    /// signer builds the content from its own identity; the caller sends
    /// nothing but the purpose.
    SecretRecipient,
}

/// Whose key answers a `POST /v1/challenge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChallengeKey {
    /// The node key, written `"node"`.
    Node,
    /// An application key, written as its hex public key.
    App(DidNostr),
}

impl Serialize for ChallengeKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Node => s.serialize_str("node"),
            Self::App(pk) => s.serialize_str(&pk.to_hex()),
        }
    }
}

impl<'de> Deserialize<'de> for ChallengeKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        if text == "node" {
            return Ok(Self::Node);
        }
        DidNostr::from_hex(&text)
            .map(Self::App)
            .map_err(serde::de::Error::custom)
    }
}

/// `POST /v1/challenge`: a restore-proof challenge for one key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    /// The key that answers.
    pub pk: ChallengeKey,
    /// The challenge, 16 to 256 bytes as lower-case hex.
    pub challenge: String,
}

/// `POST /v1/export`: an empty object. Any member, `recipients` included,
/// is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {}

/// One application key named in an export answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedKey {
    /// The key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// Its installation.
    pub installation: String,
    /// Its owner.
    #[serde(with = "hex_pk")]
    pub owner: DidNostr,
    /// The owner's generation it was made in.
    pub generation: u64,
    /// The origin it may sign for.
    pub origin: String,
    /// Its state in the export.
    pub state: KeyState,
    /// Its revision in the export.
    pub rev: u64,
}

/// The answer to `POST /v1/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportResponse {
    /// The `age` ciphertext of the whole keystore, standard base64 with
    /// padding.
    pub ciphertext: String,
    /// The post-quantum recipients it is encrypted to, from the signer's
    /// own configuration.
    pub recipients: Vec<String>,
    /// The node key in the export.
    #[serde(with = "hex_pk")]
    pub node: DidNostr,
    /// Every application key in the export, ordered by public key.
    pub keys: Vec<ExportedKey>,
}

/// `POST /v1/nip98` on the application socket.
///
/// `payload_sha256` is absent or a string: an explicit `null` is refused
/// when the body is read, never taken as absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "Nip98Wire")]
pub struct Nip98Request {
    /// The application key to sign as.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// The lease the request is made under.
    pub lease: LeaseId,
    /// `GET`, `HEAD`, `PUT` or `DELETE`.
    pub method: String,
    /// The canonical URL: the key's origin followed by a pod path.
    pub url: String,
    /// Lower-case hex SHA-256 of the body, present exactly when the request
    /// has a body (always for `PUT`, never otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_sha256: Option<String>,
}

/// `POST /v1/nip98` as read, keeping an explicit `null` apart from an
/// absent member.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Nip98Wire {
    #[serde(with = "hex_pk")]
    pk: DidNostr,
    lease: LeaseId,
    method: String,
    url: String,
    #[serde(default, deserialize_with = "present")]
    payload_sha256: PayloadMember,
}

/// The `payload_sha256` member as read.
#[derive(Default)]
enum PayloadMember {
    /// The member is not there.
    #[default]
    Absent,
    /// The member is `null`.
    Null,
    /// The member is a string.
    Hash(String),
}

/// Reads a member that is present: `null` or a string.
fn present<'de, D>(deserializer: D) -> Result<PayloadMember, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?
        .map_or(PayloadMember::Null, PayloadMember::Hash))
}

/// `payload_sha256` was `null`: it must be absent or a hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("payload_sha256 is null; it must be absent or a hash")]
pub(crate) struct NullPayload;

impl TryFrom<Nip98Wire> for Nip98Request {
    type Error = NullPayload;

    fn try_from(wire: Nip98Wire) -> Result<Self, NullPayload> {
        let payload_sha256 = match wire.payload_sha256 {
            PayloadMember::Absent => None,
            PayloadMember::Null => return Err(NullPayload),
            PayloadMember::Hash(hash) => Some(hash),
        };
        Ok(Self {
            pk: wire.pk,
            lease: wire.lease,
            method: wire.method,
            url: wire.url,
            payload_sha256,
        })
    }
}

/// The answer to `POST /v1/nip98`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nip98Response {
    /// The `Authorization` header value, `Nostr <base64 of the event>`.
    pub authorization: String,
}

/// Request body of `POST /v1/federation/wrap`: seals and gift-wraps a rumor
/// with the node key for `peer` (NIP-59 kind `1059` → kind `13` seal → rumor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationWrapRequest {
    /// Recipient peer node public key (64 lower-case hex).
    #[serde(with = "hex_pk")]
    pub peer: DidNostr,
    /// Rumor kind (e.g. `14`).
    pub kind: u16,
    /// Rumor tags.
    pub tags: Vec<Vec<String>>,
    /// Inert UTF-8 rumor content: 1 to 4,096 bytes as it sits in the
    /// rumor, escaped (`stratum_node_core::federation_content_encoded_len`).
    pub content: String,
    /// Rumor creation timestamp (whole Unix seconds).
    pub created_at: UnixTime,
}

/// Response body of `POST /v1/federation/wrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationWrapResponse {
    /// Stable canonical NIP-01 ID of the inner rumor (64 lower-case hex).
    pub rumor_id: String,
    /// Signed kind `1059` gift-wrap event ready for relay publication.
    pub wrap: SignedEvent,
}

/// Request body of `POST /v1/federation/unwrap`: unwraps and verifies an
/// inbound kind `1059` gift-wrap addressed to this node key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationUnwrapRequest {
    /// Signed kind `1059` gift-wrap event received from a relay.
    pub wrap: SignedEvent,
}

/// Response body of `POST /v1/federation/unwrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationUnwrapResponse {
    /// Verified sender node identity (the kind `13` seal's signer).
    #[serde(with = "hex_pk")]
    pub sender: DidNostr,
    /// Verified inner rumor (`rumor.pubkey == sender.to_hex()` and valid ID).
    pub rumor: FederationRumor,
}

/// The `error` member of an error answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    /// One of the [`codes`].
    pub code: String,
    /// A fixed, human-readable message that never names a secret.
    pub message: String,
}

/// An error answer: `{"error":{...}}`, with `rev` and `state` for
/// `stale_revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// The code and message.
    pub error: ErrorDetail,
    /// The key's current revision, for `stale_revision` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    /// The key's current state, for `stale_revision` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<KeyState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_sign_request_refuses_unknown_members_and_purposes() {
        let ok = r#"{"purpose":"restore_proof","content":{"challenge":"00"}}"#;
        assert!(
            serde_json::from_str::<NodeSignRequest>(ok).is_ok(),
            "valid shape"
        );
        for bad in [
            r#"{"purpose":"restore_proof","content":{"challenge":"00"},"kind":1}"#,
            r#"{"purpose":"restore_proof","content":{"challenge":"00","tags":[]}}"#,
            r#"{"purpose":"nip98","content":{}}"#,
            r#"{"purpose":"backup_manifest","content":{"format":"x"}}"#,
        ] {
            assert!(
                serde_json::from_str::<NodeSignRequest>(bad).is_err(),
                "refused: {bad}"
            );
        }
    }

    #[test]
    fn export_request_refuses_recipients() {
        assert!(serde_json::from_str::<ExportRequest>("{}").is_ok(), "empty");
        assert!(
            serde_json::from_str::<ExportRequest>(r#"{"recipients":["age1pq1x"]}"#).is_err(),
            "a caller-chosen recipient is refused"
        );
    }

    /// S16: `"payload_sha256": null` is not read as absent.
    #[test]
    fn nip98_payload_null_is_not_absent() {
        let pk = "ab".repeat(32);
        let lease = "01".repeat(16);
        let base = format!(r#""pk":"{pk}","lease":"{lease}","method":"GET","url":"u""#);
        let absent: Nip98Request =
            serde_json::from_str(&format!("{{{base}}}")).expect("absent is valid");
        assert_eq!(absent.payload_sha256, None, "absent");
        let null = format!(r#"{{{base},"payload_sha256":null}}"#);
        assert!(
            serde_json::from_str::<Nip98Request>(&null).is_err(),
            "null is refused"
        );
        let wire: Nip98Wire = serde_json::from_str(&null).expect("the wire shape reads null");
        assert_eq!(Nip98Request::try_from(wire), Err(NullPayload), "kept apart");
        assert!(
            serde_json::from_str::<Nip98Request>(&format!(r#"{{{base},"x":1}}"#)).is_err(),
            "unknown members are still refused"
        );
    }

    #[test]
    fn lease_id_is_32_lower_hex() {
        assert!(
            "0123456789abcdef0123456789abcdef"
                .parse::<LeaseId>()
                .is_ok(),
            "valid"
        );
        for bad in [
            "",
            "0123456789ABCDEF0123456789abcdef",
            "0123",
            &"a".repeat(33),
        ] {
            assert!(bad.parse::<LeaseId>().is_err(), "refused: {bad}");
        }
    }
}

/// `POST /v1/secrets` on the administration socket: the member's signed
/// request, as the controller received it.
///
/// The signer builds the URL it expects from its own record of the
/// installation; the controller states only the installation, so the
/// controller cannot point the signature at another route. `body` is the
/// request's exact body, a JSON text without a line break, carried as a
/// JSON string so that its bytes are preserved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecretWire {
    /// The installation the member addressed.
    pub installation: String,
    /// The request's `Authorization` header.
    pub authorization: String,
    /// The request's body, byte for byte.
    pub body: String,
}

/// The answer to `POST /v1/secrets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecretAnswer {
    /// The key the secret is held for.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// The secret's name.
    pub name: String,
    /// The event identifier of the request that is stored.
    pub event_id: String,
    /// That request's `created_at`.
    pub created_at: u64,
    /// `true` when a record was written, `false` when the request stored
    /// was sent again.
    pub written: bool,
}

/// One record in `GET /v1/secrets`: never a value, never a ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretListEntry {
    /// The key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// The secret's name.
    pub name: String,
    /// The event identifier of the stored request.
    pub event_id: String,
    /// That request's `created_at`.
    pub created_at: u64,
}

/// The answer to `GET /v1/secrets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretListResponse {
    /// Every record, ordered by key and name.
    pub secrets: Vec<SecretListEntry>,
}

/// The answer to `DELETE /v1/secrets/{pk}/{name}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSecretAnswer {
    /// Whether a record was there.
    pub deleted: bool,
}

/// `POST /v1/secret` on the application socket: one secret for one lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSecretRequest {
    /// The application key.
    #[serde(with = "hex_pk")]
    pub pk: DidNostr,
    /// The lease the value is released to.
    pub lease: LeaseId,
    /// The secret's name.
    pub name: String,
}

/// The answer to `POST /v1/secret`: the value, in standard base64.
///
/// The text is cleared when the answer is dropped.
#[derive(Serialize, Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSecretResponse {
    /// The value, base64 with padding.
    pub value: String,
}

impl std::fmt::Debug for ReleaseSecretResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReleaseSecretResponse(<redacted>)")
    }
}
