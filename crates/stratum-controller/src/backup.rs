//! Building a backup directory (E1.15) and the manifest format it carries.

use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stratum_node_core::{DidNostr, Revision, SignedEvent, UnixTime};
use stratum_signer::client::ClientError;
use stratum_signer::wire;
use stratum_signer::PqRecipient;
use stratum_store::{AppKey, Checkpoint, Store};

// The configuration crate refuses recipient lists the signer cannot encrypt
// to. The two limits are separate constants in separate crates; this fails
// the build if they ever differ.
const _: () = assert!(
    stratum_node_config::MAX_BACKUP_RECIPIENTS == stratum_signer::MAX_BACKUP_RECIPIENTS,
    "the configuration and signer recipient limits differ"
);

use crate::boot::BACKUP_STAGING_PREFIX;
use crate::fsutil::{self, DirGuard};
use crate::podarchive::{self, PodArchiveError, PodArchiveFacts};
use crate::signer_client::SignerBridge;

/// Prefix of a finished backup directory's name:
/// `backup-<unix time>-<8 lowercase hex>`. Its staging directory carries
/// [`BACKUP_STAGING_PREFIX`] in front.
pub(crate) const BACKUP_DIR_PREFIX: &str = "backup-";

/// Whether `rest` is `<unix time>-<8 lowercase hex>`: 1 to 20 decimal digits,
/// `-` and 8 lowercase hex digits. The one grammar behind both the names of
/// finished backups ([`is_backup_name`]) and the staging names the boot
/// sweep removes, so the two cannot drift.
pub(crate) fn is_stamp(rest: &str) -> bool {
    let Some((time, suffix)) = rest.split_once('-') else {
        return false;
    };
    (1..=20).contains(&time.len())
        && time.bytes().all(|b| b.is_ascii_digit())
        && suffix.len() == 8
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `name` is exactly a name the node gives a published backup:
/// [`BACKUP_DIR_PREFIX`], the Unix time as [`create`] writes it (decimal, no
/// leading zero, fits 64 bits) and 8 lowercase hex digits. Anything else,
/// an empty string, `.`, `..`, a name with a slash or a NUL, a staging or
/// deleting name, an archive, is not a backup name.
pub(crate) fn is_backup_name(name: &str) -> bool {
    parse_backup_name(name).is_some()
}

/// The Unix time inside a backup name that satisfies [`is_backup_name`].
pub(crate) fn parse_backup_name(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(BACKUP_DIR_PREFIX)?;
    if !is_stamp(rest) {
        return None;
    }
    let (time, _) = rest.split_once('-')?;
    if time.len() > 1 && time.starts_with('0') {
        return None;
    }
    time.parse().ok()
}

/// Version of the backup directory format and its manifest when the node
/// runs without pods: the Step 1 format, unchanged.
pub const BACKUP_FORMAT_VERSION: u32 = 1;

/// Version of the backup format when it holds a pod archive: the Step 1
/// files plus [`BACKUP_POD_ARCHIVE`], and the manifest's `pod_archive`.
pub const BACKUP_FORMAT_VERSION_PODS: u32 = 2;

/// Version of the backup format this crate writes (Step 3b-1, review S43):
/// the store snapshot and the configuration are `age`-encrypted to the
/// backup recipients ([`BACKUP_DATABASE_SEALED`], [`BACKUP_CONFIG_SEALED`]),
/// the keystore is the signer's export to its own recipients
/// ([`BACKUP_KEY`]), and a node with pods adds [`BACKUP_POD_ARCHIVE`] and
/// the manifest's `pod_archive`. Restore still reads formats
/// [`BACKUP_FORMAT_VERSION`] and [`BACKUP_FORMAT_VERSION_PODS`].
pub const BACKUP_FORMAT_VERSION_SEALED: u32 = 3;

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
/// File name of the store snapshot in a format 3 backup, `age`-encrypted
/// to the backup recipients.
pub const BACKUP_DATABASE_SEALED: &str = "stratum.db.age";
/// File name of the exported head configuration in a format 3 backup,
/// `age`-encrypted to the backup recipients.
pub const BACKUP_CONFIG_SEALED: &str = "stratum.toml.age";

/// Every file a format 1 backup directory (no pods) holds, and nothing else.
pub const BACKUP_FILES: [&str; 4] = [BACKUP_DATABASE, BACKUP_CONFIG, BACKUP_KEY, BACKUP_MANIFEST];

/// Every file a format 3 backup directory holds besides
/// [`BACKUP_POD_ARCHIVE`], and nothing else.
pub const BACKUP_FILES_SEALED: [&str; 4] = [
    BACKUP_DATABASE_SEALED,
    BACKUP_CONFIG_SEALED,
    BACKUP_KEY,
    BACKUP_MANIFEST,
];

/// Prefix of the plaintext store snapshot a backup writes in the state
/// directory, beside the live database, before encrypting it into the
/// staging directory. It is removed on every path; a crash can leave one,
/// which the next start removes.
pub(crate) const SNAPSHOT_SCRATCH_PREFIX: &str = ".backup-snapshot-";

/// File name of the pod data archive in a backup of a node with pods: a tar
/// stream of the whole pod data directory, compressed with zstd and
/// encrypted with `age` to the backup recipients.
pub const BACKUP_POD_ARCHIVE: &str = "pods.tar.zst.age";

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
    /// After the key export, before the pod archive (nodes with pods only).
    PodArchive,
    /// After the key export (and pod archive), before the manifest is signed
    /// and written.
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
    /// [`BACKUP_FORMAT_VERSION_SEALED`] for backups this crate writes;
    /// [`BACKUP_FORMAT_VERSION`] or [`BACKUP_FORMAT_VERSION_PODS`] for older
    /// ones.
    pub format_version: u32,
    /// The node the backup belongs to.
    pub node_did: DidNostr,
    /// When the backup was made.
    pub created_at: UnixTime,
    /// The head configuration revision inside the snapshot.
    pub config_revision: Revision,
    /// The snapshot's audit tail, as `<seq>:<hex>`, read from the snapshot.
    pub audit_checkpoint: String,
    /// The other files with their hashes and sizes, in fixed order: the
    /// store, the configuration and the keystore, then
    /// [`BACKUP_POD_ARCHIVE`] on a node with pods. Format 3 names the store
    /// and configuration [`BACKUP_DATABASE_SEALED`] and
    /// [`BACKUP_CONFIG_SEALED`]; formats 1 and 2 name them
    /// [`BACKUP_DATABASE`] and [`BACKUP_CONFIG`].
    pub files: Vec<ManifestFile>,
    /// With a pod archive only: how many entries and bytes it holds.
    /// Restore stops at these figures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_archive: Option<PodArchiveFacts>,
    /// The public values of the signer's export recipients the keystore
    /// file is encrypted to, copied from the export answer (review S07).
    /// Empty, and not serialised, in manifests written before Step 3b.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keystore_recipients: Vec<String>,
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
    /// Startup key reconciliation has not completed cleanly yet (E3b.4).
    #[error("key reconciliation has not completed")]
    KeyReconcilePending,
    /// The signer has no post-quantum export recipients configured (E3b.4).
    #[error("no export recipients configured on signer")]
    NoSignerRecipients,
    /// The signer's exported key set disagrees with the store snapshot (E3b.4).
    #[error("signer key set disagrees with store snapshot")]
    KeysInconsistent,
    /// The key could not be exported from the signer.
    #[error("key export failed")]
    Export(#[source] ClientError),
    /// The manifest could not be signed by the signer.
    #[error("manifest signing failed")]
    Sign(#[source] ClientError),
    /// The pod data archive could not be written.
    #[error("pod archive failed")]
    PodArchive(#[source] PodArchiveError),
    /// The store snapshot or the configuration could not be encrypted to
    /// the backup recipients.
    #[error("encryption to the backup recipients failed")]
    Seal(#[source] stratum_signer::ExportError),
    /// A failure injected by a test at the named stage.
    #[error("injected failure at {0:?}")]
    Injected(BackupStage),
    /// After the pod archive was built, the gate that drained was no longer
    /// the gate reporting, or no longer drained, or tainted (E2.23).
    #[error("the gate did not stay quiet during the backup: {0}")]
    GateUnavailable(String),
}

/// A finished backup directory.
#[derive(Debug)]
pub(crate) struct CreatedBackup {
    pub(crate) path: PathBuf,
    pub(crate) manifest: SignedEvent,
    pub(crate) checkpoint: Checkpoint,
    pub(crate) pod_archive: Option<PodArchiveFacts>,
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

/// What the snapshot itself says: node, head revision, head text, audit tail
/// and undestroyed application keys.
struct SnapshotFacts {
    node: DidNostr,
    head: Revision,
    text: String,
    checkpoint: Checkpoint,
    undestroyed_keys: Vec<AppKey>,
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
    let undestroyed_keys = snap
        .undestroyed_app_keys()
        .map_err(|err| BackupError::SnapshotRead(err.to_string()))?;
    Ok(SnapshotFacts {
        node,
        head,
        text,
        checkpoint,
        undestroyed_keys,
    })
}

/// Removes a file when dropped, unless disarmed.
struct FileGuard(Option<PathBuf>);

impl Drop for FileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Encrypts everything `source` yields to `recipients` into the new `0600`
/// file `dest`, with the signer crate's `age` stream writer (the pod
/// archive's), and syncs it.
fn seal_into(
    mut source: impl io::Read,
    dest: &Path,
    recipients: &[PqRecipient],
) -> Result<(), BackupError> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(fsutil::FILE_MODE)
        .open(dest)
        .map_err(io_step("encryption"))?;
    let mut writer =
        stratum_signer::ArchiveWriter::new(file, recipients).map_err(BackupError::Seal)?;
    io::copy(&mut source, &mut writer).map_err(io_step("encryption"))?;
    let file = writer.finish().map_err(io_step("encryption"))?;
    file.sync_all().map_err(io_step("encryption"))?;
    Ok(())
}

/// Removes plaintext snapshots an interrupted backup left in the state
/// directory (names starting [`SNAPSHOT_SCRATCH_PREFIX`], regular files
/// only).
pub(crate) fn clean_snapshot_scratch(state_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(state_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else { continue };
        if !text.starts_with(SNAPSHOT_SCRATCH_PREFIX) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => {
                    tracing::warn!(file = %text, "removed the snapshot of an interrupted backup");
                }
                Err(err) => {
                    tracing::error!(
                        file = %text,
                        error = %err,
                        "could not remove the snapshot of an interrupted backup"
                    );
                }
            }
        }
    }
}

/// What a backup is built from.
pub(crate) struct Sources<'a> {
    /// Writes the store snapshot to the given path (`VACUUM INTO`).
    pub(crate) snapshot: &'a dyn Fn(&Path) -> Result<(), stratum_store::SnapshotError>,
    /// Where the plaintext snapshot is written before it is encrypted: the
    /// state directory, beside the live database, so the backup volume
    /// never holds the store unencrypted.
    pub(crate) scratch_dir: &'a Path,
    pub(crate) signer: &'a SignerBridge,
    /// The pod data directory, for a node with pods.
    pub(crate) pod_data_dir: Option<&'a Path>,
    /// For a node with pods: confirms, once every file is staged and
    /// before the rename publishes the backup, that the gate which drained
    /// is still drained and untainted; the error is the reason it is not.
    pub(crate) still_quiet: Option<&'a dyn Fn() -> Result<(), String>>,
    /// A test's callback for each stage reached.
    pub(crate) hook: Option<&'a (dyn Fn(BackupStage) + Send + Sync)>,
}

/// Builds `<backup_dir>/backup-<now>-<8 hex>/` from `sources`.
///
/// Everything is written in `<backup_dir>/.staging-backup-…`, synced, and
/// renamed into place, then the backup directory is synced. On any error the
/// staging directory is removed, so no partial backup directory remains.
/// The store snapshot is taken into `sources.scratch_dir`, read back,
/// encrypted to `recipients` into the staging directory and removed; the
/// configuration is encrypted the same way (contract, Restore: "the store,
/// configuration and pod data to the backup recipients"). With a pod data
/// directory the backup also holds [`BACKUP_POD_ARCHIVE`]. The manifest is
/// format [`BACKUP_FORMAT_VERSION_SEALED`].
#[expect(
    clippy::too_many_lines,
    reason = "sequential backup staging steps with rollback on failure"
)]
pub(crate) fn create(
    sources: &Sources<'_>,
    backup_dir: &Path,
    recipients: &[PqRecipient],
    now: UnixTime,
    injected: Option<BackupStage>,
) -> Result<CreatedBackup, BackupError> {
    let signer = sources.signer;
    if !signer.is_reconciled() {
        return Err(BackupError::KeyReconcilePending);
    }
    let at = |stage: BackupStage| {
        if let Some(hook) = sources.hook {
            hook(stage);
        }
        fault(injected, stage)
    };
    fsutil::create_dir_all(backup_dir).map_err(io_step("directory creation"))?;
    let name = format!(
        "{BACKUP_DIR_PREFIX}{}-{}",
        now.as_secs(),
        fsutil::random_hex(4).map_err(io_step("naming"))?
    );
    let staging = backup_dir.join(format!("{BACKUP_STAGING_PREFIX}{name}"));
    fsutil::create_dir(&staging).map_err(io_step("staging"))?;
    let mut guard = DirGuard::new(staging.clone());

    at(BackupStage::Snapshot)?;
    let scratch = sources.scratch_dir.join(format!(
        "{SNAPSHOT_SCRATCH_PREFIX}{}",
        fsutil::random_hex(8).map_err(io_step("naming"))?
    ));
    let mut scratch_guard = FileGuard(Some(scratch.clone()));
    (sources.snapshot)(&scratch).map_err(BackupError::Snapshot)?;
    let facts = read_snapshot(&scratch)?;
    if facts.node != signer.node_did() {
        return Err(BackupError::SnapshotRead(
            "snapshot names another node".to_owned(),
        ));
    }
    let snapshot_file = std::fs::File::open(&scratch).map_err(io_step("snapshot read"))?;
    seal_into(
        snapshot_file,
        &staging.join(BACKUP_DATABASE_SEALED),
        recipients,
    )?;
    drop(scratch_guard.0.take());
    std::fs::remove_file(&scratch).map_err(io_step("snapshot removal"))?;

    at(BackupStage::Config)?;
    seal_into(
        facts.text.as_bytes(),
        &staging.join(BACKUP_CONFIG_SEALED),
        recipients,
    )?;

    at(BackupStage::Key)?;
    let exported = signer.export().map_err(|err| match &err {
        ClientError::Refused { code, .. } if code == wire::codes::NO_RECIPIENTS => {
            BackupError::NoSignerRecipients
        }
        _ => BackupError::Export(err),
    })?;
    if exported.node != facts.node
        || !SignerBridge::keys_match_store(&facts.undestroyed_keys, &exported.keys)
    {
        return Err(BackupError::KeysInconsistent);
    }
    let ciphertext =
        stratum_signer::client::decode_ciphertext(&exported).map_err(BackupError::Export)?;
    fsutil::write_new(&staging.join(BACKUP_KEY), &ciphertext).map_err(io_step("key export"))?;

    let mut names = vec![BACKUP_DATABASE_SEALED, BACKUP_CONFIG_SEALED, BACKUP_KEY];
    let pod_archive = match sources.pod_data_dir {
        Some(pod_data_dir) => {
            at(BackupStage::PodArchive)?;
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(fsutil::FILE_MODE)
                .open(staging.join(BACKUP_POD_ARCHIVE))
                .map_err(io_step("pod archive"))?;
            let facts = podarchive::write(pod_data_dir, file, recipients)
                .map_err(BackupError::PodArchive)?;
            names.push(BACKUP_POD_ARCHIVE);
            Some(facts)
        }
        None => None,
    };

    at(BackupStage::Manifest)?;
    let mut files = Vec::with_capacity(names.len());
    for file in names {
        let (sha256, size) = fsutil::hash_file(&staging.join(file)).map_err(io_step("hashing"))?;
        files.push(wire::ManifestFile {
            name: file.to_owned(),
            sha256,
            size,
        });
    }
    let wire_manifest = wire::BackupManifest {
        format: BACKUP_FORMAT_NAME.to_owned(),
        format_version: BACKUP_FORMAT_VERSION_SEALED,
        node_did: facts.node,
        created_at: now,
        config_revision: facts.head,
        audit_checkpoint: facts.checkpoint.to_string(),
        files,
        pod_archive: pod_archive.map(|p| wire::PodArchiveFacts {
            entries: p.entries,
            bytes: p.bytes,
        }),
        keystore_recipients: exported.recipients,
    };
    let event = signer
        .sign_backup_manifest(wire_manifest)
        .map_err(BackupError::Sign)?;
    fsutil::write_new(&staging.join(BACKUP_MANIFEST), event.to_json().as_bytes())
        .map_err(io_step("manifest write"))?;
    fsutil::sync_dir(&staging).map_err(io_step("staging sync"))?;

    at(BackupStage::Rename)?;
    if let Some(still_quiet) = sources.still_quiet {
        still_quiet().map_err(BackupError::GateUnavailable)?;
    }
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
        pod_archive,
    })
}

#[cfg(test)]
mod tests {
    use super::{is_backup_name, parse_backup_name};

    #[test]
    fn backup_names_are_exactly_the_names_the_node_gives() {
        for good in [
            "backup-0-00000000",
            "backup-1-deadbeef",
            "backup-1764720000-0123abcd",
            "backup-18446744073709551615-ffffffff",
        ] {
            assert!(is_backup_name(good), "is a backup name: {good}");
        }
        assert_eq!(
            parse_backup_name("backup-1764720000-0123abcd"),
            Some(1_764_720_000)
        );
        for bad in [
            "",
            ".",
            "..",
            "/",
            "backup-",
            "backup-1-",
            "backup--deadbeef",
            "backup-1-DEADBEEF",
            "backup-1-deadbee",
            "backup-1-deadbeeff",
            "backup-01-deadbeef",
            "backup-00-deadbeef",
            "backup-1x-deadbeef",
            "backup-18446744073709551616-deadbeef",
            "backup-123456789012345678901-deadbeef",
            "backup-1-deadbeef/",
            "/backup-1-deadbeef",
            "./backup-1-deadbeef",
            "../backup-1-deadbeef",
            "backup-1-deadbeef/..",
            "backup-1\0-deadbeef",
            "backup-1-deadbeef\0",
            " backup-1-deadbeef",
            "backup-1-deadbeef ",
            ".staging-backup-1-deadbeef",
            ".deleting-backup-1-deadbeef",
            "archive-1-deadbeef",
            "Backup-1-deadbeef",
            "backup-1-deadbeef\n",
            "backup-１-deadbeef",
        ] {
            assert!(!is_backup_name(bad), "is not a backup name: {bad:?}");
        }
    }
}
