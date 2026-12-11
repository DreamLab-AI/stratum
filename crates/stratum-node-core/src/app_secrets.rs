//! Secrets an installation's jobs may be given (Step 4f, slice 2): the
//! names a manifest declares, the wire types of the three member routes,
//! and the check of the signer's recipient.
//!
//! A secret is one member's credential for a service outside the node. The
//! member encrypts it on their own machine with `age`, to a post-quantum
//! recipient that only the node's signer holds, and sends the ciphertext
//! in an ordinary signed request. This module defines no encryption and no
//! envelope: the value on the wire is an `age` file in base64, and the
//! authenticity of the request is the NIP-98 profile of every other
//! member route. What it does define is the grammar of a secret's name,
//! the bounds, and how a client decides that the recipient it was given
//! is the node's.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::did::DidNostr;
use crate::event::SignedEvent;
use crate::id::{OperationId, UnixTime};

/// The most secrets one manifest may declare.
pub const MAX_MANIFEST_SECRETS: usize = 8;

/// The longest secret name, in bytes.
pub const MAX_SECRET_NAME_LEN: usize = 32;

/// The smallest secret value, in bytes.
pub const MIN_SECRET_VALUE_BYTES: usize = 1;

/// The largest secret value, in bytes. The signer's request bound of 16 KiB
/// is the tighter limit on the wire; the contract (SJ54) records that a
/// value of this size passes it.
pub const MAX_SECRET_VALUE_BYTES: usize = 4096;

/// The longest description a manifest may give a secret, in characters.
pub const MAX_SECRET_DESCRIPTION_CHARS: usize = 200;

/// The kind of the event that signs the secret recipient: an application
/// data event, as every other node-signed purpose.
pub const SECRET_RECIPIENT_KIND: u16 = 30_078;

/// The domain tag of the node's signature over the secret recipient: the
/// event's one tag is `["d", SECRET_RECIPIENT_DOMAIN]`.
pub const SECRET_RECIPIENT_DOMAIN: &str = "stratum/secret-recipient/v1";

/// The prefix every post-quantum `age` recipient string starts with.
const PQ_RECIPIENT_PREFIX: &str = "age1pq1";

/// Whether `name` is a secret name: `[a-z][a-z0-9_]{0,31}`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::is_valid_secret_name;
///
/// assert!(is_valid_secret_name("api_token"));
/// assert!(!is_valid_secret_name("Api"));
/// assert!(!is_valid_secret_name("1st"));
/// assert!(!is_valid_secret_name(""));
/// assert!(!is_valid_secret_name("../x"));
/// assert!(is_valid_secret_name(&"a".repeat(32)));
/// assert!(!is_valid_secret_name(&"a".repeat(33)));
/// ```
pub fn is_valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() <= MAX_SECRET_NAME_LEN
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// One secret an application's manifest declares.
///
/// # Examples
///
/// ```
/// use stratum_node_core::ManifestSecret;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let secret: ManifestSecret =
///     serde_json::from_str(r#"{"name":"api_token","required":true,"description":"the report API"}"#)?;
/// assert!(secret.required);
/// // A secret that is not required says so in its serialised form.
/// let optional: ManifestSecret = serde_json::from_str(r#"{"name":"extra"}"#)?;
/// assert_eq!(serde_json::to_string(&optional)?, r#"{"name":"extra","required":false}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestSecret {
    /// The secret's name, matching [`is_valid_secret_name`].
    pub name: String,
    /// Whether a job without this secret is failed at once with the outcome
    /// `secret_missing`, before it has a lease or a container.
    #[serde(default)]
    pub required: bool,
    /// What the secret is for, shown to the member; at most
    /// [`MAX_SECRET_DESCRIPTION_CHARS`] characters, no control characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Where a secret stands for one installation, as the member sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SecretState {
    /// The signer holds a value.
    Set,
    /// A value was set and the signer no longer holds it: a restore from a
    /// backup, which carries no secret values, or a lost volume. The
    /// member sets it again.
    Missing,
    /// No value is held: never set, or deleted.
    Unset,
}

impl SecretState {
    /// The name on the wire.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::SecretState;
    ///
    /// assert_eq!(SecretState::Missing.as_str(), "missing");
    /// ```
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Missing => "missing",
            Self::Unset => "unset",
        }
    }
}

impl fmt::Display for SecretState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One declared secret of an installation, and whether a value is held.
/// Never a value, and never any part of a ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecretView {
    /// The name.
    pub name: String,
    /// Whether the manifest requires it.
    pub required: bool,
    /// The manifest's description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Where it stands.
    pub state: SecretState,
    /// When the value now held was set, by the node's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_at: Option<UnixTime>,
}

/// The answer to `GET /api/v1/installations/{id}/secrets`: the declared
/// secrets, and the recipient a value is encrypted to with the node's
/// signature over it.
///
/// The client verifies `recipient_event` with [`verify_secret_recipient`]
/// against the node DID the member named out of band (`--node`, as `join`
/// does), never against a DID read from the node, before it encrypts
/// anything, and encrypts to the recipient that function returns, not to
/// `recipient` as stated here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretsResponse {
    /// The installation's secrets, in the manifest's order.
    pub secrets: Vec<SecretView>,
    /// The post-quantum `age` recipient, as the signer states it.
    pub recipient: String,
    /// The node key's signature over that recipient.
    pub recipient_event: SignedEvent,
}

/// The body of `POST /api/v1/installations/{id}/secret`: one value, set or
/// replaced.
///
/// `value_age` is an `age` file, in standard base64 with padding, made to
/// the recipient of [`SecretsResponse`]. The request is signed as every
/// member request is, and the signer verifies that signature itself over
/// these exact bytes, which must hold no carriage return or line feed.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, SetSecretRequest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let request = SetSecretRequest {
///     node,
///     name: "api_token".to_owned(),
///     value_age: "YWdlLWVuY3J5cHRpb24ub3JnL3Yx".to_owned(),
///     operation_id: "k-1".parse()?,
/// };
/// let text = serde_json::to_string(&request)?;
/// assert!(!text.contains('\n') && !text.contains('\r'));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecretRequest {
    /// The node the request is for.
    pub node: DidNostr,
    /// The secret's name, one the manifest declares.
    pub name: String,
    /// The value as an `age` file in base64.
    pub value_age: String,
    /// The member's operation ID.
    pub operation_id: OperationId,
}

/// The body of `POST /api/v1/installations/{id}/secret-delete`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSecretRequest {
    /// The node the request is for.
    pub node: DidNostr,
    /// The secret's name.
    pub name: String,
    /// The member's operation ID.
    pub operation_id: OperationId,
}

/// The answer to a set or a delete: the secret as it now stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretResponse {
    /// The secret after the change.
    pub secret: SecretView,
}

/// Why a recipient the node signed was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum SecretRecipientError {
    /// Another key signed it.
    #[error("the recipient is not signed by this node")]
    WrongSigner,
    /// It is not an application data event with exactly the one
    /// `["d", "stratum/secret-recipient/v1"]` tag.
    #[error("the event is not the node's secret recipient")]
    WrongPurpose,
    /// Its content is not a post-quantum `age` recipient.
    #[error("the recipient is not a post-quantum age recipient")]
    NotPostQuantum,
    /// It was signed more than [`SECRET_RECIPIENT_FRESH_SECS`] from the
    /// verifier's clock, so it may be a captured one.
    #[error("the recipient was signed too long ago or too far ahead to trust")]
    Stale,
}

/// How far, in seconds, a recipient event's `created_at` may be from the
/// verifier's clock: 300, in either direction. The signer signs a fresh
/// event for every request, so a client that is a few minutes out still
/// verifies it, and a recipient captured earlier does not verify for ever.
pub const SECRET_RECIPIENT_FRESH_SECS: u64 = 300;

/// Checks that `event` is the node's signature over a post-quantum `age`
/// recipient and returns the recipient string.
///
/// The event is already signature-checked, as every [`SignedEvent`] is.
/// This needs no key: it compares the author with `node`, which must be
/// the DID the member named out of band. A DID read from the node itself,
/// such as the one in its admission notice, is not a trust root: whoever
/// answers for the node could name their own DID and sign their own
/// recipient.
///
/// `now` is the verifier's clock; the event's `created_at` must be within
/// [`SECRET_RECIPIENT_FRESH_SECS`] of it.
///
/// # Errors
///
/// [`SecretRecipientError::WrongSigner`] when another key signed it,
/// [`SecretRecipientError::WrongPurpose`] unless its kind is
/// [`SECRET_RECIPIENT_KIND`] and its tags are exactly
/// `["d", SECRET_RECIPIENT_DOMAIN]`, and
/// [`SecretRecipientError::NotPostQuantum`] unless its content is an
/// `age1pq1…` string with no whitespace, and
/// [`SecretRecipientError::Stale`] when it was signed more than
/// [`SECRET_RECIPIENT_FRESH_SECS`] from `now`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{
///     verify_secret_recipient, NostrSecretKey, SecretRecipientError, UnixTime, UnsignedEvent,
///     SECRET_RECIPIENT_DOMAIN, SECRET_RECIPIENT_KIND,
/// };
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = NostrSecretKey::from_hex(&"07".repeat(32))?;
/// let other = NostrSecretKey::from_hex(&"08".repeat(32))?;
/// let unsigned = UnsignedEvent::new(SECRET_RECIPIENT_KIND, UnixTime::from_secs(1_700_000_000))
///     .with_tag(["d", SECRET_RECIPIENT_DOMAIN])
///     .with_content("age1pq1qqqq");
/// let signed = node.sign_event(&unsigned, &[0; 32])?;
/// let now = UnixTime::from_secs(1_700_000_100);
/// assert_eq!(verify_secret_recipient(&signed, &node.public(), now)?, "age1pq1qqqq");
/// assert_eq!(
///     verify_secret_recipient(&signed, &other.public(), now),
///     Err(SecretRecipientError::WrongSigner)
/// );
/// assert_eq!(
///     verify_secret_recipient(&signed, &node.public(), UnixTime::from_secs(1_700_000_301)),
///     Err(SecretRecipientError::Stale)
/// );
/// # Ok(())
/// # }
/// ```
pub fn verify_secret_recipient<'e>(
    event: &'e SignedEvent,
    node: &DidNostr,
    now: UnixTime,
) -> Result<&'e str, SecretRecipientError> {
    if event.author() != *node {
        return Err(SecretRecipientError::WrongSigner);
    }
    let tags_ok = matches!(
        event.tags(),
        [tag] if tag.len() == 2 && tag[0] == "d" && tag[1] == SECRET_RECIPIENT_DOMAIN
    );
    if event.kind() != SECRET_RECIPIENT_KIND || !tags_ok {
        return Err(SecretRecipientError::WrongPurpose);
    }
    let content = event.content();
    if !content.starts_with(PQ_RECIPIENT_PREFIX) || content.chars().any(char::is_whitespace) {
        return Err(SecretRecipientError::NotPostQuantum);
    }
    if event.created_at().abs_diff(now) > SECRET_RECIPIENT_FRESH_SECS {
        return Err(SecretRecipientError::Stale);
    }
    Ok(content)
}
