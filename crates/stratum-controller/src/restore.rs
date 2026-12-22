//! Offline commands that act on a state directory with no server running:
//! `restore` (E1.16), `verify-restore` and `audit verify` (E1.14).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stratum_node_core::{DidNostr, SignedEvent, UnixTime};
use stratum_signer::client::ClientError;
use stratum_signer::wire::ChallengeKey;
use stratum_signer::{
    import_keystore, verify_backup_manifest, verify_restore_proof, ImportError, KeysError,
    PqIdentity, VerifyEventError, MAX_EXPORT_CIPHERTEXT_LEN,
};
use stratum_store::{
    Actor, AuditDetail, AuditError, Checkpoint, FederationError, RestoreRecord, Store,
};
use zeroize::Zeroizing;

use crate::backup::{
    Manifest, BACKUP_CONFIG, BACKUP_CONFIG_SEALED, BACKUP_DATABASE, BACKUP_DATABASE_SEALED,
    BACKUP_FILES, BACKUP_FILES_SEALED, BACKUP_FORMAT_NAME, BACKUP_FORMAT_VERSION,
    BACKUP_FORMAT_VERSION_PODS, BACKUP_FORMAT_VERSION_SEALED, BACKUP_KEY, BACKUP_MANIFEST,
    BACKUP_POD_ARCHIVE,
};
use crate::boot::DATABASE_FILE_NAME;
use crate::checkpoints::{CheckpointDirReport, SignedCheckpoint};
use crate::fsutil::{self, DirGuard, ReadFileError, ReadRules};
use crate::podarchive::{self, PodArchiveError};
use crate::projection;
use crate::signer_client::{reason_names, SignerBridge};

/// Audit action appended to a store by `stratumd restore`.
pub const RESTORED_ACTION: &str = stratum_store::action::NODE_RESTORED;

/// Largest manifest file accepted.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Largest database snapshot accepted.
const MAX_DATABASE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// Largest identity file accepted.
const MAX_IDENTITY_BYTES: u64 = 16 * 1024;
/// Largest encrypted pod archive accepted: 4 TiB. The manifest states the
/// exact size, which is checked after the copy.
const MAX_POD_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024 * 1024;
/// Length of the random restore-proof challenge.
const PROOF_CHALLENGE_BYTES: usize = 32;

/// Why a file in a backup or an identity file was refused.
#[derive(Debug, thiserror::Error)]
#[error("{name}")]
pub struct FileRefusal {
    /// The file name (from the backup) or the role of the file.
    pub name: String,
    /// The reason.
    #[source]
    pub reason: ReadFileError,
}

/// Why `stratumd restore` refused, or that it installed without being able
/// to confirm durability.
///
/// The destination is untouched in every case except
/// [`RestoreError::InstalledUnconfirmed`], which is reported only after the
/// single rename that installs the restored state directory, when the
/// following sync of the parent directory failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// Another `stratumd serve`, `restore` or `purge` holds the state
    /// directory's lock, or it could not be taken (E3a.18).
    #[error("state directory is locked")]
    StateLocked(#[source] crate::statelock::StateLockError),
    /// The destination exists and is not an empty directory.
    #[error("destination is not an empty directory")]
    DestinationNotEmpty,
    /// The destination's parent directory does not exist.
    #[error("destination's parent directory does not exist")]
    DestinationParentMissing,
    /// The identity file is unsafe or unreadable.
    #[error("identity file refused")]
    IdentityFile(#[source] FileRefusal),
    /// The identity file does not hold a post-quantum `age` identity.
    #[error("identity file does not hold a post-quantum age identity")]
    IdentityInvalid,
    /// The backup path is not a directory (a symlink is refused).
    #[error("backup path is not a directory")]
    BackupNotDirectory,
    /// The backup holds a file name outside the fixed set.
    #[error("backup holds an unknown file {name:?}")]
    UnknownFile {
        /// The unexpected name.
        name: String,
    },
    /// A backup file is a symbolic link.
    #[error("backup file {name} is a symbolic link")]
    Symlink {
        /// The file name.
        name: String,
    },
    /// A backup entry is not a regular file.
    #[error("backup entry {name} is not a regular file")]
    NotRegularFile {
        /// The file name.
        name: String,
    },
    /// A required backup file is absent.
    #[error("backup is missing {name}")]
    MissingFile {
        /// The file name.
        name: String,
    },
    /// A backup file could not be copied into staging.
    #[error("backup file could not be copied")]
    Copy(#[source] FileRefusal),
    /// `manifest.json` is not a correctly signed Nostr event.
    #[error("manifest signature is invalid")]
    ManifestSignature,
    /// The manifest is signed by a different key than the expected node.
    #[error("manifest is signed by {found}, not the expected {expected}")]
    ManifestSigner {
        /// The DID the operator expects.
        expected: DidNostr,
        /// The DID that signed.
        found: DidNostr,
    },
    /// The signed event is not a backup manifest.
    #[error("manifest event is not a stratum backup manifest")]
    ManifestPurpose,
    /// The manifest content is not a supported manifest.
    #[error("manifest content is malformed or of an unsupported version")]
    ManifestFormat,
    /// The manifest names another node.
    #[error("manifest names another node")]
    ManifestNode,
    /// The manifest's file list is not exactly the three data files.
    #[error("manifest file list is not the fixed set")]
    ManifestFiles,
    /// A file's size differs from the manifest.
    #[error("size of {name} does not match the manifest")]
    SizeMismatch {
        /// The file name.
        name: String,
    },
    /// A file's SHA-256 differs from the manifest.
    #[error("hash of {name} does not match the manifest")]
    HashMismatch {
        /// The file name.
        name: String,
    },
    /// The encrypted keystore could not be decrypted.
    #[error("keystore could not be decrypted")]
    KeyDecrypt(#[source] ImportError),
    /// The encrypted store snapshot or configuration of a format 3 backup
    /// could not be decrypted with the backup identity.
    #[error("{name} could not be decrypted")]
    SealedDecrypt {
        /// The file in the backup.
        name: String,
        /// Why.
        #[source]
        source: ImportError,
    },
    /// The encrypted store snapshot or configuration of a format 3 backup
    /// decrypts to more than restore accepts.
    #[error("{name} decrypts to more than {max} bytes")]
    SealedTooLarge {
        /// The file in the backup.
        name: String,
        /// The largest plaintext accepted.
        max: u64,
    },
    /// The decrypted key belongs to another node.
    #[error("decrypted key is {found}, not the expected {expected}")]
    KeyMismatch {
        /// The DID the operator expects.
        expected: DidNostr,
        /// The DID of the decrypted key.
        found: DidNostr,
    },
    /// The snapshot could not be opened or read.
    #[error("snapshot could not be read: {0}")]
    Snapshot(String),
    /// The snapshot records another node.
    #[error("snapshot records another node")]
    SnapshotNode,
    /// The snapshot's audit chain fails verification or does not end at the
    /// manifest checkpoint.
    #[error("snapshot audit chain does not match the manifest checkpoint")]
    AuditChain(#[source] Option<AuditError>),
    /// The exported configuration is not the snapshot's head revision.
    #[error("exported configuration does not match the snapshot")]
    ConfigMismatch,
    /// The key could not be installed in the keys directory.
    #[error("keystore could not be installed")]
    Install(#[source] KeysError),
    /// The backup's keystore and database snapshot disagree on application
    /// keys.
    #[error("backup keystore and database snapshot disagree on application keys")]
    KeysInconsistent,
    /// The staged store could not be prepared.
    #[error("staged store could not be prepared: {0}")]
    StagedStore(String),
    /// The pod data destination is not an existing empty directory.
    #[error("pod data destination is not an empty directory")]
    PodDestinationNotEmpty,
    /// The backup holds a pod archive but no pod data destination was
    /// given; restoring the store alone would leave members without pods.
    #[error("backup holds pod data; give a pod data destination")]
    PodDestinationMissing,
    /// The backup holds no pod archive but its store has members, so it
    /// would restore memberships without their pods (E2.24).
    #[error("backup holds members but no pod archive")]
    PodArchiveMissing,
    /// The pod archive failed validation in staging.
    #[error("pod archive refused")]
    PodArchive(#[source] PodArchiveError),
    /// A filesystem step failed. The destination is untouched.
    #[error("restore {step} failed")]
    Io {
        /// The step.
        step: &'static str,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// **Installed, durability not confirmed.** Every check passed and the
    /// restored state directory was renamed into place, so the destination
    /// now holds the restored state, but syncing the parent directory
    /// afterwards failed: after a crash or power loss the rename may not
    /// survive. The restore is not undone (a rollback after a durability
    /// error could not restore the old guarantee either). Run `sync`, check
    /// the destination with `stratumd verify-restore`, and restore again
    /// into an empty directory if it is missing.
    #[error("restore installed the state directory, but its durability could not be confirmed")]
    InstalledUnconfirmed {
        /// What was installed.
        report: Box<RestoreReport>,
        /// The failed sync.
        #[source]
        source: io::Error,
    },
}

/// The result of a successful restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The restored node.
    pub node_did: DidNostr,
    /// The manifest's checkpoint (the snapshot's audit tail).
    pub backup_checkpoint: Checkpoint,
    /// The restored store's audit tail after the restore records.
    pub checkpoint: Checkpoint,
    /// Every member the restored store holds, in key order (E3a.9): the
    /// membership the backup held, exactly, so the administrator can see
    /// who must be suspended or removed again before the gate starts.
    pub members: Vec<MemberSummary>,
}

/// One member as a restore or `verify-restore` reports it (E3a.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberSummary {
    /// The member's key.
    pub did: DidNostr,
    /// Its state in the restored store.
    pub state: stratum_node_core::MemberState,
    /// Its generation.
    pub generation: u64,
}

impl std::fmt::Display for MemberSummary {
    /// `<did> <state> generation <n>`, the line `stratumd restore` and
    /// `stratumd verify-restore` print for each member.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} generation {}",
            self.did, self.state, self.generation
        )
    }
}

/// One restored application key / installation, printed by `verify-restore`
/// so the operator sees every installation, its owner, state and key reasons
/// (E3b.4). Destroyed keys are listed too, with state `destroyed` (review
/// S08), so an installation whose key was destroyed does not vanish from
/// the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredKeySummary {
    /// The installation identifier.
    pub installation_id: String,
    /// The application key's DID.
    pub pk: DidNostr,
    /// The owning member's DID.
    pub owner: DidNostr,
    /// The owner's membership generation.
    pub generation: u64,
    /// Whether the key is enabled (always `false` immediately after restore).
    pub enabled: bool,
    /// Whether the key is destroyed; its installation is still listed.
    pub destroyed: bool,
    /// Disable reasons held on the key (includes `"restore"` after restore).
    pub reasons: Vec<String>,
}

impl std::fmt::Display for RestoredKeySummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = if self.destroyed {
            "destroyed"
        } else if self.enabled {
            "enabled"
        } else {
            "disabled"
        };
        let reasons = if self.reasons.is_empty() {
            "none".to_owned()
        } else {
            self.reasons.join(",")
        };
        write!(
            f,
            "installation {} owner {} key {} generation {} state {} reasons {}",
            self.installation_id, self.owner, self.pk, self.generation, state, reasons
        )
    }
}

/// One installation the restored store holds, printed by `verify-restore`
/// with its owner, state and key reasons (contract, Restore), so the
/// administrator can see what the backup held. Every installation is
/// listed, with or without a key, in installation order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredInstallation {
    /// The installation identifier.
    pub installation_id: String,
    /// The application's name and version.
    pub application: String,
    /// The owning member's DID.
    pub owner: DidNostr,
    /// The owner's generation the installation was made in.
    pub generation: u64,
    /// The installation's state (`pending_consent`, `active`, `withdrawn`,
    /// `removed`).
    pub state: String,
    /// The application key's DID, once attached.
    pub key: Option<DidNostr>,
    /// The key's disable reasons (`restore` after a restore); empty
    /// without a key.
    pub reasons: Vec<String>,
}

impl std::fmt::Display for RestoredInstallation {
    /// The line `stratumd verify-restore` prints for each installation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = self
            .key
            .map_or_else(|| "none".to_owned(), |pk| pk.to_string());
        let reasons = if self.reasons.is_empty() {
            "none".to_owned()
        } else {
            self.reasons.join(",")
        };
        write!(
            f,
            "installation-record {} application {} owner {} generation {} state {} key {} reasons {}",
            self.installation_id,
            self.application,
            self.owner,
            self.generation,
            self.state,
            key,
            reasons
        )
    }
}

/// Every installation of `store`, in installation order.
fn installation_records(
    store: &Store,
) -> Result<Vec<RestoredInstallation>, stratum_store::DatabaseError> {
    let mut records: Vec<RestoredInstallation> = store
        .installation_summaries()?
        .into_iter()
        .map(|summary| RestoredInstallation {
            installation_id: summary.installation.id().to_owned(),
            application: format!(
                "{} {}",
                summary.application_name, summary.application_version
            ),
            owner: summary.installation.owner(),
            generation: summary.installation.generation(),
            state: summary.installation.state().as_str().to_owned(),
            key: summary.key.as_ref().map(stratum_store::AppKey::pk),
            reasons: summary
                .key
                .as_ref()
                .map(|key| reason_names(key.reasons()))
                .unwrap_or_default(),
        })
        .collect();
    records.sort_by(|a, b| a.installation_id.cmp(&b.installation_id));
    Ok(records)
}

/// Every member of `store`, sorted by key.
fn member_summaries(store: &Store) -> Result<Vec<MemberSummary>, stratum_store::DatabaseError> {
    let mut members: Vec<MemberSummary> = store
        .members()?
        .iter()
        .map(|m| MemberSummary {
            did: m.did(),
            state: m.state(),
            generation: m.generation(),
        })
        .collect();
    members.sort_by_key(|m| m.did.to_hex());
    Ok(members)
}

fn io_step(step: &'static str) -> impl FnOnce(io::Error) -> RestoreError {
    move |source| RestoreError::Io { step, source }
}

/// Reads and parses a `0600` identity file holding `AGE-SECRET-KEY-PQ-1…`.
/// `role` names the file in a refusal, so the operator can tell the backup
/// identity from the signer's.
pub(crate) fn read_identity(path: &Path, role: &'static str) -> Result<PqIdentity, RestoreError> {
    let rules = ReadRules {
        owner_only: true,
        max_len: MAX_IDENTITY_BYTES,
    };
    let bytes = Zeroizing::new(fsutil::read_regular(path, rules).map_err(|reason| {
        RestoreError::IdentityFile(FileRefusal {
            name: role.to_owned(),
            reason,
        })
    })?);
    let text = std::str::from_utf8(&bytes).map_err(|_| RestoreError::IdentityInvalid)?;
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or(RestoreError::IdentityInvalid)?;
    line.parse().map_err(|_| RestoreError::IdentityInvalid)
}

/// Checks the destination is absent or an empty directory, and returns its
/// parent.
fn check_destination(state_dir: &Path) -> Result<PathBuf, RestoreError> {
    match fs::symlink_metadata(state_dir) {
        Ok(meta) if meta.file_type().is_dir() => {
            let mut entries = fs::read_dir(state_dir).map_err(io_step("destination listing"))?;
            if entries.next().is_some() {
                return Err(RestoreError::DestinationNotEmpty);
            }
        }
        Ok(_) => return Err(RestoreError::DestinationNotEmpty),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(io_step("destination inspection")(err)),
    }
    let parent = match state_dir.parent() {
        Some(p) if p.as_os_str().is_empty() => PathBuf::from("."),
        Some(p) => p.to_path_buf(),
        None => return Err(RestoreError::DestinationParentMissing),
    };
    if !parent.is_dir() {
        return Err(RestoreError::DestinationParentMissing);
    }
    Ok(parent)
}

/// What [`check_backup_listing`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Listing {
    /// The pod archive is present.
    pod_archive: bool,
    /// The store and configuration are the encrypted format 3 files.
    sealed: bool,
}

impl Listing {
    /// Every file the listing holds.
    fn names(self) -> Vec<&'static str> {
        let mut names: Vec<&str> = if self.sealed {
            BACKUP_FILES_SEALED.to_vec()
        } else {
            BACKUP_FILES.to_vec()
        };
        if self.pod_archive {
            names.push(BACKUP_POD_ARCHIVE);
        }
        names
    }
}

/// Lists the backup directory and checks it holds exactly the fixed regular
/// files of one format: [`BACKUP_FILES_SEALED`] (format 3) or
/// [`BACKUP_FILES`] (formats 1 and 2), and optionally the pod archive.
fn check_backup_listing(from: &Path) -> Result<Listing, RestoreError> {
    let meta = fs::symlink_metadata(from).map_err(|_| RestoreError::BackupNotDirectory)?;
    if !meta.file_type().is_dir() {
        return Err(RestoreError::BackupNotDirectory);
    }
    let mut seen = Vec::new();
    for entry in fs::read_dir(from).map_err(io_step("backup listing"))? {
        let entry = entry.map_err(io_step("backup listing"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !BACKUP_FILES.contains(&name.as_str())
            && !BACKUP_FILES_SEALED.contains(&name.as_str())
            && name != BACKUP_POD_ARCHIVE
        {
            return Err(RestoreError::UnknownFile { name });
        }
        let file_type = entry.file_type().map_err(io_step("backup listing"))?;
        if file_type.is_symlink() {
            return Err(RestoreError::Symlink { name });
        }
        if !file_type.is_file() {
            return Err(RestoreError::NotRegularFile { name });
        }
        seen.push(name);
    }
    let sealed = seen
        .iter()
        .any(|s| s == BACKUP_DATABASE_SEALED || s == BACKUP_CONFIG_SEALED);
    let (expected, other) = if sealed {
        (BACKUP_FILES_SEALED, [BACKUP_DATABASE, BACKUP_CONFIG])
    } else {
        (BACKUP_FILES, [BACKUP_DATABASE_SEALED, BACKUP_CONFIG_SEALED])
    };
    if let Some(name) = seen.iter().find(|s| other.contains(&s.as_str())) {
        return Err(RestoreError::UnknownFile { name: name.clone() });
    }
    for name in expected {
        if !seen.iter().any(|s| s == name) {
            return Err(RestoreError::MissingFile {
                name: name.to_owned(),
            });
        }
    }
    Ok(Listing {
        pod_archive: seen.iter().any(|s| s == BACKUP_POD_ARCHIVE),
        sealed,
    })
}

/// Room for the `age` header (up to 32 post-quantum recipient stanzas)
/// beside an encrypted file's payload.
const SEALED_HEADER_ROOM: u64 = 1024 * 1024;

/// The largest encrypted size accepted for a format 3 file whose plaintext
/// may be `plain` bytes: the payload, 16 bytes of tag per 64 KiB chunk, and
/// the header.
const fn sealed_max(plain: u64) -> u64 {
    plain
        .saturating_add(plain / 4096 + 16)
        .saturating_add(SEALED_HEADER_ROOM)
}

/// Largest exported configuration accepted.
fn max_config_bytes() -> u64 {
    u64::try_from(stratum_node_config::MAX_DOCUMENT_BYTES).unwrap_or(u64::MAX)
}

/// Decrypts the staged format 3 file `incoming/<sealed>` with the backup
/// identity into the new `0600` file `incoming/<plain>`, at most `max`
/// bytes, then removes the encrypted copy.
fn unseal(
    incoming: &Path,
    sealed: &str,
    plain: &str,
    identity: &PqIdentity,
    max: u64,
) -> Result<(), RestoreError> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let file = fs::File::open(incoming.join(sealed)).map_err(io_step("decryption"))?;
    let reader = stratum_signer::ArchiveReader::new(file, identity).map_err(|source| {
        RestoreError::SealedDecrypt {
            name: sealed.to_owned(),
            source,
        }
    })?;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(fsutil::FILE_MODE)
        .open(incoming.join(plain))
        .map_err(io_step("decryption"))?;
    let copied = io::copy(&mut reader.take(max.saturating_add(1)), &mut out).map_err(|err| {
        // A failed authentication tag surfaces as an I/O error from the
        // stream reader.
        if err.kind() == io::ErrorKind::InvalidData {
            RestoreError::SealedDecrypt {
                name: sealed.to_owned(),
                source: ImportError::Corrupt,
            }
        } else {
            io_step("decryption")(err)
        }
    })?;
    if copied > max {
        return Err(RestoreError::SealedTooLarge {
            name: sealed.to_owned(),
            max,
        });
    }
    out.sync_all().map_err(io_step("decryption"))?;
    fs::remove_file(incoming.join(sealed)).map_err(io_step("decryption"))?;
    Ok(())
}

fn max_len_for(name: &str) -> u64 {
    match name {
        BACKUP_MANIFEST => MAX_MANIFEST_BYTES,
        BACKUP_KEY => u64::try_from(MAX_EXPORT_CIPHERTEXT_LEN).unwrap_or(u64::MAX),
        BACKUP_CONFIG => max_config_bytes(),
        BACKUP_CONFIG_SEALED => sealed_max(max_config_bytes()),
        BACKUP_DATABASE_SEALED => sealed_max(MAX_DATABASE_BYTES),
        BACKUP_POD_ARCHIVE => MAX_POD_ARCHIVE_BYTES,
        _ => MAX_DATABASE_BYTES,
    }
}

/// Parses `manifest.json` bytes, checks the signature is by `expected` and
/// returns the manifest and the event.
pub(crate) fn parse_manifest(
    bytes: &[u8],
    expected: &DidNostr,
) -> Result<(Manifest, SignedEvent), RestoreError> {
    let event = SignedEvent::from_json(bytes).map_err(|_| RestoreError::ManifestSignature)?;
    let content = verify_backup_manifest(&event, expected).map_err(|err| match err {
        VerifyEventError::WrongSigner { expected, found } => {
            RestoreError::ManifestSigner { expected, found }
        }
        _ => RestoreError::ManifestPurpose,
    })?;
    let manifest: Manifest =
        serde_json::from_str(content).map_err(|_| RestoreError::ManifestFormat)?;
    let consistent = match manifest.format_version {
        BACKUP_FORMAT_VERSION => manifest.pod_archive.is_none(),
        BACKUP_FORMAT_VERSION_PODS => manifest.pod_archive.is_some(),
        BACKUP_FORMAT_VERSION_SEALED => true,
        _ => false,
    };
    if manifest.format != BACKUP_FORMAT_NAME || !consistent {
        return Err(RestoreError::ManifestFormat);
    }
    if manifest.node_did != *expected {
        return Err(RestoreError::ManifestNode);
    }
    Ok((manifest, event))
}

fn manifest_checkpoint(manifest: &Manifest) -> Result<Checkpoint, RestoreError> {
    manifest
        .audit_checkpoint
        .parse()
        .map_err(|_| RestoreError::ManifestFormat)
}

/// Restores a backup into an absent or empty state directory and an empty
/// `keys_dir`, for a node without pods. Equivalent to [`restore_with_pods`]
/// with no pod data destination.
///
/// # Errors
///
/// As for [`restore_with_pods`].
pub fn restore(
    from: &Path,
    state_dir: &Path,
    keys_dir: &Path,
    identity_file: &Path,
    signer_identity_file: &Path,
    expected: &DidNostr,
    now: UnixTime,
) -> Result<RestoreReport, RestoreError> {
    restore_with_pods(
        from,
        state_dir,
        keys_dir,
        None,
        identity_file,
        signer_identity_file,
        expected,
        now,
    )
}

/// Restores a backup into an absent or empty state directory, installs the
/// version 2 keystore into `keys_dir` (every application key disabled at its
/// revision plus one), and, for a backup with pods, installs its pod archive
/// into the empty `pod_data_dir` (E1.16, E2.24, E3b.4). Run it with the node,
/// signer, gate and pod server stopped.
///
/// Both `identity_file` (backup recipients) and `signer_identity_file`
/// (signer export recipients; may be the same file) are required and validated
/// before anything is written.
///
/// # Errors
///
/// One [`RestoreError`] variant per refusal; destinations are untouched and
/// every staging directory removed in every case but one:
/// [`RestoreError::InstalledUnconfirmed`] means the restored state **was
/// installed** and only the final directory sync failed.
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "restore takes the backup, three destinations, two identities, expected node and time, and stages and commits atomically"
)]
pub fn restore_with_pods(
    from: &Path,
    state_dir: &Path,
    keys_dir: &Path,
    pod_data_dir: Option<&Path>,
    identity_file: &Path,
    signer_identity_file: &Path,
    expected: &DidNostr,
    now: UnixTime,
) -> Result<RestoreReport, RestoreError> {
    let has_parent = match state_dir.parent() {
        Some(p) if p.as_os_str().is_empty() => true,
        Some(p) => p.is_dir(),
        None => false,
    };
    if !has_parent {
        return Err(RestoreError::DestinationParentMissing);
    }
    let _lock =
        crate::statelock::StateLock::acquire(state_dir).map_err(RestoreError::StateLocked)?;
    let parent = check_destination(state_dir)?;
    if let Some(pods) = pod_data_dir {
        check_pod_destination(pods)?;
    }
    let identity = read_identity(identity_file, "identity file")?;
    let signer_identity = read_identity(signer_identity_file, "signer identity file")?;
    let listing = check_backup_listing(from)?;
    let has_pod_archive = listing.pod_archive;
    if has_pod_archive && pod_data_dir.is_none() {
        return Err(RestoreError::PodDestinationMissing);
    }

    let staging = parent.join(format!(
        ".stratum-restore-{}",
        fsutil::random_hex(8).map_err(io_step("naming"))?
    ));
    fsutil::create_dir(&staging).map_err(io_step("staging"))?;
    let _guard = DirGuard::new(staging.clone());
    let incoming = staging.join("incoming");
    fsutil::create_dir(&incoming).map_err(io_step("staging"))?;

    let names = listing.names();
    let (manifest, event, backup_checkpoint) = stage_backup(from, &incoming, &names, expected)?;

    let ciphertext = fs::read(incoming.join(BACKUP_KEY)).map_err(io_step("key read"))?;
    let staged =
        import_keystore(&ciphertext, &signer_identity).map_err(RestoreError::KeyDecrypt)?;
    drop(signer_identity);
    if staged.node_did() != *expected {
        return Err(RestoreError::KeyMismatch {
            expected: *expected,
            found: staged.node_did(),
        });
    }
    if listing.sealed {
        unseal(
            &incoming,
            BACKUP_DATABASE_SEALED,
            BACKUP_DATABASE,
            &identity,
            MAX_DATABASE_BYTES,
        )?;
        unseal(
            &incoming,
            BACKUP_CONFIG_SEALED,
            BACKUP_CONFIG,
            &identity,
            max_config_bytes(),
        )?;
    }

    let (config_text, members, snap_keys) =
        check_snapshot(&incoming, &manifest, backup_checkpoint, expected)?;
    if !SignerBridge::keys_match_store(&snap_keys, &staged.keys()) {
        return Err(RestoreError::KeysInconsistent);
    }
    if manifest.pod_archive.is_none() && members > 0 {
        return Err(RestoreError::PodArchiveMissing);
    }

    let pod_staging = match (manifest.pod_archive, pod_data_dir) {
        (Some(facts), Some(pods)) => {
            let dir = pods.join(format!(
                "{POD_STAGING_PREFIX}{}",
                fsutil::random_hex(8).map_err(io_step("naming"))?
            ));
            fsutil::create_dir(&dir).map_err(io_step("pod staging"))?;
            let guard = DirGuard::new(dir.clone());
            let archive =
                fs::File::open(incoming.join(BACKUP_POD_ARCHIVE)).map_err(io_step("pod read"))?;
            podarchive::extract(archive, &identity, &dir, facts)
                .map_err(RestoreError::PodArchive)?;
            fs::remove_file(incoming.join(BACKUP_POD_ARCHIVE)).map_err(io_step("pod staging"))?;
            fsutil::sync_dir(&dir).map_err(io_step("pod staging sync"))?;
            Some((pods, dir, guard))
        }
        _ => None,
    };
    drop(identity);

    let state = staging.join("state");
    fsutil::create_dir(&state).map_err(io_step("staging"))?;
    fs::rename(
        incoming.join(BACKUP_DATABASE),
        state.join(DATABASE_FILE_NAME),
    )
    .map_err(io_step("database install"))?;
    let (checkpoint, members) = finish_staged_store(&state, &event, backup_checkpoint, now)?;
    projection::write(&state, &config_text).map_err(io_step("configuration projection"))?;
    fsutil::sync_dir(&state).map_err(io_step("staging sync"))?;
    fsutil::sync_dir(&staging).map_err(io_step("staging sync"))?;
    fsutil::sync_dir(&parent).map_err(io_step("parent sync"))?;

    // Prepare keys_dir (owner-only 0700 if absent) and install the version 2
    // keystore; StagedKeystore::install_into refuses any non-empty keys_dir
    // (a recipients file alone is allowed).
    let created_keys_dir = !keys_dir.exists();
    if created_keys_dir {
        fsutil::create_dir_all(keys_dir).map_err(io_step("keys directory creation"))?;
    }
    let installed_keys = staged
        .install_into(keys_dir)
        .map_err(RestoreError::Install)?;

    let report = RestoreReport {
        node_did: *expected,
        backup_checkpoint,
        checkpoint,
        members,
    };
    let staged_pods = pod_staging
        .as_ref()
        .map(|(pods, dir, _)| (dir.as_path(), *pods));
    let commit_result = commit(
        staged_pods,
        &state,
        state_dir,
        &parent,
        rename,
        fsutil::sync_dir,
        fsutil::sync_dir,
    );
    match commit_result {
        Ok(Installed::Durable) => Ok(report),
        Ok(Installed::Unconfirmed(source)) => Err(RestoreError::InstalledUnconfirmed {
            report: Box::new(report),
            source,
        }),
        Err(err) => {
            // Roll back installed keystore files (leaving `recipients` untouched).
            let _ = fs::remove_file(keys_dir.join(stratum_signer::KEYS_MARKER_FILE));
            let _ = fs::remove_file(keys_dir.join(expected.to_hex()));
            for key in &installed_keys {
                let _ = fs::remove_file(keys_dir.join(key.pk.to_hex()));
            }
            if created_keys_dir {
                let _ = fs::remove_dir(keys_dir);
            }
            Err(err)
        }
    }
}

/// Copies the listed files of the backup into `incoming` with race-checked
/// opens, checks the manifest signature, the file list, sizes and hashes,
/// and returns the manifest, its event and its checkpoint.
fn stage_backup(
    from: &Path,
    incoming: &Path,
    names: &[&str],
    expected: &DidNostr,
) -> Result<(Manifest, SignedEvent, Checkpoint), RestoreError> {
    let has_pod_archive = names.contains(&BACKUP_POD_ARCHIVE);
    let sealed = names.contains(&BACKUP_DATABASE_SEALED);
    let mut copied = BTreeMap::new();
    for &name in names {
        let rules = ReadRules {
            owner_only: false,
            max_len: max_len_for(name),
        };
        let digest = fsutil::copy_regular(&from.join(name), &incoming.join(name), rules).map_err(
            |reason| match reason {
                ReadFileError::Symlink => RestoreError::Symlink {
                    name: name.to_owned(),
                },
                ReadFileError::NotRegularFile => RestoreError::NotRegularFile {
                    name: name.to_owned(),
                },
                reason => RestoreError::Copy(FileRefusal {
                    name: name.to_owned(),
                    reason,
                }),
            },
        )?;
        copied.insert(name, digest);
    }

    let manifest_bytes =
        fs::read(incoming.join(BACKUP_MANIFEST)).map_err(io_step("manifest read"))?;
    let (manifest, event) = parse_manifest(&manifest_bytes, expected)?;
    // A format 3 manifest lists the encrypted store and configuration; an
    // older one the plaintext files. The listing must be the manifest's.
    if sealed != (manifest.format_version == BACKUP_FORMAT_VERSION_SEALED) {
        return Err(RestoreError::ManifestFiles);
    }
    let mut data_files = if sealed {
        vec![BACKUP_DATABASE_SEALED, BACKUP_CONFIG_SEALED, BACKUP_KEY]
    } else {
        vec![BACKUP_DATABASE, BACKUP_CONFIG, BACKUP_KEY]
    };
    if manifest.pod_archive.is_some() {
        data_files.push(BACKUP_POD_ARCHIVE);
    }
    if manifest.files.len() != data_files.len()
        || data_files
            .iter()
            .any(|name| manifest.files.iter().filter(|f| f.name == *name).count() != 1)
        || has_pod_archive != manifest.pod_archive.is_some()
    {
        return Err(RestoreError::ManifestFiles);
    }
    for entry in &manifest.files {
        let Some((sha256, size)) = copied.get(entry.name.as_str()) else {
            return Err(RestoreError::ManifestFiles);
        };
        if *size != entry.size {
            return Err(RestoreError::SizeMismatch {
                name: entry.name.clone(),
            });
        }
        if *sha256 != entry.sha256 {
            return Err(RestoreError::HashMismatch {
                name: entry.name.clone(),
            });
        }
    }
    let backup_checkpoint = manifest_checkpoint(&manifest)?;
    Ok((manifest, event, backup_checkpoint))
}

/// Prefix of the staging directory a restore unpacks the pod archive into,
/// inside the pod data destination; 16 lowercase hex characters follow.
const POD_STAGING_PREFIX: &str = ".stratum-restore-";

/// Whether `name` is exactly a pod staging directory name.
fn is_pod_staging_name(name: &str) -> bool {
    name.strip_prefix(POD_STAGING_PREFIX).is_some_and(|rest| {
        rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Removes pod staging directories an interrupted restore left in the pod
/// data destination: only entries named exactly like one, that are
/// directories (not symbolic links) owned by the running user.
fn remove_stale_pod_staging(pods: &Path) {
    use std::os::unix::fs::MetadataExt as _;

    let euid = rustix::process::geteuid().as_raw();
    let Ok(entries) = fs::read_dir(pods) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_pod_staging_name) {
            continue;
        }
        let path = entry.path();
        let ours = fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.file_type().is_dir() && meta.uid() == euid);
        if ours && fs::remove_dir_all(&path).is_ok() {
            tracing::warn!(dir = %name.to_string_lossy(), "removed the staging directory of an interrupted restore");
        }
    }
}

/// Checks the pod data destination is an existing, empty directory, after
/// removing what an interrupted restore left there. A destination that is
/// not a directory itself (a symbolic link to one included) is refused
/// before anything is listed or removed through it.
fn check_pod_destination(pods: &Path) -> Result<(), RestoreError> {
    match fs::symlink_metadata(pods) {
        Ok(meta) if meta.file_type().is_dir() => {}
        _ => return Err(RestoreError::PodDestinationNotEmpty),
    }
    remove_stale_pod_staging(pods);
    let mut entries = fs::read_dir(pods).map_err(io_step("pod destination listing"))?;
    if entries.next().is_some() {
        return Err(RestoreError::PodDestinationNotEmpty);
    }
    Ok(())
}

/// Renames every top-level entry of `staged` into `pods`, then removes the
/// empty staging directory and syncs `pods` with `sync_pods`. Returns the
/// installed paths. If any step fails, the entries already moved are
/// removed again with [`roll_back_pods`], so `pods` is as empty as it was.
fn install_pods(
    staged: &Path,
    pods: &Path,
    sync_pods: fn(&Path) -> io::Result<()>,
) -> Result<Vec<PathBuf>, RestoreError> {
    let mut names: Vec<_> = fs::read_dir(staged)
        .map_err(io_step("pod install"))?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<Result<_, _>>()
        .map_err(io_step("pod install"))?;
    names.sort();
    let mut moved = Vec::new();
    for name in names {
        let target = pods.join(&name);
        if let Err(err) = fs::rename(staged.join(&name), &target) {
            roll_back_pods(&moved, pods, sync_pods);
            return Err(io_step("pod install")(err));
        }
        moved.push(target);
    }
    let tail = fs::remove_dir(staged)
        .map_err(io_step("pod install"))
        .and_then(|()| sync_pods(pods).map_err(io_step("pod install sync")));
    if let Err(err) = tail {
        roll_back_pods(&moved, pods, sync_pods);
        return Err(err);
    }
    Ok(moved)
}

/// Removes pod entries a failed commit had installed into `pods`, then
/// syncs `pods`, both best effort: the one rollback for every failure
/// after the first rename.
fn roll_back_pods(installed: &[PathBuf], pods: &Path, sync_pods: fn(&Path) -> io::Result<()>) {
    for path in installed {
        let is_dir = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir());
        let removed = if is_dir {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        if let Err(err) = removed {
            tracing::error!(path = %path.display(), error = %err, "restore rollback could not remove an installed pod entry");
        }
    }
    let _ = sync_pods(pods);
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// The commit: installs the staged pod entries (if any) into the pod data
/// destination, then the staged state directory onto `dest`. If the state
/// install fails, the pod entries just installed are removed again, so
/// both destinations are as they were (the pod destination was empty).
fn commit(
    pods: Option<(&Path, &Path)>,
    state: &Path,
    dest: &Path,
    parent: &Path,
    rename: fn(&Path, &Path) -> io::Result<()>,
    sync_parent: fn(&Path) -> io::Result<()>,
    sync_pods: fn(&Path) -> io::Result<()>,
) -> Result<Installed, RestoreError> {
    let installed_pods = match pods {
        Some((staged, destination)) => install_pods(staged, destination, sync_pods)?,
        None => Vec::new(),
    };
    let installed = install(state, dest, parent, rename, sync_parent);
    if installed.is_err() {
        if let Some((_, destination)) = pods {
            roll_back_pods(&installed_pods, destination, sync_pods);
        }
    }
    installed
}

/// How [`install`] ended once the rename had succeeded.
#[derive(Debug)]
enum Installed {
    /// The parent directory was synced after the rename.
    Durable,
    /// The rename happened, but syncing the parent failed.
    Unconfirmed(io::Error),
}

/// Renames the staged `state` directory onto `dest` (the commit point),
/// then syncs `parent` with `sync_parent`. An error is returned only when
/// the rename itself fails, which leaves `dest` untouched; a failed sync
/// after it is [`Installed::Unconfirmed`], never an error, because `dest`
/// has already changed.
fn install(
    state: &Path,
    dest: &Path,
    parent: &Path,
    rename: fn(&Path, &Path) -> io::Result<()>,
    sync_parent: fn(&Path) -> io::Result<()>,
) -> Result<Installed, RestoreError> {
    rename(state, dest).map_err(io_step("install"))?;
    Ok(match sync_parent(parent) {
        Ok(()) => Installed::Durable,
        Err(err) => Installed::Unconfirmed(err),
    })
}

/// Opens the staged snapshot read-only and checks node, audit chain and
/// configuration against the manifest. Returns the head configuration text,
/// how many members the snapshot holds (none for a Step 1 snapshot), and the
/// undestroyed application keys recorded in the snapshot.
fn check_snapshot(
    incoming: &Path,
    manifest: &Manifest,
    checkpoint: Checkpoint,
    expected: &DidNostr,
) -> Result<(String, usize, Vec<stratum_store::AppKey>), RestoreError> {
    let snap = Store::open_read_only(incoming.join(BACKUP_DATABASE))
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?;
    let node = snap
        .node_did()
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?;
    if node != Some(*expected) {
        return Err(RestoreError::SnapshotNode);
    }
    let tail = snap
        .verify_audit_against(checkpoint)
        .map_err(|err| RestoreError::AuditChain(Some(err)))?;
    if tail != checkpoint {
        return Err(RestoreError::AuditChain(None));
    }
    let head = snap
        .head_revision()
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?;
    if head != manifest.config_revision {
        return Err(RestoreError::ConfigMismatch);
    }
    let text = snap
        .config_text(head)
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?
        .ok_or(RestoreError::ConfigMismatch)?;
    let exported = fs::read(incoming.join(BACKUP_CONFIG)).map_err(io_step("configuration read"))?;
    if exported != text.as_bytes() {
        return Err(RestoreError::ConfigMismatch);
    }
    let members = snap
        .members()
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?
        .len();
    let app_keys = snap
        .undestroyed_app_keys()
        .map_err(|err| RestoreError::Snapshot(err.to_string()))?;
    Ok((text, members, app_keys))
}

/// Expires every challenge, disables every undestroyed application key with
/// reason `restore` at its revision plus one (matching
/// `StagedKeystore::install_into`, E3b.4), and appends the restore record in
/// the staged store; returns the new audit tail and the members it holds.
fn finish_staged_store(
    state: &Path,
    event: &SignedEvent,
    backup_checkpoint: Checkpoint,
    now: UnixTime,
) -> Result<(Checkpoint, Vec<MemberSummary>), RestoreError> {
    let mut store = Store::open(state.join(DATABASE_FILE_NAME))
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    store
        .expire_all_challenges(now, Actor::Operator)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    // The restore's own identifier is the manifest event its record names
    // (review S22): every `key.disabled` record it writes carries it.
    let restore_id = event.id().to_hex();
    let _ = store
        .mark_all_app_keys_restored_with_operation(now, &restore_id)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    // Step 3b-2: no lease survives a restore; each job is requeued or failed
    // by its counted attempts (store report, "Needs the lead" 1).
    let _ = store
        .expire_leases_after_restore(now, &restore_id)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    let mut detail = AuditDetail::new();
    detail.insert("manifest_event".to_owned(), restore_id);
    detail.insert(
        "backup_checkpoint".to_owned(),
        backup_checkpoint.to_string(),
    );
    // The store adds the hold marker: the hold lasts until the administrator
    // releases it (Step 5, 5a), and a configuration apply no longer ends it.
    let checkpoint = store
        .record_restore(now, Actor::Operator, &detail)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    let members =
        member_summaries(&store).map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    Ok((checkpoint, members))
}

/// Why `stratumd verify-restore` failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyRestoreError {
    /// The signer could not be reached or refused a request.
    #[error("signer verification call failed")]
    Signer(#[source] ClientError),
    /// The signer reports a different node DID than expected.
    #[error("signer holds node {found}, not the expected {expected}")]
    WrongNode {
        /// Expected node DID.
        expected: DidNostr,
        /// Node DID reported by the signer.
        found: DidNostr,
    },
    /// The signer reports damaged key records in the restored keystore.
    #[error("signer reports damaged key records: {}", .0.join(", "))]
    DamagedKeys(Vec<String>),
    /// The signer's application keys and the restored store disagree.
    #[error("signer and restored store disagree on application keys")]
    KeysInconsistent,
    /// A restore proof did not verify for the challenged key.
    #[error("restore proof did not verify for {key}")]
    Proof {
        /// The node or application key whose proof failed.
        key: DidNostr,
    },
    /// The backup manifest could not be read.
    #[error("backup manifest could not be read")]
    ManifestFile(#[source] FileRefusal),
    /// The backup manifest is not a valid manifest by the expected node.
    #[error("backup manifest refused")]
    Manifest(#[source] RestoreError),
    /// The store could not be opened or read.
    #[error("store could not be read: {0}")]
    Store(String),
    /// The store records another node.
    #[error("store records another node")]
    StoreNode,
    /// The audit chain fails or does not extend the manifest checkpoint.
    #[error("audit chain does not extend the manifest checkpoint")]
    AuditChain(#[source] AuditError),
    /// A `provisioned`, `active` or `suspended` member has no pod directory
    /// or no root ACL in the pod data directory (E2.24, E3a.8).
    #[error("member {did} has no pod directory or root acl")]
    PodMissing {
        /// The member.
        did: DidNostr,
    },
    /// No pod data directory was given, but the backup holds a pod archive
    /// or the restored store holds a `provisioned`, `active` or `suspended`
    /// member, so the pods cannot be checked.
    #[error(
        "the backup has pods: pass --pod-data-dir with the restored pod data directory to verify them"
    )]
    PodDataDirRequired,
    /// The restore that holds the node was made from another backup, or its
    /// record names none, so this check says nothing about it.
    #[error("the node is held by a restore of another backup, not of the one given")]
    OtherBackup,
    /// Every check passed, but the pass could not be recorded, so the node
    /// cannot be released on it.
    #[error("the checks passed but the pass could not be recorded")]
    Record(#[source] FederationError),
}

/// The result of a successful `verify-restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRestoreReport {
    /// The verified node.
    pub node_did: DidNostr,
    /// The manifest checkpoint the chain extends.
    pub backup_checkpoint: Checkpoint,
    /// The current audit tail.
    pub checkpoint: Checkpoint,
    /// Every member the restored store holds, in key order (E3a.9).
    pub members: Vec<MemberSummary>,
    /// Every restored application key / installation, in installation order
    /// (E3b.4).
    pub installations: Vec<RestoredKeySummary>,
    /// Every installation row of the restored store, with its owner, state
    /// and key reasons, in installation order (contract, Restore).
    pub installation_records: Vec<RestoredInstallation>,
    /// The restore that holds the node, which these checks were made of;
    /// `None` when the node is not held.
    pub held_restore: Option<RestoreRecord>,
}

/// Opens a store for reading. A read-only open is tried first; a WAL
/// database whose shared-memory file is absent needs a read-write handle,
/// which reads only.
fn open_for_reading(path: &Path) -> Result<Store, String> {
    match Store::open_read_only(path) {
        Ok(store) => Ok(store),
        Err(_) if path.is_file() => Store::open(path).map_err(|err| err.to_string()),
        Err(err) => Err(err.to_string()),
    }
}

/// Challenges one key through `signer_admin_socket` and verifies the signed
/// restore proof against `expected_did`.
fn verify_key_challenge(
    signer_admin_socket: &Path,
    key: ChallengeKey,
    expected_did: &DidNostr,
) -> Result<(), VerifyRestoreError> {
    let mut challenge = [0u8; PROOF_CHALLENGE_BYTES];
    getrandom::fill(&mut challenge)
        .map_err(|_| VerifyRestoreError::Proof { key: *expected_did })?;
    let proof = SignerBridge::challenge(signer_admin_socket, key, &challenge)
        .map_err(VerifyRestoreError::Signer)?;
    let reparsed = SignedEvent::from_json(proof.to_json().as_bytes())
        .map_err(|_| VerifyRestoreError::Proof { key: *expected_did })?;
    verify_restore_proof(&reparsed, expected_did, &challenge)
        .map_err(|_| VerifyRestoreError::Proof { key: *expected_did })?;
    Ok(())
}

/// Runs [`verify_restore_with_pods`] and, when it passes on a node held
/// after a restore, records the pass for that restore
/// (`node.restore_verified`). Without that record the administrator's
/// release is refused. Returns the report and the record's audit sequence,
/// which is `None` when the node is not held and nothing was written.
///
/// The store may be in use by a running node. If the node is restored again
/// or released between the checks and the record, nothing is recorded.
///
/// # Errors
///
/// As [`verify_restore_with_pods`], in which case nothing is written, and
/// [`VerifyRestoreError::Record`] when the pass could not be recorded.
pub fn verify_restore_and_record(
    state_dir: &Path,
    signer_admin_socket: &Path,
    expected: &DidNostr,
    backup: &Path,
    pod_data_dir: Option<&Path>,
    now: UnixTime,
) -> Result<(VerifyRestoreReport, Option<u64>), VerifyRestoreError> {
    let report = verify_restore_with_pods(
        state_dir,
        signer_admin_socket,
        expected,
        backup,
        pod_data_dir,
    )?;
    let Some(restore) = &report.held_restore else {
        return Ok((report, None));
    };
    let sequence = Store::open(state_dir.join(DATABASE_FILE_NAME))
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?
        .record_restore_verified(now, restore)
        .map_err(VerifyRestoreError::Record)?;
    Ok((report, Some(sequence)))
}

/// Proves the restored signer holds the node key and every application key
/// recorded in the store, challenges each over `signer-admin.sock`, and
/// verifies that the restored audit chain extends the backup's manifest
/// checkpoint, for a node without pods. Equivalent to
/// [`verify_restore_with_pods`] with no pod data directory.
///
/// # Errors
///
/// One [`VerifyRestoreError`] variant per failed check.
pub fn verify_restore(
    state_dir: &Path,
    signer_admin_socket: &Path,
    expected: &DidNostr,
    backup: &Path,
) -> Result<VerifyRestoreReport, VerifyRestoreError> {
    verify_restore_with_pods(state_dir, signer_admin_socket, expected, backup, None)
}

/// As [`verify_restore`], and, given the pod data directory, checks that
/// every member whose pod the gate serves (`provisioned`, `active` or
/// `suspended`) has its pod directory `pods/<pk>/` and its root ACL
/// `pods/<pk>.acl` (E2.24, E3a.8). The report lists every member with its
/// state and generation (E3a.9) and every restored application key with its
/// installation, owner, state and disable reasons (E3b.4).
///
/// The pod data directory may be left out only when there are no pods to
/// check: the backup's manifest has no pod archive (format 1) and the
/// restored store holds no such member.
///
/// # Errors
///
/// One [`VerifyRestoreError`] variant per failed check, and
/// [`VerifyRestoreError::PodDataDirRequired`] when `pod_data_dir` is `None`
/// but there are pods to check.
pub fn verify_restore_with_pods(
    state_dir: &Path,
    signer_admin_socket: &Path,
    expected: &DidNostr,
    backup: &Path,
    pod_data_dir: Option<&Path>,
) -> Result<VerifyRestoreReport, VerifyRestoreError> {
    let key_list =
        SignerBridge::list_keys_at(signer_admin_socket).map_err(VerifyRestoreError::Signer)?;
    if key_list.node != *expected {
        return Err(VerifyRestoreError::WrongNode {
            expected: *expected,
            found: key_list.node,
        });
    }
    if !key_list.damaged.is_empty() {
        return Err(VerifyRestoreError::DamagedKeys(key_list.damaged));
    }

    let rules = ReadRules {
        owner_only: false,
        max_len: MAX_MANIFEST_BYTES,
    };
    let bytes = fsutil::read_regular(&backup.join(BACKUP_MANIFEST), rules).map_err(|reason| {
        VerifyRestoreError::ManifestFile(FileRefusal {
            name: BACKUP_MANIFEST.to_owned(),
            reason,
        })
    })?;
    let (manifest, event) =
        parse_manifest(&bytes, expected).map_err(VerifyRestoreError::Manifest)?;
    let backup_checkpoint = manifest_checkpoint(&manifest).map_err(VerifyRestoreError::Manifest)?;

    let store =
        open_for_reading(&state_dir.join(DATABASE_FILE_NAME)).map_err(VerifyRestoreError::Store)?;
    let node = store
        .node_did()
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    if node != Some(*expected) {
        return Err(VerifyRestoreError::StoreNode);
    }
    let checkpoint = store
        .verify_audit_against(backup_checkpoint)
        .map_err(VerifyRestoreError::AuditChain)?;
    // The restored chain also extends the checkpoint of every earlier backup
    // of this node, so the backup must be the one this restore was made from.
    let held_restore = store
        .held_restore()
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    if let Some(restore) = &held_restore {
        if restore.manifest_event() != Some(event.id().to_hex().as_str()) {
            return Err(VerifyRestoreError::OtherBackup);
        }
    }

    let undestroyed = store
        .undestroyed_app_keys()
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    if !SignerBridge::list_matches_store(&undestroyed, &key_list.keys) {
        return Err(VerifyRestoreError::KeysInconsistent);
    }

    verify_key_challenge(signer_admin_socket, ChallengeKey::Node, expected)?;
    for key in &undestroyed {
        verify_key_challenge(signer_admin_socket, ChallengeKey::App(key.pk()), &key.pk())?;
    }

    let members = store
        .members()
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    let with_pods: Vec<DidNostr> = members
        .iter()
        .filter(|member| member.state().is_listed())
        .map(stratum_store::Member::did)
        .collect();
    let summaries =
        member_summaries(&store).map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    let every_key = store
        .app_keys()
        .map_err(|err| VerifyRestoreError::Store(err.to_string()))?;
    let mut installations: Vec<RestoredKeySummary> = every_key
        .iter()
        .map(|k| RestoredKeySummary {
            installation_id: k.installation_id().to_owned(),
            pk: k.pk(),
            owner: k.owner(),
            generation: k.generation(),
            enabled: k.is_enabled() && !k.is_destroyed(),
            destroyed: k.is_destroyed(),
            reasons: reason_names(k.reasons()),
        })
        .collect();
    installations.sort_by(|a, b| a.installation_id.cmp(&b.installation_id));
    let installation_records =
        installation_records(&store).map_err(|err| VerifyRestoreError::Store(err.to_string()))?;

    let report = VerifyRestoreReport {
        node_did: *expected,
        backup_checkpoint,
        checkpoint,
        members: summaries,
        installations,
        installation_records,
        held_restore,
    };
    let Some(pods) = pod_data_dir else {
        if manifest.pod_archive.is_some() || !with_pods.is_empty() {
            return Err(VerifyRestoreError::PodDataDirRequired);
        }
        return Ok(report);
    };
    check_pods(pods, with_pods)?;
    Ok(report)
}

/// Checks that each of `members` has its pod directory and root ACL under
/// the pod data directory `pods`.
fn check_pods(pods: &Path, members: Vec<DidNostr>) -> Result<(), VerifyRestoreError> {
    let pods_dir = pods.join(crate::poddata::PODS_DIR);
    for did in members {
        let pk = did.to_hex();
        let dir_ok =
            fs::symlink_metadata(pods_dir.join(&pk)).is_ok_and(|meta| meta.file_type().is_dir());
        let acl_ok = fs::symlink_metadata(pods_dir.join(format!("{pk}.acl")))
            .is_ok_and(|meta| meta.file_type().is_file());
        if !(dir_ok && acl_ok) {
            return Err(VerifyRestoreError::PodMissing { did });
        }
    }
    Ok(())
}

/// Why `stratumd audit verify` failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AuditVerifyError {
    /// The store could not be opened.
    #[error("store could not be opened: {0}")]
    Store(String),
    /// The chain is inconsistent, or does not extend the checkpoint.
    #[error("audit chain verification failed")]
    Chain(#[source] AuditError),
    /// The checkpoint file is not this node's for the day in its name.
    #[error("the checkpoint file was refused")]
    Checkpoint(#[source] crate::checkpoints::CheckpointFileError),
    /// The checkpoint directory could not be listed.
    #[error("the checkpoint directory could not be read")]
    CheckpointDir(#[source] std::io::Error),
    /// The store names no node, so no signature can be checked.
    #[error("the store names no node")]
    NoNode,
}

/// Opens the store in `state_dir` to verify it against checkpoints its node
/// signed.
fn open_signed(
    state_dir: &Path,
) -> Result<(stratum_store::Store, stratum_node_core::DidNostr), AuditVerifyError> {
    let store =
        open_for_reading(&state_dir.join(DATABASE_FILE_NAME)).map_err(AuditVerifyError::Store)?;
    let node = store
        .node_did()
        .map_err(|_| AuditVerifyError::NoNode)?
        .ok_or(AuditVerifyError::NoNode)?;
    Ok((store, node))
}

/// Verifies the audit chain of the store in `state_dir`, and that it extends
/// the position in `file`, a checkpoint the store's own node signed for the
/// day in the file's name. Returns that checkpoint and the tail.
///
/// # Errors
///
/// [`AuditVerifyError::Checkpoint`] when the file is not this node's signed
/// checkpoint for that day, and the errors of [`audit_verify`].
pub fn audit_verify_signed(
    state_dir: &Path,
    file: &Path,
) -> Result<(SignedCheckpoint, Checkpoint), AuditVerifyError> {
    let (store, node) = open_signed(state_dir)?;
    let kept = crate::checkpoints::read_file(file, &node).map_err(AuditVerifyError::Checkpoint)?;
    let tail = store
        .verify_audit_against(kept.position)
        .map_err(AuditVerifyError::Chain)?;
    Ok((kept, tail))
}

/// Verifies the audit chain of the store in `state_dir`, then holds it to
/// every checkpoint file in `dir`, and the files to each other. Returns what
/// was found and the tail; the report's `problems` are for the caller to act
/// on.
///
/// # Errors
///
/// [`AuditVerifyError::CheckpointDir`] when `dir` cannot be listed, and the
/// errors of [`audit_verify`].
pub fn audit_verify_dir(
    state_dir: &Path,
    dir: &Path,
) -> Result<(CheckpointDirReport, Checkpoint), AuditVerifyError> {
    let (store, node) = open_signed(state_dir)?;
    let tail = store.verify_audit().map_err(AuditVerifyError::Chain)?;
    let report = crate::checkpoints::check_dir(&store, state_dir, dir, &node)
        .map_err(AuditVerifyError::CheckpointDir)?;
    Ok((report, tail))
}

/// Verifies the audit chain of the store in `state_dir`, and that it extends
/// `checkpoint` when one is given. Returns the tail.
///
/// # Errors
///
/// [`AuditVerifyError::Store`] when the store cannot be opened, and
/// [`AuditVerifyError::Chain`] naming the first inconsistency.
pub fn audit_verify(
    state_dir: &Path,
    checkpoint: Option<Checkpoint>,
) -> Result<Checkpoint, AuditVerifyError> {
    let store =
        open_for_reading(&state_dir.join(DATABASE_FILE_NAME)).map_err(AuditVerifyError::Store)?;
    match checkpoint {
        Some(cp) => store.verify_audit_against(cp),
        None => store.verify_audit(),
    }
    .map_err(AuditVerifyError::Chain)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::Path;

    use super::{check_pod_destination, commit, install, rename, Installed, RestoreError};

    /// E3a.16: an administrator's archive manifest, signed by the node with
    /// the archive-manifest purpose, is refused as a backup manifest by its
    /// purpose, so an archive can never be restored as a backup. Content
    /// alone would also be refused: the same JSON under the backup purpose
    /// fails as a format.
    #[test]
    fn an_archive_manifest_is_not_a_backup_manifest() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let signer = stratum_signer::NodeSigner::create_or_load(dir.path()).expect("signer");
        let node = signer.node_did();
        let manifest = crate::archive::ArchiveManifest {
            format: crate::archive::ARCHIVE_FORMAT_NAME.to_owned(),
            format_version: crate::archive::ARCHIVE_FORMAT_VERSION,
            node_did: node,
            member: node,
            generation: 1,
            suspension: 1,
            created_at: stratum_node_core::UnixTime::from_secs(1_764_720_000),
            entries: 1,
            bytes: 0,
            archive: crate::backup::ManifestFile {
                name: crate::archive::ARCHIVE_POD_FILE.to_owned(),
                sha256: stratum_node_core::Sha256Digest::from_bytes([0; 32]),
                size: 0,
            },
        };
        let json = serde_json::to_string(&manifest).expect("json");
        let event = signer
            .sign_archive_manifest(&json, manifest.created_at)
            .expect("sign");
        let refused = super::parse_manifest(event.to_json().as_bytes(), &node);
        assert!(
            matches!(refused, Err(RestoreError::ManifestPurpose)),
            "refused as a backup manifest by its purpose: {refused:?}"
        );
        let mislabelled = signer
            .sign_backup_manifest(&json, manifest.created_at)
            .expect("sign");
        let refused = super::parse_manifest(mislabelled.to_json().as_bytes(), &node);
        assert!(
            matches!(refused, Err(RestoreError::ManifestFormat)),
            "archive content under the backup purpose: {refused:?}"
        );
    }

    fn failing_sync(_: &Path) -> io::Result<()> {
        Err(io::Error::other("injected sync failure"))
    }

    fn failing_rename(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::other("injected rename failure"))
    }

    /// E2.24: a failure after staging, at the state install, removes the
    /// pod entries already installed, so both destinations are as they
    /// were.
    #[test]
    fn failed_state_install_rolls_back_the_pods() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let pods = dir.path().join("pods");
        let staged_pods = pods.join(".stratum-restore-test");
        std::fs::create_dir_all(staged_pods.join("pods").join("a")).expect("staged pods");
        std::fs::write(staged_pods.join("pods").join("a.acl"), b"acl").expect("staged acl");
        std::fs::create_dir(staged_pods.join(".server")).expect("staged server dir");
        let staged_state = dir.path().join("staging").join("state");
        std::fs::create_dir_all(&staged_state).expect("staged state");
        let dest = dir.path().join("state");

        let outcome = commit(
            Some((&staged_pods, &pods)),
            &staged_state,
            &dest,
            dir.path(),
            failing_rename,
            |_| Ok(()),
            |_| Ok(()),
        );
        assert!(
            matches!(
                outcome,
                Err(RestoreError::Io {
                    step: "install",
                    ..
                })
            ),
            "refused: {outcome:?}"
        );
        assert!(
            std::fs::read_dir(&pods).expect("list").next().is_none(),
            "pod destination empty again"
        );
        assert!(!dest.exists(), "state destination untouched");

        // The same commit with a working rename installs both.
        std::fs::create_dir_all(staged_pods.join("pods")).expect("staged pods");
        let outcome = commit(
            Some((&staged_pods, &pods)),
            &staged_state,
            &dest,
            dir.path(),
            rename,
            |_| Ok(()),
            |_| Ok(()),
        );
        assert!(
            matches!(outcome, Ok(Installed::Durable)),
            "installed: {outcome:?}"
        );
        assert!(
            pods.join("pods").is_dir() && dest.is_dir(),
            "both installed"
        );
        assert!(!staged_pods.exists(), "pod staging removed");
    }

    /// K03: a failure after every pod entry has moved (here the sync of
    /// the pod destination) takes the same rollback as a failed rename:
    /// the pod destination is empty again and the state destination
    /// untouched, so a retry starts from an empty destination.
    #[test]
    fn failure_after_the_pod_renames_rolls_back_the_pods() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let pods = dir.path().join("pods");
        let staged_pods = pods.join(".stratum-restore-test");
        std::fs::create_dir_all(staged_pods.join("pods").join("a")).expect("staged pods");
        std::fs::write(staged_pods.join("pods").join("a.acl"), b"acl").expect("staged acl");
        std::fs::create_dir(staged_pods.join(".server")).expect("staged server dir");
        let staged_state = dir.path().join("staging").join("state");
        std::fs::create_dir_all(&staged_state).expect("staged state");
        let dest = dir.path().join("state");

        let outcome = commit(
            Some((&staged_pods, &pods)),
            &staged_state,
            &dest,
            dir.path(),
            rename,
            |_| Ok(()),
            failing_sync,
        );
        assert!(
            matches!(
                outcome,
                Err(RestoreError::Io {
                    step: "pod install sync",
                    ..
                })
            ),
            "refused: {outcome:?}"
        );
        let left: Vec<_> = std::fs::read_dir(&pods)
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .filter(|name| name != ".stratum-restore-test")
            .collect();
        assert!(left.is_empty(), "pod destination empty again: {left:?}");
        assert!(!dest.exists(), "state destination untouched");
        assert!(staged_state.is_dir(), "state still staged");
    }

    /// K11: a pod destination that is a symbolic link is refused before
    /// anything is listed or removed through it, so a staging-named
    /// directory in the link's target survives.
    #[test]
    fn symlinked_pod_destination_is_refused_before_cleanup() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let real = dir.path().join("real");
        let staged = real.join(".stratum-restore-0123456789abcdef");
        std::fs::create_dir_all(&staged).expect("staging-named directory");
        let link = dir.path().join("pods");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let refused = check_pod_destination(&link);
        assert!(
            matches!(refused, Err(RestoreError::PodDestinationNotEmpty)),
            "symlinked destination refused: {refused:?}"
        );
        assert!(staged.is_dir(), "nothing removed through the link");
    }

    /// A21: a sync failure after the install rename is reported as
    /// "installed, durability not confirmed", never as a refusal that
    /// would claim the destination is untouched. Before the fix the same
    /// sequence returned `RestoreError::Io { step: "parent sync" }` although
    /// the destination had been replaced. The old code had no seam to inject
    /// the sync failure, so this test could not be run against it.
    #[test]
    fn sync_failure_after_rename_reports_installed() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let staged = dir.path().join(".stratum-restore-test").join("state");
        std::fs::create_dir_all(&staged).expect("staged state");
        std::fs::write(staged.join("stratum.db"), b"restored").expect("staged file");
        let dest = dir.path().join("state");
        std::fs::create_dir(&dest).expect("empty destination");

        let outcome = install(&staged, &dest, dir.path(), rename, failing_sync).expect("renamed");
        assert!(
            matches!(outcome, Installed::Unconfirmed(_)),
            "reported as installed without confirmed durability: {outcome:?}"
        );
        assert_eq!(
            std::fs::read(dest.join("stratum.db")).expect("installed file"),
            b"restored",
            "the destination holds the restored state"
        );
    }

    /// A21: a failed rename leaves the destination untouched and is an
    /// ordinary refusal.
    #[test]
    fn failed_rename_leaves_destination_untouched() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let staged = dir.path().join("missing-state");
        let dest = dir.path().join("state");
        std::fs::create_dir(&dest).expect("destination");
        std::fs::write(dest.join("keep"), b"keep").expect("existing file");
        let outcome = install(&staged, &dest, dir.path(), rename, failing_sync);
        assert!(
            matches!(
                outcome,
                Err(RestoreError::Io {
                    step: "install",
                    ..
                })
            ),
            "refused before the commit point: {outcome:?}"
        );
        assert_eq!(
            std::fs::read(dest.join("keep")).expect("kept"),
            b"keep",
            "destination untouched"
        );
    }
}
