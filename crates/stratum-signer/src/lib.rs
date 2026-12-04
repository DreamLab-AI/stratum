//! Custody of a Stratum node's signing key.
//!
//! This crate owns the node's secp256k1 secret: it generates it, keeps it in
//! one keystore file, signs with it only for named purposes, and exports it
//! only as a post-quantum `age` archive. It is an in-process library with a
//! deliberately small interface, so it can move behind a socket later; only
//! the constructors take a path, never the signing calls. It has no HTTP,
//! async runtime or database.
//!
//! **Platform:** Unix only. Descriptor-relative calls (`openat`, `linkat`,
//! `fstat`), file modes and directory sync are used directly, through the
//! safe `rustix` API; the target is Linux.
//!
//! # Custody
//!
//! The key lives in [`KEYSTORE_FILE_NAME`] inside a caller-given state
//! directory, as a two-line text file:
//!
//! ```text
//! stratum-keystore v1 secp256k1-bip340
//! <64 lowercase hex digits>
//! ```
//!
//! The header names the format version ([`KEYSTORE_FORMAT_VERSION`]) and the
//! key suite ([`KEY_SUITE`]); a newer version is refused, not guessed at.
//! Key bytes come from the operating system via `getrandom`.
//!
//! **The state directory is checked first.** Every constructor opens it once
//! (final component with `O_NOFOLLOW`, after dropping any trailing slash),
//! requires a real directory owned by the process's effective user with no
//! group or other write permission, and then works only relative to that
//! open handle. A directory that fails gets a typed error
//! ([`KeystoreError::StateDirSymlink`], [`KeystoreError::StateDirNotDirectory`],
//! [`KeystoreError::StateDirWrongOwner`], [`KeystoreError::StateDirInsecureMode`])
//! and nothing is created in it. The path leading to it is the caller's
//! responsibility.
//!
//! **Creation is exclusive and atomic.** The key is written to a uniquely
//! named temporary created with `O_CREAT | O_EXCL | O_NOFOLLOW`, whose mode
//! is set to exactly `0600` on the descriptor (whatever the umask) and
//! verified before any key byte is written. It is synced, linked to the
//! final name with `linkat` through the directory handle (which fails if the
//! name exists), checked to be the same inode, and the directory synced. A
//! creator returns `Ok` only after that directory sync.
//!
//! **Loading** opens the file relative to the directory handle with
//! `O_NOFOLLOW | O_NONBLOCK`, so it never follows a symlink or blocks on a
//! FIFO, and checks type, owner and mode (at most `0600`) on the open
//! descriptor. Before returning a key it syncs the file and the directory,
//! so **a key a constructor returns is durable**: the caller may record and
//! advertise its DID. If a creation fails after the link (for example the
//! directory sync fails), the error tells the caller not to record the DID;
//! the file left behind is complete, and the next start adopts it with
//! [`NodeSigner::create_or_load`].
//!
//! The protection is against other users. Processes running as the same
//! user, and root, can always reach the key.
//!
//! # Opening the keystore
//!
//! There are three ways in, and the caller picks by what the node has
//! already recorded:
//!
//! - [`NodeSigner::create_or_load`]: the volume records no node DID yet.
//!   Loads the key if present, otherwise creates one. Concurrent callers on
//!   one empty directory end up with a single key.
//! - [`NodeSigner::load_expecting`]: the node DID is recorded. Fails with a
//!   typed error if the file is missing or holds another key, and never
//!   creates anything.
//! - [`import_encrypted`] then [`StagedKey::install_into`]: a restore.
//!   Decrypts a backup into memory, then installs it with the same exclusive
//!   creation; an existing keystore is never overwritten. The archive is
//!   refused before `age` parses it if it is longer than
//!   [`MAX_BACKUP_CIPHERTEXT_LEN`] or names more than
//!   [`MAX_BACKUP_RECIPIENTS`] recipients.
//!
//! # Purpose separation
//!
//! [`NodeSigner`] has no method that signs an arbitrary event. Each operation
//! fixes the event kind and a domain tag, and each verifier demands exactly
//! that kind and tag set, so a signature made for one purpose never verifies
//! as another:
//!
//! | Operation | Kind | Tags | Verifier |
//! |---|---|---|---|
//! | [`NodeSigner::sign_backup_manifest`] | 30078 | `["d", "stratum/backup-manifest/v1"]` | [`verify_backup_manifest`] |
//! | [`NodeSigner::sign_archive_manifest`] | 30078 | `["d", "stratum/archive-manifest/v1"]` | [`verify_archive_manifest`] |
//! | [`NodeSigner::sign_restore_proof`] | 30078 | `["d", "stratum/restore-proof/v1"]`, `["challenge", <hex>]` | [`verify_restore_proof`] |
//!
//! The verifiers take the expected node [`DidNostr`](stratum_node_core::DidNostr)
//! and need no key. BIP-340 signing itself is done by `stratum-node-core`
//! (via `k256`), with auxiliary randomness drawn here from `getrandom`.
//!
//! # Post-quantum posture and its limit
//!
//! A backup is an `age` file encrypted only to post-quantum hybrid recipients
//! (`age1pq1…`, ML-KEM-768 + X25519, via `age::pq`). [`PqRecipient`] cannot be
//! built from any other recipient type, so a recorded archive stays
//! confidential even if X25519 later falls. That protects the archive, not
//! the identity: the node key is secp256k1 Schnorr, which has no
//! post-quantum form, and [`KEY_SUITE`] is recorded in the file so a later
//! suite can sit beside it.
//!
//! # Large backup parts
//!
//! [`ArchiveWriter`] and [`ArchiveReader`] stream other backup parts, such
//! as the pod data archive, through `age` to and from the same
//! [`PqRecipient`] list, without holding them in memory. The reader counts
//! header stanzas before `age` parses them, under the same
//! [`MAX_BACKUP_RECIPIENTS`] bound as [`import_encrypted`].
//!
//! # Secret hygiene
//!
//! [`NodeSigner`], [`StagedKey`] and [`PqIdentity`] implement neither `Clone`
//! nor `Serialize`, redact their `Debug` output and zeroise on drop. Buffers
//! holding plaintext key material are `Zeroizing`. No error carries secret
//! bytes.
//!
//! # Example
//!
//! ```
//! use stratum_node_core::UnixTime;
//! use stratum_signer::{verify_backup_manifest, NodeSigner};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # let dir = tempfile::tempdir()?;
//! # let state_dir = dir.path();
//! let signer = NodeSigner::create_or_load(state_dir)?;
//! let did = signer.node_did();
//!
//! // After a restart, the recorded DID must match.
//! let signer = NodeSigner::load_expecting(state_dir, &did)?;
//! let event = signer.sign_backup_manifest(r#"{"files":[]}"#, UnixTime::from_secs(1_764_720_000))?;
//! assert_eq!(verify_backup_manifest(&event, &did)?, r#"{"files":[]}"#);
//! # Ok(())
//! # }
//! ```

mod archive;
mod backup;
mod keystore;
mod signer;

pub use archive::{ArchiveReader, ArchiveWriter};
pub use backup::{
    import_encrypted, ExportError, ImportError, ParseIdentityError, ParseRecipientError,
    PqIdentity, PqRecipient, StagedKey, MAX_BACKUP_CIPHERTEXT_LEN, MAX_BACKUP_RECIPIENTS,
    PQ_IDENTITY_PREFIX, PQ_RECIPIENT_PREFIX,
};
pub use keystore::{
    KeystoreError, KeystoreFormatError, KEYSTORE_FILE_NAME, KEYSTORE_FORMAT_VERSION, KEY_SUITE,
};
pub use signer::{
    verify_archive_manifest, verify_backup_manifest, verify_restore_proof, NodeSigner, SignError,
    VerifyEventError, APP_DATA_KIND, ARCHIVE_MANIFEST_DOMAIN, BACKUP_MANIFEST_DOMAIN,
    MAX_CHALLENGE_LEN, MIN_CHALLENGE_LEN, RESTORE_PROOF_DOMAIN,
};
