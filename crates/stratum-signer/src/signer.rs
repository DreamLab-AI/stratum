//! The node signer and its purpose-specific operations.

use std::fmt;
use std::path::Path;

use stratum_node_core::{DidNostr, SignedEvent, UnixTime, UnsignedEvent};
use zeroize::Zeroizing;

use crate::backup::{self, ExportError, PqRecipient};
use crate::keystore::{self, Created, KeyMaterial, KeystoreError, StateDir};

/// The NIP-78 application-specific data kind every signed purpose uses.
pub const APP_DATA_KIND: u16 = 30_078;

/// The `d` tag value that marks a signed backup manifest.
pub const BACKUP_MANIFEST_DOMAIN: &str = "stratum/backup-manifest/v1";

/// The `d` tag value that marks a signed member archive manifest.
pub const ARCHIVE_MANIFEST_DOMAIN: &str = "stratum/archive-manifest/v1";

/// The `d` tag value that marks a signed position of the audit log.
pub const AUDIT_CHECKPOINT_DOMAIN: &str = "stratum/audit-checkpoint/v1";

/// The `d` tag value that marks a restore proof.
pub const RESTORE_PROOF_DOMAIN: &str = "stratum/restore-proof/v1";

/// The fewest challenge bytes a restore proof accepts. Shorter challenges
/// would let a proof be guessed or reused.
pub const MIN_CHALLENGE_LEN: usize = 16;

/// The most challenge bytes a restore proof accepts.
pub const MAX_CHALLENGE_LEN: usize = 256;

/// The tag name that carries the hex challenge in a restore proof.
const CHALLENGE_TAG: &str = "challenge";

/// How many times signing draws fresh auxiliary randomness when the derived
/// BIP-340 nonce is zero, which has negligible probability.
const MAX_SIGN_ATTEMPTS: usize = 2;

/// The node's signing key, loaded from its keystore.
///
/// A `NodeSigner` signs only through named operations, each of which fixes
/// the event kind and a domain tag, so a signature made for one purpose never
/// verifies as another. It cannot be cloned or serialised, its `Debug`
/// output shows only the node DID, and the key is zeroised on drop.
///
/// ```compile_fail
/// fn needs_clone<T: Clone>() {}
/// needs_clone::<stratum_signer::NodeSigner>();
/// ```
pub struct NodeSigner {
    material: KeyMaterial,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<NodeSigner>();
};

impl NodeSigner {
    /// Opens the keystore in `state_dir`, creating a fresh key if none exists.
    ///
    /// Use this only on a volume with no recorded node DID. When several
    /// processes or threads race on an empty directory, exactly one key is
    /// written and every caller returns it. The returned key is durable on
    /// disk, so its DID may be recorded. After an error, record nothing: a
    /// key may have been written, and the next call adopts it.
    ///
    /// # Errors
    ///
    /// Returns a `StateDir…` [`KeystoreError`] when `state_dir` is a symlink,
    /// not a directory, owned by another user or writable by group or
    /// others (nothing is created then); [`KeystoreError::Symlink`],
    /// [`KeystoreError::NotRegularFile`], [`KeystoreError::WrongOwner`],
    /// [`KeystoreError::InsecureMode`] or [`KeystoreError::Format`] when the
    /// existing file is unusable; [`KeystoreError::UnexpectedMode`] or
    /// [`KeystoreError::ReplacedDuringCreate`] when a new file could not be
    /// installed safely; [`KeystoreError::Randomness`] when the random
    /// source fails; and [`KeystoreError::Io`] for other filesystem
    /// failures, including a missing directory.
    pub fn create_or_load(state_dir: &Path) -> Result<Self, KeystoreError> {
        let state = StateDir::open(state_dir)?;
        if let Some(material) = keystore::read(&state)? {
            return Ok(Self { material });
        }
        let material = KeyMaterial::generate()?;
        match keystore::create_exclusive(&state, &material)? {
            Created::Written => Ok(Self { material }),
            Created::AlreadyExists => keystore::read(&state)?
                .map(|material| Self { material })
                .ok_or(KeystoreError::Missing),
        }
    }

    /// Opens the keystore in `state_dir` and requires it to hold the key for
    /// `expected`.
    ///
    /// Use this whenever the node DID is already recorded. It never creates
    /// or modifies a file; it does sync the file and directory it reads.
    ///
    /// # Errors
    ///
    /// Returns [`KeystoreError::Missing`] when there is no keystore,
    /// [`KeystoreError::KeyMismatch`] when it holds another key, and the
    /// directory and file errors as for
    /// [`create_or_load`](Self::create_or_load).
    pub fn load_expecting(state_dir: &Path, expected: &DidNostr) -> Result<Self, KeystoreError> {
        let state = StateDir::open(state_dir)?;
        let material = keystore::read(&state)?.ok_or(KeystoreError::Missing)?;
        let found = material.did();
        if found != *expected {
            return Err(KeystoreError::KeyMismatch {
                expected: *expected,
                found,
            });
        }
        Ok(Self { material })
    }

    pub(crate) fn from_material(material: KeyMaterial) -> Self {
        Self { material }
    }

    /// Returns the node's `did:nostr` principal.
    pub fn node_did(&self) -> DidNostr {
        self.material.did()
    }

    /// Signs a backup manifest.
    ///
    /// The result is a kind [`APP_DATA_KIND`] event whose only tag is
    /// `["d", BACKUP_MANIFEST_DOMAIN]` and whose content is `manifest_json`
    /// unchanged. Check it with [`verify_backup_manifest`].
    ///
    /// # Errors
    ///
    /// Returns [`SignError::Event`] when the manifest holds a control
    /// character NIP-01 cannot carry, and [`SignError::Randomness`] when
    /// the random source fails.
    pub fn sign_backup_manifest(
        &self,
        manifest_json: &str,
        created_at: UnixTime,
    ) -> Result<SignedEvent, SignError> {
        let event = UnsignedEvent::new(APP_DATA_KIND, created_at)
            .with_tag(["d", BACKUP_MANIFEST_DOMAIN])
            .with_content(manifest_json);
        self.sign(&event)
    }

    /// Signs a member archive manifest: the administrator's copy of one
    /// member's pod data.
    ///
    /// The result is a kind [`APP_DATA_KIND`] event whose only tag is
    /// `["d", ARCHIVE_MANIFEST_DOMAIN]` and whose content is
    /// `manifest_json` unchanged. Check it with [`verify_archive_manifest`];
    /// it never verifies as a backup manifest, so an archive cannot be
    /// restored as a backup.
    ///
    /// # Errors
    ///
    /// Returns [`SignError::Event`] when the manifest holds a control
    /// character NIP-01 cannot carry, and [`SignError::Randomness`] when
    /// the random source fails.
    pub fn sign_archive_manifest(
        &self,
        manifest_json: &str,
        created_at: UnixTime,
    ) -> Result<SignedEvent, SignError> {
        let event = UnsignedEvent::new(APP_DATA_KIND, created_at)
            .with_tag(["d", ARCHIVE_MANIFEST_DOMAIN])
            .with_content(manifest_json);
        self.sign(&event)
    }

    /// Answers a restore challenge, proving this process holds the node key.
    ///
    /// The result is a kind [`APP_DATA_KIND`] event with exactly the tags
    /// `["d", RESTORE_PROOF_DOMAIN]` and `["challenge", <lowercase hex>]`
    /// and empty content. Check it with [`verify_restore_proof`].
    ///
    /// # Errors
    ///
    /// Returns [`SignError::ChallengeLength`] unless the challenge is
    /// between [`MIN_CHALLENGE_LEN`] and [`MAX_CHALLENGE_LEN`] bytes, and
    /// [`SignError::Randomness`] when the random source fails.
    pub fn sign_restore_proof(
        &self,
        challenge: &[u8],
        created_at: UnixTime,
    ) -> Result<SignedEvent, SignError> {
        check_challenge_len(challenge.len()).map_err(SignError::ChallengeLength)?;
        let event = UnsignedEvent::new(APP_DATA_KIND, created_at)
            .with_tag(["d", RESTORE_PROOF_DOMAIN])
            .with_tag([CHALLENGE_TAG.to_owned(), hex::encode(challenge)]);
        self.sign(&event)
    }

    /// Encrypts the keystore to one or more post-quantum `age` recipients.
    ///
    /// The plaintext is the keystore file content, so
    /// [`import_encrypted`](crate::import_encrypted) restores it. The output
    /// is a binary `age` file whose header holds one `mlkem768x25519`
    /// stanza per recipient and nothing else.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::NoRecipients`] for an empty list and
    /// [`ExportError::TooManyRecipients`] for more than
    /// [`MAX_BACKUP_RECIPIENTS`](crate::MAX_BACKUP_RECIPIENTS), in which
    /// cases nothing is encrypted, and [`ExportError::Encryption`] if `age`
    /// fails.
    pub fn export_encrypted(&self, recipients: &[PqRecipient]) -> Result<Vec<u8>, ExportError> {
        backup::encrypt(&self.material.encode(), recipients)
    }

    fn sign(&self, event: &UnsignedEvent) -> Result<SignedEvent, SignError> {
        let mut last = stratum_node_core::SignError::ZeroNonce;
        for _ in 0..MAX_SIGN_ATTEMPTS {
            let mut aux = Zeroizing::new([0u8; 32]);
            getrandom::fill(aux.as_mut_slice()).map_err(|_| SignError::Randomness)?;
            match self.material.key().sign_event(event, &aux) {
                Ok(signed) => return Ok(signed),
                Err(stratum_node_core::SignError::ZeroNonce) => {
                    last = stratum_node_core::SignError::ZeroNonce;
                }
                Err(other) => return Err(SignError::Event(other)),
            }
        }
        Err(SignError::Event(last))
    }
}

impl fmt::Debug for NodeSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeSigner")
            .field("node_did", &self.node_did())
            .finish_non_exhaustive()
    }
}

fn check_challenge_len(len: usize) -> Result<(), usize> {
    if (MIN_CHALLENGE_LEN..=MAX_CHALLENGE_LEN).contains(&len) {
        Ok(())
    } else {
        Err(len)
    }
}

/// Checks that `event` is a backup manifest signed by `expected` and returns
/// the manifest JSON.
///
/// The event must already be signature-checked, which every [`SignedEvent`]
/// is. This needs no key, so a command-line client can run it.
///
/// # Errors
///
/// Returns [`VerifyEventError::WrongSigner`] when another key signed it,
/// [`VerifyEventError::WrongKind`] for a kind other than [`APP_DATA_KIND`],
/// and [`VerifyEventError::WrongPurpose`] unless the tags are exactly
/// `["d", BACKUP_MANIFEST_DOMAIN]`, which is what an archive manifest or a
/// restore proof fails on.
pub fn verify_backup_manifest<'e>(
    event: &'e SignedEvent,
    expected: &DidNostr,
) -> Result<&'e str, VerifyEventError> {
    check_envelope(event, expected, BACKUP_MANIFEST_DOMAIN)?;
    if event.tags().len() != 1 {
        return Err(VerifyEventError::WrongPurpose);
    }
    Ok(event.content())
}

/// Checks that `event` is a member archive manifest signed by `expected`
/// and returns the manifest JSON.
///
/// The event must already be signature-checked, which every [`SignedEvent`]
/// is. This needs no key.
///
/// # Errors
///
/// Returns [`VerifyEventError::WrongSigner`] when another key signed it,
/// [`VerifyEventError::WrongKind`] for a kind other than [`APP_DATA_KIND`],
/// and [`VerifyEventError::WrongPurpose`] unless the tags are exactly
/// `["d", ARCHIVE_MANIFEST_DOMAIN]`, which is what a backup manifest or a
/// restore proof fails on.
pub fn verify_archive_manifest<'e>(
    event: &'e SignedEvent,
    expected: &DidNostr,
) -> Result<&'e str, VerifyEventError> {
    check_envelope(event, expected, ARCHIVE_MANIFEST_DOMAIN)?;
    if event.tags().len() != 1 {
        return Err(VerifyEventError::WrongPurpose);
    }
    Ok(event.content())
}

/// Checks that `event` is an audit checkpoint signed by `expected` and
/// returns its JSON.
///
/// The event must already be signature-checked, which every [`SignedEvent`]
/// is. This needs no key. The running signer makes these events: see
/// [`NodeSignRequest::AuditCheckpoint`](crate::wire::NodeSignRequest::AuditCheckpoint).
///
/// # Errors
///
/// Returns [`VerifyEventError::WrongSigner`] when another key signed it,
/// [`VerifyEventError::WrongKind`] for a kind other than [`APP_DATA_KIND`],
/// and [`VerifyEventError::WrongPurpose`] unless the tags are exactly
/// `["d", AUDIT_CHECKPOINT_DOMAIN]`, which is what a manifest or a restore
/// proof fails on.
pub fn verify_audit_checkpoint<'e>(
    event: &'e SignedEvent,
    expected: &DidNostr,
) -> Result<&'e str, VerifyEventError> {
    check_envelope(event, expected, AUDIT_CHECKPOINT_DOMAIN)?;
    if event.tags().len() != 1 {
        return Err(VerifyEventError::WrongPurpose);
    }
    Ok(event.content())
}

/// Checks that `event` is the answer by `expected` to exactly `challenge`.
///
/// A fresh, single-use challenge is what makes the proof current; this
/// function checks only that it was answered.
///
/// # Errors
///
/// Returns [`VerifyEventError::WrongSigner`],
/// [`VerifyEventError::WrongKind`] and [`VerifyEventError::WrongPurpose`]
/// as for [`verify_backup_manifest`] (either kind of manifest fails with
/// the last), and
/// [`VerifyEventError::ChallengeMismatch`] when the event answers a
/// different challenge, has content, or `challenge` itself is out of range.
pub fn verify_restore_proof(
    event: &SignedEvent,
    expected: &DidNostr,
    challenge: &[u8],
) -> Result<(), VerifyEventError> {
    check_envelope(event, expected, RESTORE_PROOF_DOMAIN)?;
    if check_challenge_len(challenge.len()).is_err() || !event.content().is_empty() {
        return Err(VerifyEventError::ChallengeMismatch);
    }
    match event.tags() {
        [_, tag] if tag.len() == 2 && tag[0] == CHALLENGE_TAG => {
            if tag[1] == hex::encode(challenge) {
                Ok(())
            } else {
                Err(VerifyEventError::ChallengeMismatch)
            }
        }
        _ => Err(VerifyEventError::WrongPurpose),
    }
}

/// Checks signer, kind and that the first tag is exactly `["d", domain]`.
fn check_envelope(
    event: &SignedEvent,
    expected: &DidNostr,
    domain: &str,
) -> Result<(), VerifyEventError> {
    let found = event.author();
    if found != *expected {
        return Err(VerifyEventError::WrongSigner {
            expected: *expected,
            found,
        });
    }
    if event.kind() != APP_DATA_KIND {
        return Err(VerifyEventError::WrongKind {
            found: event.kind(),
        });
    }
    match event.tags().first() {
        Some(tag) if tag.len() == 2 && tag[0] == "d" && tag[1] == domain => Ok(()),
        _ => Err(VerifyEventError::WrongPurpose),
    }
}

/// The reasons a purpose-specific signing operation can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SignError {
    /// The restore challenge length is outside
    /// [`MIN_CHALLENGE_LEN`]`..=`[`MAX_CHALLENGE_LEN`].
    #[error("restore challenge is {0} bytes; expected {MIN_CHALLENGE_LEN} to {MAX_CHALLENGE_LEN}")]
    ChallengeLength(usize),
    /// The operating system's random source failed.
    #[error("the system random source failed")]
    Randomness,
    /// The event could not be signed.
    #[error("cannot sign event")]
    Event(#[source] stratum_node_core::SignError),
}

/// The reasons a signed event fails a purpose check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyEventError {
    /// The event was signed by a key other than the expected node's.
    #[error("event is signed by {found}, not {expected}")]
    WrongSigner {
        /// The node DID the caller expected.
        expected: DidNostr,
        /// The event's actual author.
        found: DidNostr,
    },
    /// The event kind is not [`APP_DATA_KIND`].
    #[error("event kind {found} is not {APP_DATA_KIND}")]
    WrongKind {
        /// The event's kind.
        found: u16,
    },
    /// The event's tags do not mark it as signed for this purpose.
    #[error("event was not signed for this purpose")]
    WrongPurpose,
    /// The restore proof answers a different challenge or is malformed.
    #[error("restore proof does not answer the expected challenge")]
    ChallengeMismatch,
}
