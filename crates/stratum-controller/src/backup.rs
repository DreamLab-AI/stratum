//! Building a backup directory (E1.15) and the manifest format it carries.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stratum_node_core::{DidNostr, Revision, SignedEvent, UnixTime};
use stratum_signer::{NodeSigner, PqRecipient};
use stratum_store::{Checkpoint, Store};

// The configuration crate refuses recipient lists the signer cannot encrypt
// to. The two limits are separate constants in separate crates; this fails
// the build if they ever differ.
const _: () = assert!(
    stratum_node_config::MAX_BACKUP_RECIPIENTS == stratum_signer::MAX_BACKUP_RECIPIENTS,
    "the configuration and signer recipient limits differ"
);

use crate::boot::BACKUP_STAGING_PREFIX;
use crate::fsutil::{self, DirGuard};

/// Prefix of a finished backup directory's name:
/// `backup-<unix time>-<8 lowercase hex>`. Its staging directory carries
/// [`BACKUP_STAGING_PREFIX`] in front.
pub(crate) const BACKUP_DIR_PREFIX: &str = "backup-";

/// Version of the backup directory format and its manifest.
pub const BACKUP_FORMAT_VERSION: u32 = 1;

/// The `format` string every manifest carries.
pub const BACKUP_FORMAT_NAME: &str = "stratum-backup";

/// File name of the database snapshot in a backup.
pub const BACKUP_DATABASE: &str = "stratum.db";
/// File name of the exported head configuration in a backup.
pub const BACKUP_CONFIG: &str = "stratum.toml";
/// File name of the `age`-encrypted keystore in a backup.
pub const BACKUP_KEY: &str = "node-key.age";
/// File name of the signed manifest in a backup.
pub const BACKUP_MANIFEST: &str = "manifest.json";

/// Every file a backup directory holds, and nothing else.
pub const BACKUP_FILES: [&str; 4] = [BACKUP_DATABASE, BACKUP_CONFIG, BACKUP_KEY, BACKUP_MANIFEST];

/// Audit action recorded for a completed backup.
pub const BACKUP_CREATED_ACTION: &str = "backup.created";

/// Audit action recorded, once per operation, for a refused backup.
pub const BACKUP_REFUSED_ACTION: &str = "backup.refused";

/// A step of the backup procedure at which a test can inject a failure,
/// to show that an interrupted run leaves no partial backup directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BackupStage {
    /// After the staging directory is created, before the snapshot.
    Snapshot,
    /// After the snapshot, before the configuration export.
    Config,
    /// After the configuration export, before the key export.
    Key,
    /// After the key export, before the manifest is signed and written.
    Manifest,
    /// After every file is staged and synced, before the rename into place.
    Rename,
}

/// One file entry of a [`Manifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    /// The file name inside the backup directory.
    pub name: String,
    /// Lowercase hex SHA-256 of the file content.
    pub sha256: stratum_node_core::Sha256Digest,
    /// Size in bytes.
    pub size: u64,
}

/// The backup manifest: the content of the signed NIP-78 event stored as
/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Always [`BACKUP_FORMAT_NAME`].
    pub format: String,
    /// Always [`BACKUP_FORMAT_VERSION`] for backups this crate writes.
    pub format_version: u32,
    /// The node the backup belongs to.
    pub node_did: DidNostr,
    /// When the backup was made.
    pub created_at: UnixTime,
    /// The head configuration revision inside the snapshot.
    pub config_revision: Revision,
    /// The snapshot's audit tail, as `<seq>:<hex>`, read from the snapshot.
    pub audit_checkpoint: String,
    /// The other three files with their hashes and sizes, in fixed order.
    pub files: Vec<ManifestFile>,
}

/// Why a backup could not be made. The staging directory is removed in
/// every case.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackupError {
    /// A configured recipient is not a post-quantum `age` recipient.
    #[error("configured backup recipient is not usable")]
    Recipient,
    /// A filesystem step failed.
    #[error("backup {step} failed")]
    Io {
        /// The step that failed.
        step: &'static str,
        /// The cause.
        #[source]
        source: io::Error,
    },
    /// The snapshot could not be written.
    #[error("database snapshot failed")]
    Snapshot(#[source] stratum_store::SnapshotError),
    /// The snapshot could not be opened or read back.
    #[error("snapshot could not be read back")]
    SnapshotRead(String),
    /// The snapshot's audit chain does not verify.
    #[error("snapshot audit chain does not verify")]
    SnapshotAudit(#[source] stratum_store::AuditError),
    /// The key could not be exported.
    #[error("key export failed")]
    Export(#[source] stratum_signer::ExportError),
    /// The manifest could not be signed.
    #[error("manifest signing failed")]
    Sign(#[source] stratum_signer::SignError),
    /// A failure injected by a test at the named stage.
    #[error("injected failure at {0:?}")]
    Injected(BackupStage),
}

/// A finished backup directory.
#[derive(Debug)]
pub(crate) struct CreatedBackup {
    pub(crate) path: PathBuf,
    pub(crate) manifest: SignedEvent,
    pub(crate) checkpoint: Checkpoint,
}

fn io_step(step: &'static str) -> impl FnOnce(io::Error) -> BackupError {
    move |source| BackupError::Io { step, source }
}

fn fault(configured: Option<BackupStage>, here: BackupStage) -> Result<(), BackupError> {
    if configured == Some(here) {
        Err(BackupError::Injected(here))
    } else {
        Ok(())
    }
}

/// What the snapshot itself says: node, head revision, head text, audit tail.
struct SnapshotFacts {
    node: DidNostr,
    head: Revision,
    text: String,
    checkpoint: Checkpoint,
}

fn read_snapshot(path: &Path) -> Result<SnapshotFacts, BackupError> {
    let snap =
        Store::open_read_only(path).map_err(|err| BackupError::SnapshotRead(err.to_string()))?;
    let node = snap
        .node_did()
        .map_err(|err| BackupError::SnapshotRead(err.to_string()))?
        .ok_or_else(|| BackupError::SnapshotRead("snapshot records no node".to_owned()))?;
    let head = snap
        .head_revision()
        .map_err(|err| BackupError::SnapshotRead(err.to_string()))?;
    let text = snap
        .config_text(head)
        .map_err(|err| BackupError::SnapshotRead(err.to_string()))?
        .ok_or_else(|| BackupError::SnapshotRead("snapshot has no configuration".to_owned()))?;
    let checkpoint = snap.verify_audit().map_err(BackupError::SnapshotAudit)?;
    Ok(SnapshotFacts {
        node,
        head,
        text,
        checkpoint,
    })
}

/// Builds `<backup_dir>/backup-<now>-<8 hex>/` from `store` and `signer`.
///
/// Everything is written in `<backup_dir>/.staging-backup-…`, synced, and
/// renamed into place, then the backup directory is synced. On any error the
/// staging directory is removed, so no partial backup directory remains.
pub(crate) fn create(
    store: &Store,
    signer: &NodeSigner,
    backup_dir: &Path,
    recipients: &[PqRecipient],
    now: UnixTime,
    injected: Option<BackupStage>,
) -> Result<CreatedBackup, BackupError> {
    fsutil::create_dir_all(backup_dir).map_err(io_step("directory creation"))?;
    let name = format!(
        "{BACKUP_DIR_PREFIX}{}-{}",
        now.as_secs(),
        fsutil::random_hex(4).map_err(io_step("naming"))?
    );
    let staging = backup_dir.join(format!("{BACKUP_STAGING_PREFIX}{name}"));
    fsutil::create_dir(&staging).map_err(io_step("staging"))?;
    let mut guard = DirGuard::new(staging.clone());

    fault(injected, BackupStage::Snapshot)?;
    let db_path = staging.join(BACKUP_DATABASE);
    store
        .snapshot_into(&db_path)
        .map_err(BackupError::Snapshot)?;
    let facts = read_snapshot(&db_path)?;
    if facts.node != signer.node_did() {
        return Err(BackupError::SnapshotRead(
            "snapshot names another node".to_owned(),
        ));
    }

    fault(injected, BackupStage::Config)?;
    fsutil::write_new(&staging.join(BACKUP_CONFIG), facts.text.as_bytes())
        .map_err(io_step("configuration export"))?;

    fault(injected, BackupStage::Key)?;
    let ciphertext = signer
        .export_encrypted(recipients)
        .map_err(BackupError::Export)?;
    fsutil::write_new(&staging.join(BACKUP_KEY), &ciphertext).map_err(io_step("key export"))?;

    fault(injected, BackupStage::Manifest)?;
    let mut files = Vec::with_capacity(3);
    for file in [BACKUP_DATABASE, BACKUP_CONFIG, BACKUP_KEY] {
        let (sha256, size) = fsutil::hash_file(&staging.join(file)).map_err(io_step("hashing"))?;
        files.push(ManifestFile {
            name: file.to_owned(),
            sha256,
            size,
        });
    }
    let manifest = Manifest {
        format: BACKUP_FORMAT_NAME.to_owned(),
        format_version: BACKUP_FORMAT_VERSION,
        node_did: facts.node,
        created_at: now,
        config_revision: facts.head,
        audit_checkpoint: facts.checkpoint.to_string(),
        files,
    };
    let json = serde_json::to_string(&manifest)
        .map_err(|err| io_step("manifest encoding")(io::Error::other(err)))?;
    let event = signer
        .sign_backup_manifest(&json, now)
        .map_err(BackupError::Sign)?;
    fsutil::write_new(&staging.join(BACKUP_MANIFEST), event.to_json().as_bytes())
        .map_err(io_step("manifest write"))?;
    fsutil::sync_dir(&staging).map_err(io_step("staging sync"))?;

    fault(injected, BackupStage::Rename)?;
    let path = backup_dir.join(&name);
    std::fs::rename(&staging, &path).map_err(io_step("rename"))?;
    guard.disarm();
    if let Err(err) = fsutil::sync_dir(backup_dir) {
        let _ = std::fs::remove_dir_all(&path);
        return Err(io_step("directory sync")(err));
    }
    Ok(CreatedBackup {
        path,
        manifest: event,
        checkpoint: facts.checkpoint,
    })
}
