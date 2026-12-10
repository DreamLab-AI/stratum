//! Post-quantum `age` encryption of the keystore for backup, and its import.

use std::fmt;
use std::io::Write as _;
use std::path::Path;
use std::str::FromStr;

use stratum_node_core::DidNostr;

use crate::keystore::{self, Created, KeyMaterial, KeystoreError, KeystoreFormatError, StateDir};
use crate::signer::NodeSigner;

/// The prefix of every recipient string this crate accepts.
pub const PQ_RECIPIENT_PREFIX: &str = "age1pq1";

/// The prefix of every identity string this crate accepts.
pub const PQ_IDENTITY_PREFIX: &str = "AGE-SECRET-KEY-PQ-1";

/// The most recipients one backup may be encrypted to.
///
/// [`NodeSigner::export_encrypted`] refuses more, and [`import_encrypted`]
/// refuses an archive whose header names more before `age` parses it, so a
/// substituted archive cannot make the importer perform an unbounded number
/// of post-quantum decapsulations. A caller that accepts recipient lists
/// (for example in configuration) should enforce the same limit up front.
pub const MAX_BACKUP_RECIPIENTS: usize = 32;

/// The largest encrypted backup [`import_encrypted`] accepts, in bytes.
///
/// Derived from [`MAX_BACKUP_RECIPIENTS`]: each post-quantum recipient
/// stanza is about 1.6 KiB, allowed 2 KiB here, plus 4 KiB for the header
/// line, MAC and the encrypted keystore. Any archive
/// [`NodeSigner::export_encrypted`] produces fits. A caller receiving a
/// backup over the network should refuse a larger body before buffering it.
pub const MAX_BACKUP_CIPHERTEXT_LEN: usize = MAX_BACKUP_RECIPIENTS * 2048 + 4096;

/// The prefix shared by every native `age` recipient string.
const AGE_RECIPIENT_PREFIX: &str = "age1";

/// The prefix shared by every native `age` identity string.
const AGE_IDENTITY_PREFIX: &str = "AGE-SECRET-KEY-";

/// A post-quantum hybrid `age` recipient (`age1pq1…`, ML-KEM-768 + X25519).
///
/// Parsing is the only constructor, and it accepts nothing else: classical
/// X25519 recipients, tagged recipients, SSH keys and plugin recipients are
/// all refused, so a list of `PqRecipient`s can only produce an archive that
/// is safe against a future quantum computer.
///
/// # Examples
///
/// ```
/// use stratum_signer::{ParseRecipientError, PqRecipient};
///
/// let classical = "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa";
/// assert_eq!(classical.parse::<PqRecipient>(), Err(ParseRecipientError::NotPostQuantum));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct PqRecipient(age::pq::Recipient);

impl PqRecipient {
    /// The `age` recipient, for encryption inside this crate.
    pub(crate) fn inner(&self) -> &age::pq::Recipient {
        &self.0
    }
}

impl FromStr for PqRecipient {
    type Err = ParseRecipientError;

    /// Parses an `age1pq1…` recipient string.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.to_ascii_lowercase();
        if lower.starts_with(PQ_RECIPIENT_PREFIX) {
            age::pq::Recipient::from_str(s)
                .map(Self)
                .map_err(|_| ParseRecipientError::Invalid)
        } else if lower.starts_with(AGE_RECIPIENT_PREFIX) {
            Err(ParseRecipientError::NotPostQuantum)
        } else {
            Err(ParseRecipientError::Invalid)
        }
    }
}

impl fmt::Display for PqRecipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl fmt::Debug for PqRecipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PqRecipient")
            .field(&format_args!("{}", self.0))
            .finish()
    }
}

/// A post-quantum hybrid `age` identity (`AGE-SECRET-KEY-PQ-1…`) that can
/// decrypt a keystore backup.
///
/// This is the operator's secret, supplied for a restore. It is zeroised on
/// drop by `age`, cannot be cloned or serialised here, and its `Debug`
/// output is redacted.
///
/// ```compile_fail
/// fn needs_clone<T: Clone>() {}
/// needs_clone::<stratum_signer::PqIdentity>();
/// ```
pub struct PqIdentity(age::pq::Identity);

impl PqIdentity {
    /// The `age` identity, for decryption inside this crate.
    pub(crate) fn inner(&self) -> &age::pq::Identity {
        &self.0
    }

    /// Returns the recipient that encrypts to this identity.
    pub fn recipient(&self) -> PqRecipient {
        PqRecipient(self.0.to_public())
    }
}

impl FromStr for PqIdentity {
    type Err = ParseIdentityError;

    /// Parses an `AGE-SECRET-KEY-PQ-1…` identity string.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let upper = zeroize::Zeroizing::new(s.to_ascii_uppercase());
        if upper.starts_with(PQ_IDENTITY_PREFIX) {
            age::pq::Identity::from_str(s)
                .map(Self)
                .map_err(|_| ParseIdentityError::Invalid)
        } else if upper.starts_with(AGE_IDENTITY_PREFIX) {
            Err(ParseIdentityError::NotPostQuantum)
        } else {
            Err(ParseIdentityError::Invalid)
        }
    }
}

impl fmt::Debug for PqIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PqIdentity(<redacted>)")
    }
}

/// Encrypts `plaintext` to every recipient in one `age` file.
pub(crate) fn encrypt(
    plaintext: &[u8],
    recipients: &[PqRecipient],
) -> Result<Vec<u8>, ExportError> {
    if recipients.is_empty() {
        return Err(ExportError::NoRecipients);
    }
    if recipients.len() > MAX_BACKUP_RECIPIENTS {
        return Err(ExportError::TooManyRecipients {
            count: recipients.len(),
            max: MAX_BACKUP_RECIPIENTS,
        });
    }
    let encryptor = age::Encryptor::with_recipients(
        recipients
            .iter()
            .map(|recipient| -> &dyn age::Recipient { &recipient.0 }),
    )
    .map_err(|_| ExportError::Encryption)?;
    let mut ciphertext = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut ciphertext)
        .map_err(|_| ExportError::Encryption)?;
    writer
        .write_all(plaintext)
        .and_then(|()| writer.finish().map(drop))
        .map_err(|_| ExportError::Encryption)?;
    Ok(ciphertext)
}

/// Decrypts a keystore backup made by
/// [`NodeSigner::export_encrypted`] and holds the key in memory.
///
/// Nothing is written. Inspect [`StagedKey::node_did`], then call
/// [`StagedKey::install_into`].
///
/// # Errors
///
/// Returns [`ImportError::TooLarge`] when the input is longer than
/// [`MAX_BACKUP_CIPHERTEXT_LEN`] and [`ImportError::TooManyRecipients`] when
/// its header holds more than [`MAX_BACKUP_RECIPIENTS`] recipient stanzas
/// (plus one grease stanza); both are checked before `age` sees the input.
/// Returns [`ImportError::WrongIdentity`] when `identity` is not one of the
/// archive's recipients, [`ImportError::Corrupt`] when the input is not an
/// intact `age` file, and [`ImportError::Format`] when the decrypted content
/// is not a keystore this crate can read.
pub fn import_encrypted(
    ciphertext: &[u8],
    identity: &PqIdentity,
) -> Result<StagedKey, ImportError> {
    check_archive_bounds(ciphertext)?;
    let decryptor = age::Decryptor::new_buffered(ciphertext).map_err(|_| ImportError::Corrupt)?;
    let reader = decryptor
        .decrypt(std::iter::once::<&dyn age::Identity>(&identity.0))
        .map_err(|err| match err {
            age::DecryptError::NoMatchingKeys => ImportError::WrongIdentity,
            _ => ImportError::Corrupt,
        })?;
    let plaintext = keystore::read_bounded(reader)
        .map_err(|_| ImportError::Corrupt)?
        .ok_or(ImportError::Format(KeystoreFormatError::Malformed))?;
    let material = KeyMaterial::decode(&plaintext).map_err(ImportError::Format)?;
    Ok(StagedKey { material })
}

/// The most stanzas an accepted archive header may hold: one per recipient,
/// plus the single "grease" stanza `age` may add to keep parsers honest.
const MAX_HEADER_STANZAS: usize = MAX_BACKUP_RECIPIENTS + 1;

/// Refuses an archive that is too long, or whose header holds too many
/// stanzas, before `age` parses or decapsulates anything.
///
/// In the binary `age` v1 format each stanza starts with a line beginning
/// `-> ` and the header ends at the line beginning `--- `. Stanza bodies are
/// unpadded base64, which never contains `-`, so counting `\n-> ` before the
/// first `\n--- ` counts the stanzas exactly. An input without that
/// terminator is not an intact header and is refused here too.
fn check_archive_bounds(ciphertext: &[u8]) -> Result<(), ImportError> {
    check_archive_bounds_within(ciphertext, MAX_BACKUP_CIPHERTEXT_LEN)
}

/// As [`check_archive_bounds`], with `max_len` in place of
/// [`MAX_BACKUP_CIPHERTEXT_LEN`].
pub(crate) fn check_archive_bounds_within(
    ciphertext: &[u8],
    max_len: usize,
) -> Result<(), ImportError> {
    if ciphertext.len() > max_len {
        return Err(ImportError::TooLarge {
            len: ciphertext.len(),
            max: max_len,
        });
    }
    let header_end = ciphertext
        .windows(5)
        .position(|window| window == b"\n--- ")
        .ok_or(ImportError::Corrupt)?;
    let stanzas = ciphertext[..header_end]
        .windows(4)
        .filter(|window| *window == b"\n-> ")
        .count();
    if stanzas > MAX_HEADER_STANZAS {
        return Err(ImportError::TooManyRecipients {
            count: stanzas,
            max: MAX_HEADER_STANZAS,
        });
    }
    Ok(())
}

/// Refuses an `age` file for a secret that is longer than `max_len`, or
/// whose header holds more than `max_stanzas` stanzas, before `age` parses
/// or decapsulates anything. The same count as [`check_archive_bounds`]'s.
pub(crate) fn check_secret_bounds(
    ciphertext: &[u8],
    max_len: usize,
    max_stanzas: usize,
) -> Result<(), ()> {
    if ciphertext.len() > max_len {
        return Err(());
    }
    let header_end = ciphertext
        .windows(5)
        .position(|window| window == b"\n--- ")
        .ok_or(())?;
    let stanzas = ciphertext[..header_end]
        .windows(4)
        .filter(|window| *window == b"\n-> ")
        .count();
    if stanzas > max_stanzas {
        return Err(());
    }
    Ok(())
}

/// A key decrypted from a backup and held in memory, not yet installed.
///
/// It is zeroised on drop, cannot be cloned or serialised, and its `Debug`
/// output shows only the DID.
///
/// ```compile_fail
/// fn needs_clone<T: Clone>() {}
/// needs_clone::<stratum_signer::StagedKey>();
/// ```
pub struct StagedKey {
    material: KeyMaterial,
}

impl StagedKey {
    /// Returns the DID of the staged key, to compare with the backup
    /// manifest and the operator's expectation before installing.
    pub fn node_did(&self) -> DidNostr {
        self.material.did()
    }

    /// Writes the staged key as the keystore in `state_dir` and returns a
    /// signer for it.
    ///
    /// Creation is exclusive and atomic exactly as for a new key: the file
    /// appears complete with mode `0600` or not at all, and `Ok` means it
    /// is durable. After an error the key may nevertheless be in place; a
    /// retry into the same directory then reports
    /// [`KeystoreError::AlreadyExists`], and
    /// [`NodeSigner::load_expecting`] with [`node_did`](Self::node_did)
    /// confirms it.
    ///
    /// # Errors
    ///
    /// Returns the `StateDir…` [`KeystoreError`] variants when `state_dir`
    /// is not a trusted directory (nothing is created then),
    /// [`KeystoreError::AlreadyExists`] when a keystore is already present,
    /// which is never replaced, [`KeystoreError::UnexpectedMode`] or
    /// [`KeystoreError::ReplacedDuringCreate`] when the file could not be
    /// installed safely, and [`KeystoreError::Io`] or
    /// [`KeystoreError::Randomness`] when writing fails.
    pub fn install_into(self, state_dir: &Path) -> Result<NodeSigner, KeystoreError> {
        let state = StateDir::open(state_dir)?;
        match keystore::create_exclusive(&state, &self.material)? {
            Created::Written => Ok(NodeSigner::from_material(self.material)),
            Created::AlreadyExists => Err(KeystoreError::AlreadyExists),
        }
    }
}

impl fmt::Debug for StagedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedKey")
            .field("node_did", &self.node_did())
            .finish_non_exhaustive()
    }
}

/// The reasons a recipient string is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseRecipientError {
    /// The string is an `age` recipient of a classical or other non-`pq`
    /// type, such as X25519 (`age1…`) or a tagged or plugin recipient.
    #[error("recipient is not an age post-quantum ({PQ_RECIPIENT_PREFIX}) recipient")]
    NotPostQuantum,
    /// The string is not a valid post-quantum recipient.
    #[error("invalid age post-quantum recipient")]
    Invalid,
}

/// The reasons an identity string is refused.
///
/// No variant carries any part of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseIdentityError {
    /// The string is an `age` identity of a classical type.
    #[error("identity is not an age post-quantum ({PQ_IDENTITY_PREFIX}) identity")]
    NotPostQuantum,
    /// The string is not a valid post-quantum identity.
    #[error("invalid age post-quantum identity")]
    Invalid,
}

/// The reasons an encrypted export can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExportError {
    /// No recipient was given, so nothing was encrypted.
    #[error("no backup recipient is configured")]
    NoRecipients,
    /// More than [`MAX_BACKUP_RECIPIENTS`] recipients were given.
    #[error("{count} backup recipients exceed the limit of {max}")]
    TooManyRecipients {
        /// How many recipients were given.
        count: usize,
        /// The limit, [`MAX_BACKUP_RECIPIENTS`].
        max: usize,
    },
    /// `age` failed to encrypt.
    #[error("age encryption failed")]
    Encryption,
}

/// The reasons an encrypted import can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The identity is not one of the archive's recipients.
    #[error("the identity cannot decrypt this backup")]
    WrongIdentity,
    /// The input is not an intact `age` file.
    #[error("the backup is not an intact age file")]
    Corrupt,
    /// The archive is longer than [`MAX_BACKUP_CIPHERTEXT_LEN`]; it was not
    /// parsed.
    #[error("the backup is {len} bytes, more than the limit of {max}")]
    TooLarge {
        /// The archive's length in bytes.
        len: usize,
        /// The limit, [`MAX_BACKUP_CIPHERTEXT_LEN`].
        max: usize,
    },
    /// The archive's header holds more stanzas than
    /// [`MAX_BACKUP_RECIPIENTS`] recipients plus one grease stanza; it was
    /// not parsed further.
    #[error("the backup header holds {count} stanzas, more than the limit of {max}")]
    TooManyRecipients {
        /// How many stanzas the header holds.
        count: usize,
        /// The stanza limit, [`MAX_BACKUP_RECIPIENTS`] plus one.
        max: usize,
    },
    /// The decrypted content is not a readable keystore.
    #[error("the backup does not hold a readable keystore")]
    Format(#[source] KeystoreFormatError),
}
