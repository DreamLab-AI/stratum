//! The administrator's archive of one suspended member (E3a.16) and
//! `stratumd verify-archive`.
//!
//! An archive is one directory, `<backup_dir>/archive-<unix time>-<8 hex>/`,
//! holding exactly two files:
//!
//! | File | Content |
//! |---|---|
//! | [`ARCHIVE_POD_FILE`] | The member's pod data under `pods/` as a tar stream, compressed with zstd and encrypted with `age` to the backup recipients: the format and code of a backup's pod archive. |
//! | [`ARCHIVE_MANIFEST`] | A NIP-78 event signed by the node whose content is an [`ArchiveManifest`]: node, key, generation, suspension number, entry count, unpacked bytes, and the encrypted file's SHA-256 and size. |
//!
//! It is built in `<backup_dir>/.staging-archive-…` and renamed into place;
//! a start removes stale staging directories as it does a backup's. The
//! archive's reference is the manifest event's ID, which the store records
//! against the member's generation and suspension number.
//!
//! The manifest is signed with the signer's archive-manifest purpose
//! (`stratum/archive-manifest/v1`), which never verifies as a backup
//! manifest nor a backup manifest as it, so restore refuses an archive and
//! `verify-archive` refuses a backup. Its `format` is
//! [`ARCHIVE_FORMAT_NAME`] and its fields also differ from a backup
//! manifest's.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use stratum_node_core::{DidNostr, EventId, Sha256Digest, SignedEvent, UnixTime};
use stratum_signer::client::ClientError;
use stratum_signer::wire;
use stratum_signer::{verify_archive_manifest, PqRecipient, VerifyEventError};

use crate::backup::ManifestFile;
use crate::boot::BACKUP_STAGING_PREFIX;
use crate::fsutil::{self, DirGuard, ReadFileError, ReadRules};
use crate::podarchive::{self, PodArchiveError, PodArchiveFacts, Scope, Sink};
use crate::restore::FileRefusal;
use crate::signer_client::SignerBridge;

/// Prefix of an archive directory's name: `archive-<unix time>-<8 hex>`.
/// Its staging directory carries [`BACKUP_STAGING_PREFIX`] in front.
pub const ARCHIVE_DIR_PREFIX: &str = "archive-";

/// File name of the encrypted pod data in an archive.
pub const ARCHIVE_POD_FILE: &str = "pod.tar.zst.age";

/// File name of the signed manifest in an archive.
pub const ARCHIVE_MANIFEST: &str = "manifest.json";

/// Every file an archive directory holds, and nothing else.
pub const ARCHIVE_FILES: [&str; 2] = [ARCHIVE_POD_FILE, ARCHIVE_MANIFEST];

/// The `format` string of every archive manifest.
pub const ARCHIVE_FORMAT_NAME: &str = "stratum-member-archive";

/// The version of the archive format this crate writes.
pub const ARCHIVE_FORMAT_VERSION: u32 = 1;

/// Largest archive manifest accepted.
const MAX_ARCHIVE_MANIFEST_BYTES: u64 = 64 * 1024;

/// Largest encrypted pod file accepted: 4 TiB, as for a backup's pod
/// archive. The manifest states the exact size. Creation refuses a larger
/// file too, so no archive is recorded that `verify-archive` would refuse
/// (review R31).
const MAX_ARCHIVE_POD_BYTES: u64 = 4 << 40;

/// The content of an archive's signed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveManifest {
    /// Always [`ARCHIVE_FORMAT_NAME`].
    pub format: String,
    /// Always [`ARCHIVE_FORMAT_VERSION`] for archives this crate writes.
    pub format_version: u32,
    /// The node that took the archive.
    pub node_did: DidNostr,
    /// The member whose pod data it holds.
    pub member: DidNostr,
    /// The member's generation when it was taken.
    pub generation: u64,
    /// The suspension number it was taken in.
    pub suspension: u64,
    /// When it was taken.
    pub created_at: UnixTime,
    /// Directories and regular files in the archive, `pods/` included.
    pub entries: u64,
    /// Total bytes of the regular files, unpacked.
    pub bytes: u64,
    /// The encrypted file's name, SHA-256 and size.
    pub archive: ManifestFile,
}

/// A finished archive directory.
#[derive(Debug)]
pub(crate) struct CreatedArchive {
    pub(crate) path: PathBuf,
    pub(crate) manifest: SignedEvent,
    pub(crate) facts: PodArchiveFacts,
}

/// What one archive is taken of and with.
pub(crate) struct ArchiveJob<'a> {
    pub(crate) signer: &'a SignerBridge,
    pub(crate) pod_data_dir: &'a Path,
    pub(crate) member: DidNostr,
    pub(crate) generation: u64,
    pub(crate) suspension: u64,
    /// Confirms, once the pod data has been read, hashed and signed and
    /// immediately before the archive is renamed into place, that the gate
    /// which drained is still drained and untainted; the error is the
    /// reason it is not.
    pub(crate) still_quiet: &'a dyn Fn() -> Result<(), String>,
}

/// Why an archive could not be taken. The staging directory is removed in
/// every case.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum ArchiveError {
    #[error("archive {step} failed")]
    Io {
        step: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("pod data could not be archived")]
    Pod(#[source] PodArchiveError),
    #[error("archive manifest could not be signed")]
    Sign(#[source] ClientError),
    /// The gate did not stay drained while the pod data was read.
    #[error("the gate did not stay quiet during the archive: {0}")]
    GateUnavailable(String),
    /// The encrypted file is larger than `verify-archive` accepts.
    #[error("the encrypted archive is {0} bytes, more than the 4 TiB verify-archive accepts")]
    TooLarge(u64),
}

/// Refuses an encrypted file `verify-archive` would refuse for its size.
fn check_size(size: u64) -> Result<(), ArchiveError> {
    if size > MAX_ARCHIVE_POD_BYTES {
        Err(ArchiveError::TooLarge(size))
    } else {
        Ok(())
    }
}

fn io_step(step: &'static str) -> impl FnOnce(io::Error) -> ArchiveError {
    move |source| ArchiveError::Io { step, source }
}

/// Builds `<backup_dir>/archive-<now>-<8 hex>/` for `job`.
pub(crate) fn create(
    job: &ArchiveJob<'_>,
    backup_dir: &Path,
    recipients: &[PqRecipient],
    now: UnixTime,
) -> Result<CreatedArchive, ArchiveError> {
    fsutil::create_dir_all(backup_dir).map_err(io_step("directory creation"))?;
    let name = format!(
        "{ARCHIVE_DIR_PREFIX}{}-{}",
        now.as_secs(),
        fsutil::random_hex(4).map_err(io_step("naming"))?
    );
    let staging = backup_dir.join(format!("{BACKUP_STAGING_PREFIX}{name}"));
    fsutil::create_dir(&staging).map_err(io_step("staging"))?;
    let mut guard = DirGuard::new(staging.clone());

    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(fsutil::FILE_MODE)
        .open(staging.join(ARCHIVE_POD_FILE))
        .map_err(io_step("pod archive"))?;
    let facts = podarchive::write_member(job.pod_data_dir, &job.member, file, recipients)
        .map_err(ArchiveError::Pod)?;

    let (sha256, size) =
        fsutil::hash_file(&staging.join(ARCHIVE_POD_FILE)).map_err(io_step("hashing"))?;
    check_size(size)?;
    let wire_manifest = wire::ArchiveManifest {
        format: ARCHIVE_FORMAT_NAME.to_owned(),
        format_version: ARCHIVE_FORMAT_VERSION,
        node_did: job.signer.node_did(),
        member: job.member,
        generation: job.generation,
        suspension: job.suspension,
        created_at: now,
        entries: facts.entries,
        bytes: facts.bytes,
        archive: wire::ManifestFile {
            name: ARCHIVE_POD_FILE.to_owned(),
            sha256,
            size,
        },
    };
    let event = job
        .signer
        .sign_archive_manifest(wire_manifest)
        .map_err(ArchiveError::Sign)?;
    fsutil::write_new(&staging.join(ARCHIVE_MANIFEST), event.to_json().as_bytes())
        .map_err(io_step("manifest write"))?;
    fsutil::sync_dir(&staging).map_err(io_step("staging sync"))?;
    let path = backup_dir.join(&name);
    // The last check before publishing, as a backup does (review R30).
    (job.still_quiet)().map_err(ArchiveError::GateUnavailable)?;
    fs::rename(&staging, &path).map_err(io_step("rename"))?;
    guard.disarm();
    if let Err(err) = fsutil::sync_dir(backup_dir) {
        let _ = fs::remove_dir_all(&path);
        return Err(io_step("directory sync")(err));
    }
    Ok(CreatedArchive {
        path,
        manifest: event,
        facts,
    })
}

/// Why `stratumd verify-archive` refused an archive.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyArchiveError {
    /// The path is not a directory (a symbolic link is refused).
    #[error("archive path is not a directory")]
    NotDirectory,
    /// The directory holds a file that is not part of an archive.
    #[error("archive directory holds an unexpected entry: {name}")]
    UnknownFile {
        /// The entry's name.
        name: String,
    },
    /// A file an archive must hold is missing.
    #[error("archive directory lacks {name}")]
    MissingFile {
        /// The missing name.
        name: String,
    },
    /// A file could not be read as a regular file.
    #[error("archive file refused")]
    File(#[source] FileRefusal),
    /// The identity file could not be read or parsed.
    #[error("identity file refused")]
    Identity(#[source] crate::restore::RestoreError),
    /// The manifest is not a signed event of the expected purpose.
    #[error("archive manifest is not a signed archive manifest")]
    ManifestSignature,
    /// The manifest was signed by another key.
    #[error("archive manifest was signed by {found}, not the expected node {expected}")]
    ManifestSigner {
        /// The node expected.
        expected: DidNostr,
        /// The signer found.
        found: DidNostr,
    },
    /// The manifest's content is not an archive manifest of a known
    /// version for the expected node and file.
    #[error("archive manifest format is not supported")]
    ManifestFormat,
    /// The archive is not of the member the caller named.
    #[error("archive holds member {found}, not {expected}")]
    MemberMismatch {
        /// The member named.
        expected: DidNostr,
        /// The member in the manifest.
        found: DidNostr,
    },
    /// The encrypted file's SHA-256 or size differs from the manifest's.
    #[error("archive file does not match the manifest's hash and size")]
    HashMismatch,
    /// The encrypted stream, its extraction limits or its counts failed.
    #[error("archive content refused")]
    Content(#[source] PodArchiveError),
}

/// What `stratumd verify-archive` confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyArchiveReport {
    /// The archive's reference: the manifest event's ID.
    pub reference: EventId,
    /// The verified manifest.
    pub manifest: ArchiveManifest,
}

/// Verifies an archive directory (E3a.16) without unpacking it to disk.
///
/// Checks, in order: the directory holds exactly [`ARCHIVE_FILES`] as
/// regular files (links refused); the manifest is an archive-manifest
/// signature by `expected_node` whose content is an [`ArchiveManifest`] of
/// [`ARCHIVE_FORMAT_VERSION`] naming that node and [`ARCHIVE_POD_FILE`],
/// and, given `expected_member`, that member; then, reading the encrypted
/// file once, that it decrypts with the identity in `identity_file` (a
/// `0600` file holding `AGE-SECRET-KEY-PQ-1…`) as one complete,
/// authenticated stream that ends where the file ends, that every entry
/// passes Step 2's extraction limits
/// (only directories and regular files, no escaping or repeated path, at
/// most the manifest's entry and byte counts) and lies within the member's
/// pod data, that the entry and byte counts equal the manifest's, and that
/// the bytes read have the manifest's SHA-256 and size.
///
/// # Errors
///
/// One [`VerifyArchiveError`] variant per refusal.
pub fn verify_archive(
    archive_dir: &Path,
    identity_file: &Path,
    expected_node: &DidNostr,
    expected_member: Option<&DidNostr>,
) -> Result<VerifyArchiveReport, VerifyArchiveError> {
    check_listing(archive_dir)?;
    let refusal = |name: &str| {
        let name = name.to_owned();
        move |reason: ReadFileError| VerifyArchiveError::File(FileRefusal { name, reason })
    };
    let bytes = fsutil::read_regular(
        &archive_dir.join(ARCHIVE_MANIFEST),
        ReadRules {
            owner_only: false,
            max_len: MAX_ARCHIVE_MANIFEST_BYTES,
        },
    )
    .map_err(refusal(ARCHIVE_MANIFEST))?;
    let (manifest, event) = parse_manifest(&bytes, expected_node)?;
    if let Some(member) = expected_member {
        if *member != manifest.member {
            return Err(VerifyArchiveError::MemberMismatch {
                expected: *member,
                found: manifest.member,
            });
        }
    }
    let identity = crate::restore::read_identity(identity_file, "identity file")
        .map_err(VerifyArchiveError::Identity)?;
    let (file, length) = fsutil::open_regular(
        &archive_dir.join(ARCHIVE_POD_FILE),
        ReadRules {
            owner_only: false,
            max_len: MAX_ARCHIVE_POD_BYTES,
        },
    )
    .map_err(refusal(ARCHIVE_POD_FILE))?;
    if length != manifest.archive.size {
        return Err(VerifyArchiveError::HashMismatch);
    }
    let tally = Arc::new(Mutex::new(Tally::default()));
    let reader = Hashing {
        inner: io::BufReader::new(file),
        tally: Arc::clone(&tally),
    };
    let pk = manifest.member.to_hex();
    podarchive::extract_into(
        reader,
        &identity,
        Sink::Discard,
        Scope::Member(&pk),
        PodArchiveFacts {
            entries: manifest.entries,
            bytes: manifest.bytes,
        },
    )
    .map_err(VerifyArchiveError::Content)?;
    let tally = std::mem::take(&mut *tally.lock().unwrap_or_else(PoisonError::into_inner));
    let digest = Sha256Digest::from_bytes(tally.hasher.finalize().into());
    // Every byte of the file must have passed through the decryption: bytes
    // after the end of the `age` stream would otherwise go unhashed.
    if tally.size != length || digest != manifest.archive.sha256 {
        return Err(VerifyArchiveError::HashMismatch);
    }
    Ok(VerifyArchiveReport {
        reference: event.id(),
        manifest,
    })
}

/// The bytes read so far and their running hash.
#[derive(Default)]
struct Tally {
    hasher: Sha256,
    size: u64,
}

/// A reader that hashes and counts every byte it passes on, so the file
/// is hashed and decrypted in one read.
struct Hashing<R> {
    inner: R,
    tally: Arc<Mutex<Tally>>,
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let mut tally = self.tally.lock().unwrap_or_else(PoisonError::into_inner);
        tally.hasher.update(buf.get(..n).unwrap_or_default());
        tally.size = tally
            .size
            .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }
}

/// Checks the archive directory holds exactly [`ARCHIVE_FILES`], each a
/// regular file.
fn check_listing(dir: &Path) -> Result<(), VerifyArchiveError> {
    let meta = fs::symlink_metadata(dir).map_err(|_| VerifyArchiveError::NotDirectory)?;
    if !meta.file_type().is_dir() {
        return Err(VerifyArchiveError::NotDirectory);
    }
    let mut seen = Vec::new();
    let entries = fs::read_dir(dir).map_err(|_| VerifyArchiveError::NotDirectory)?;
    for entry in entries {
        let entry = entry.map_err(|_| VerifyArchiveError::NotDirectory)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !ARCHIVE_FILES.contains(&name.as_str()) {
            return Err(VerifyArchiveError::UnknownFile { name });
        }
        seen.push(name);
    }
    for name in ARCHIVE_FILES {
        if !seen.iter().any(|s| s == name) {
            return Err(VerifyArchiveError::MissingFile {
                name: name.to_owned(),
            });
        }
    }
    Ok(())
}

/// Parses an archive manifest's bytes and checks its signer and format.
fn parse_manifest(
    bytes: &[u8],
    expected: &DidNostr,
) -> Result<(ArchiveManifest, SignedEvent), VerifyArchiveError> {
    let event = SignedEvent::from_json(bytes).map_err(|_| VerifyArchiveError::ManifestSignature)?;
    let content = verify_archive_manifest(&event, expected).map_err(|err| match err {
        VerifyEventError::WrongSigner { expected, found } => {
            VerifyArchiveError::ManifestSigner { expected, found }
        }
        _ => VerifyArchiveError::ManifestSignature,
    })?;
    let manifest: ArchiveManifest =
        serde_json::from_str(content).map_err(|_| VerifyArchiveError::ManifestFormat)?;
    if manifest.format != ARCHIVE_FORMAT_NAME
        || manifest.format_version != ARCHIVE_FORMAT_VERSION
        || manifest.node_did != *expected
        || manifest.archive.name != ARCHIVE_POD_FILE
    {
        return Err(VerifyArchiveError::ManifestFormat);
    }
    Ok((manifest, event))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use stratum_node_core::{NostrSecretKey, UnixTime};
    use stratum_signer::{Custody, PqRecipient};

    use super::{
        check_size, create, ArchiveError, ArchiveJob, ARCHIVE_MANIFEST, MAX_ARCHIVE_POD_BYTES,
    };
    use crate::boot::BACKUP_STAGING_PREFIX;
    use crate::signer_client::SignerBridge;

    /// Review R30: the last gate check runs after the pod data is hashed and
    /// the manifest signed and written, immediately before the rename; a
    /// failure there publishes nothing and leaves no staging directory.
    #[test]
    fn r30_the_gate_is_checked_last_before_publishing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("temporary directory");
        let keys = dir.path().join("keys");
        std::fs::create_dir(&keys).expect("keys directory");
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700))
            .expect("chmod keys directory");
        let custody = std::sync::Arc::new(Custody::open(&keys).expect("custody"));
        let node_did = custody.node_did();
        let boot = custody.boot();
        let admin_sock = dir.path().join("signer-admin.sock");
        let app_sock = dir.path().join("signer-app.sock");
        let server = stratum_signer::server::Server::start(
            &custody,
            stratum_signer::server::bind_socket(&admin_sock).expect("admin sock"),
            stratum_signer::server::bind_socket(&app_sock).expect("app sock"),
        )
        .expect("signer server");
        let signer = SignerBridge::new(admin_sock, node_did, Some(boot));
        let identity = age::pq::Identity::generate();
        let recipient: PqRecipient = identity.to_public().to_string().parse().expect("recipient");
        let member = NostrSecretKey::from_hex(&"11".repeat(32))
            .expect("fixed key")
            .public();
        let pods = dir.path().join("data").join("pods");
        std::fs::create_dir_all(pods.join(member.to_hex())).expect("pod");
        std::fs::write(pods.join(member.to_hex()).join("x"), b"x").expect("file");
        let backups = dir.path().join("backups");
        let manifest_written = Cell::new(None);
        let still_quiet = || {
            let staged = std::fs::read_dir(&backups)
                .expect("backup directory")
                .map(|entry| entry.expect("entry").path())
                .find(|path| {
                    path.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with(BACKUP_STAGING_PREFIX))
                })
                .expect("a staging directory");
            manifest_written.set(Some(staged.join(ARCHIVE_MANIFEST).is_file()));
            Err("the gate changed".to_owned())
        };
        let job = ArchiveJob {
            signer: &signer,
            pod_data_dir: &dir.path().join("data"),
            member,
            generation: 1,
            suspension: 1,
            still_quiet: &still_quiet,
        };
        let result = create(&job, &backups, &[recipient], UnixTime::from_secs(1_000));
        assert!(
            matches!(&result, Err(ArchiveError::GateUnavailable(reason)) if reason == "the gate changed"),
            "refused: {result:?}"
        );
        assert_eq!(
            manifest_written.get(),
            Some(true),
            "checked after the manifest was signed and written"
        );
        assert_eq!(
            std::fs::read_dir(&backups).expect("listing").count(),
            0,
            "nothing published, staging removed"
        );
        server.shutdown();
    }

    /// Review R31: creation refuses a ciphertext larger than verification
    /// accepts, and accepts exactly the limit.
    #[test]
    fn r31_creation_shares_the_verification_size_limit() {
        assert!(
            check_size(MAX_ARCHIVE_POD_BYTES).is_ok(),
            "4 TiB is accepted"
        );
        assert!(
            matches!(
                check_size(MAX_ARCHIVE_POD_BYTES + 1),
                Err(ArchiveError::TooLarge(size)) if size == MAX_ARCHIVE_POD_BYTES + 1
            ),
            "one byte more is refused"
        );
    }
}
