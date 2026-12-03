//! Offline commands that act on a state directory with no server running:
//! `restore` (E1.16), `verify-restore` and `audit verify` (E1.14).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use stratum_node_core::{DidNostr, SignedEvent, UnixTime};
use stratum_signer::{
    import_encrypted, verify_backup_manifest, verify_restore_proof, ImportError, KeystoreError,
    NodeSigner, PqIdentity, VerifyEventError,
};
use stratum_store::{Actor, AuditDetail, AuditError, Checkpoint, Store};
use zeroize::Zeroizing;

use crate::backup::{
    Manifest, BACKUP_CONFIG, BACKUP_DATABASE, BACKUP_FILES, BACKUP_FORMAT_NAME,
    BACKUP_FORMAT_VERSION, BACKUP_KEY, BACKUP_MANIFEST,
};
use crate::boot::DATABASE_FILE_NAME;
use crate::fsutil::{self, DirGuard, ReadFileError, ReadRules};
use crate::projection;

/// Audit action appended to a store by `stratumd restore`.
pub const RESTORED_ACTION: &str = "node.restored";

/// Largest manifest file accepted.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// Largest encrypted keystore accepted.
const MAX_KEY_BYTES: u64 = 1024 * 1024;
/// Largest database snapshot accepted.
const MAX_DATABASE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// Largest identity file accepted.
const MAX_IDENTITY_BYTES: u64 = 16 * 1024;
/// Length of the random restore-proof challenge.
const PROOF_CHALLENGE_BYTES: usize = 32;

/// Why a file in a backup or an identity file was refused.
#[derive(Debug, thiserror::Error)]
#[error("{name}: {reason}")]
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
    /// The key could not be installed in staging.
    #[error("key could not be installed")]
    Install(#[source] KeystoreError),
    /// The staged store could not be prepared.
    #[error("staged store could not be prepared: {0}")]
    StagedStore(String),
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
}

fn io_step(step: &'static str) -> impl FnOnce(io::Error) -> RestoreError {
    move |source| RestoreError::Io { step, source }
}

/// Reads and parses a `0600` identity file holding `AGE-SECRET-KEY-PQ-1…`.
fn read_identity(path: &Path) -> Result<PqIdentity, RestoreError> {
    let rules = ReadRules {
        owner_only: true,
        max_len: MAX_IDENTITY_BYTES,
    };
    let bytes = Zeroizing::new(fsutil::read_regular(path, rules).map_err(|reason| {
        RestoreError::IdentityFile(FileRefusal {
            name: "identity file".to_owned(),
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

/// Lists the backup directory and checks it holds exactly the fixed regular
/// files.
fn check_backup_listing(from: &Path) -> Result<(), RestoreError> {
    let meta = fs::symlink_metadata(from).map_err(|_| RestoreError::BackupNotDirectory)?;
    if !meta.file_type().is_dir() {
        return Err(RestoreError::BackupNotDirectory);
    }
    let mut seen = Vec::new();
    for entry in fs::read_dir(from).map_err(io_step("backup listing"))? {
        let entry = entry.map_err(io_step("backup listing"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !BACKUP_FILES.contains(&name.as_str()) {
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
    for name in BACKUP_FILES {
        if !seen.iter().any(|s| s == name) {
            return Err(RestoreError::MissingFile {
                name: name.to_owned(),
            });
        }
    }
    Ok(())
}

fn max_len_for(name: &str) -> u64 {
    match name {
        BACKUP_MANIFEST => MAX_MANIFEST_BYTES,
        BACKUP_KEY => MAX_KEY_BYTES,
        BACKUP_CONFIG => u64::try_from(stratum_node_config::MAX_DOCUMENT_BYTES).unwrap_or(u64::MAX),
        _ => MAX_DATABASE_BYTES,
    }
}

/// Parses `manifest.json` bytes, checks the signature is by `expected` and
/// returns the manifest and the event.
fn parse_manifest(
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
    if manifest.format != BACKUP_FORMAT_NAME || manifest.format_version != BACKUP_FORMAT_VERSION {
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

/// Restores a backup into an absent or empty state directory.
///
/// See the crate documentation for the procedure. `now` stamps the restore
/// audit record.
///
/// The rename of the staged state directory onto the destination is the
/// commit point. Before it, the staged directory and the parent directory
/// are synced, so a failure there leaves the destination untouched; after
/// it, the parent is synced once more to make the rename durable.
///
/// # Errors
///
/// One [`RestoreError`] variant per refusal; the destination is untouched
/// and the staging directory removed in every case but one:
/// [`RestoreError::InstalledUnconfirmed`] means the restored state **was
/// installed** and only the final directory sync failed.
pub fn restore(
    from: &Path,
    state_dir: &Path,
    identity_file: &Path,
    expected: &DidNostr,
    now: UnixTime,
) -> Result<RestoreReport, RestoreError> {
    let parent = check_destination(state_dir)?;
    let identity = read_identity(identity_file)?;
    check_backup_listing(from)?;

    let staging = parent.join(format!(
        ".stratum-restore-{}",
        fsutil::random_hex(8).map_err(io_step("naming"))?
    ));
    fsutil::create_dir(&staging).map_err(io_step("staging"))?;
    let _guard = DirGuard::new(staging.clone());
    let incoming = staging.join("incoming");
    fsutil::create_dir(&incoming).map_err(io_step("staging"))?;

    let mut copied = BTreeMap::new();
    for name in BACKUP_FILES {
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
    let data_files = [BACKUP_DATABASE, BACKUP_CONFIG, BACKUP_KEY];
    if manifest.files.len() != data_files.len()
        || data_files
            .iter()
            .any(|name| manifest.files.iter().filter(|f| f.name == *name).count() != 1)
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

    let ciphertext = fs::read(incoming.join(BACKUP_KEY)).map_err(io_step("key read"))?;
    let staged = import_encrypted(&ciphertext, &identity).map_err(RestoreError::KeyDecrypt)?;
    drop(identity);
    if staged.node_did() != *expected {
        return Err(RestoreError::KeyMismatch {
            expected: *expected,
            found: staged.node_did(),
        });
    }

    let config_text = check_snapshot(&incoming, &manifest, backup_checkpoint, expected)?;

    let state = staging.join("state");
    fsutil::create_dir(&state).map_err(io_step("staging"))?;
    fs::rename(
        incoming.join(BACKUP_DATABASE),
        state.join(DATABASE_FILE_NAME),
    )
    .map_err(io_step("database install"))?;
    staged.install_into(&state).map_err(RestoreError::Install)?;
    let checkpoint = finish_staged_store(&state, &event, backup_checkpoint, now)?;
    projection::write(&state, &config_text).map_err(io_step("configuration projection"))?;
    fsutil::sync_dir(&state).map_err(io_step("staging sync"))?;
    fsutil::sync_dir(&staging).map_err(io_step("staging sync"))?;
    fsutil::sync_dir(&parent).map_err(io_step("parent sync"))?;

    let report = RestoreReport {
        node_did: *expected,
        backup_checkpoint,
        checkpoint,
    };
    match install(&state, state_dir, &parent, fsutil::sync_dir)? {
        Installed::Durable => Ok(report),
        Installed::Unconfirmed(source) => Err(RestoreError::InstalledUnconfirmed {
            report: Box::new(report),
            source,
        }),
    }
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
    sync_parent: fn(&Path) -> io::Result<()>,
) -> Result<Installed, RestoreError> {
    fs::rename(state, dest).map_err(io_step("install"))?;
    Ok(match sync_parent(parent) {
        Ok(()) => Installed::Durable,
        Err(err) => Installed::Unconfirmed(err),
    })
}

/// Opens the staged snapshot read-only and checks node, audit chain and
/// configuration against the manifest. Returns the head configuration text.
fn check_snapshot(
    incoming: &Path,
    manifest: &Manifest,
    checkpoint: Checkpoint,
    expected: &DidNostr,
) -> Result<String, RestoreError> {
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
    Ok(text)
}

/// Expires every challenge and appends the restore record in the staged
/// store; returns the new audit tail.
fn finish_staged_store(
    state: &Path,
    event: &SignedEvent,
    backup_checkpoint: Checkpoint,
    now: UnixTime,
) -> Result<Checkpoint, RestoreError> {
    let mut store = Store::open(state.join(DATABASE_FILE_NAME))
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    store
        .expire_all_challenges(now, Actor::Operator)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))?;
    let mut detail = AuditDetail::new();
    detail.insert("manifest_event".to_owned(), event.id().to_hex());
    detail.insert(
        "backup_checkpoint".to_owned(),
        backup_checkpoint.to_string(),
    );
    store
        .append_audit(now, Actor::Operator, RESTORED_ACTION, &detail)
        .map_err(|err| RestoreError::StagedStore(err.to_string()))
}

/// Why `stratumd verify-restore` failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyRestoreError {
    /// The key could not be loaded for the expected DID.
    #[error("node key does not load for the expected node")]
    Keystore(#[source] KeystoreError),
    /// The restore proof could not be made.
    #[error("restore proof could not be signed")]
    Sign(#[source] stratum_signer::SignError),
    /// The restore proof did not verify for the expected DID.
    #[error("restore proof does not verify for the expected node")]
    Proof,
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

/// Proves the restored key signs for `expected` and that the restored audit
/// chain extends the backup's manifest checkpoint.
///
/// # Errors
///
/// One [`VerifyRestoreError`] variant per failed check.
pub fn verify_restore(
    state_dir: &Path,
    expected: &DidNostr,
    backup: &Path,
    now: UnixTime,
) -> Result<VerifyRestoreReport, VerifyRestoreError> {
    let signer =
        NodeSigner::load_expecting(state_dir, expected).map_err(VerifyRestoreError::Keystore)?;
    let mut challenge = [0u8; PROOF_CHALLENGE_BYTES];
    getrandom::fill(&mut challenge).map_err(|_| VerifyRestoreError::Proof)?;
    let proof = signer
        .sign_restore_proof(&challenge, now)
        .map_err(VerifyRestoreError::Sign)?;
    let reparsed = SignedEvent::from_json(proof.to_json().as_bytes())
        .map_err(|_| VerifyRestoreError::Proof)?;
    verify_restore_proof(&reparsed, expected, &challenge).map_err(|_| VerifyRestoreError::Proof)?;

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
    let (manifest, _) = parse_manifest(&bytes, expected).map_err(VerifyRestoreError::Manifest)?;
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
    Ok(VerifyRestoreReport {
        node_did: *expected,
        backup_checkpoint,
        checkpoint,
    })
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

    use super::{install, Installed, RestoreError};

    fn failing_sync(_: &Path) -> io::Result<()> {
        Err(io::Error::other("injected sync failure"))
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

        let outcome = install(&staged, &dest, dir.path(), failing_sync).expect("renamed");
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
        let outcome = install(&staged, &dest, dir.path(), failing_sync);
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
