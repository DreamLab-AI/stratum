//! Custody of a Stratum node's signing key.
//!
//! This crate owns the node's secp256k1 secret: it generates it, keeps it in
//! one keystore file, signs with it only for named purposes, and exports it
//! only as a post-quantum `age` archive. It is an in-process library with a
//! deliberately small interface, so it can move behind a socket later; only
//! the constructors take a path, never the signing calls. It has no HTTP,
//! async runtime or database.
//!
//! **Platform:** Unix only. File modes, `link(2)` and directory sync are
//! used directly; the target is Linux.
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
//! The file is created exclusively and atomically: written to a uniquely
//! named temporary opened with `create_new` and mode `0600` (set at
//! creation, never by a later `chmod`), synced, hard-linked to the final name
//! (which fails if it exists), and the directory synced. Loading refuses a
//! symlink, a non-regular file and any mode wider than `0600`. Key bytes come
//! from the operating system via `getrandom`.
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
//!   creation; an existing keystore is never overwritten.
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

mod backup;
mod keystore;
mod signer;

pub use backup::{
    import_encrypted, ExportError, ImportError, ParseIdentityError, ParseRecipientError,
    PqIdentity, PqRecipient, StagedKey, PQ_IDENTITY_PREFIX, PQ_RECIPIENT_PREFIX,
};
pub use keystore::{
    KeystoreError, KeystoreFormatError, KEYSTORE_FILE_NAME, KEYSTORE_FORMAT_VERSION, KEY_SUITE,
};
pub use signer::{
    verify_backup_manifest, verify_restore_proof, NodeSigner, SignError, VerifyEventError,
    APP_DATA_KIND, BACKUP_MANIFEST_DOMAIN, MAX_CHALLENGE_LEN, MIN_CHALLENGE_LEN,
    RESTORE_PROOF_DOMAIN,
};
