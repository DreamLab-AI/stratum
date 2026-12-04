//! The pod data archive inside a backup (E2.22, E2.24): the whole pod data
//! directory as a tar stream, compressed with zstd and encrypted with `age`
//! to the backup recipients.
//!
//! Tar and zstd come from the `tar` and `zstd` crates; encryption from
//! `stratum-signer`'s [`ArchiveWriter`] and [`ArchiveReader`]. Writing
//! archives only directories and regular files (anything else fails the
//! backup, so every backup can be restored) under paths relative to the
//! data directory, with modes `0700` and `0600`.
//!
//! Extraction treats the archive as hostile even though its ciphertext hash
//! is covered by the signed manifest: it accepts only regular files and
//! directories, refuses an absolute path, a `..` or `.` component and a
//! repeated name, stops at [`MAX_POD_ENTRIES`] entries or the byte count the
//! manifest states, creates every file exclusively without following links,
//! and reads the encrypted stream to its end so the final chunk is
//! authenticated, refusing more than a tar record of zero padding after
//! the tar stream. Everything is written into a staging directory the caller
//! removes on failure.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use stratum_signer::{
    ArchiveReader, ArchiveWriter, ExportError, ImportError, PqIdentity, PqRecipient,
};

use crate::fsutil::{DIR_MODE, FILE_MODE};

/// The most entries a pod archive may hold (E2.24).
pub const MAX_POD_ENTRIES: u64 = 1_000_000;

/// The zstd compression level of the archive.
const ZSTD_LEVEL: i32 = 3;

/// The largest zstd window the decoder accepts: 2^27 bytes, zstd's own
/// default decoding limit, set explicitly so a hostile frame cannot demand
/// more memory.
const ZSTD_WINDOW_LOG_MAX: u32 = 27;

/// The most decompressed bytes that may follow the end of the tar stream:
/// one tar record (twenty 512-byte blocks), the most zero padding a tar
/// writer adds after its end-of-archive marker. Every one must be zero.
const MAX_TRAILING_BYTES: u64 = 10_240;

/// What a pod archive holds, recorded in the signed manifest and enforced
/// on extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PodArchiveFacts {
    /// Directories and regular files in the archive.
    pub entries: u64,
    /// Total bytes of the regular files.
    pub bytes: u64,
}

/// Why a pod archive could not be written or extracted.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PodArchiveError {
    /// Reading the pod data or writing the archive failed.
    #[error("pod archive i/o failed")]
    Io(#[source] io::Error),
    /// The archive could not be encrypted.
    #[error("pod archive could not be encrypted")]
    Encrypt(#[source] ExportError),
    /// The archive could not be decrypted, or its ciphertext is damaged.
    #[error("pod archive could not be decrypted")]
    Decrypt(#[source] ImportError),
    /// The pod data holds something other than a directory or a regular
    /// file (a symbolic link, socket, device or FIFO); it is not archived.
    #[error("pod data holds an entry that is not a regular file or directory: {0}")]
    UnsupportedEntry(String),
    /// An archive entry is not a regular file or a directory.
    #[error("archive entry is not a regular file or directory")]
    EntryType,
    /// An archive entry's path is absolute, empty, or has a `.` or `..`
    /// component, so it would land outside the destination.
    #[error("archive entry path escapes the destination")]
    EntryPath,
    /// Two archive entries have the same name.
    #[error("archive entry name is repeated")]
    DuplicateEntry,
    /// The archive holds more entries than allowed or than the manifest
    /// states.
    #[error("archive holds too many entries")]
    TooManyEntries,
    /// The archive's files total more bytes than the manifest states.
    #[error("archive holds more bytes than the manifest states")]
    TooManyBytes,
    /// The archive holds fewer entries or bytes than the manifest states.
    #[error("archive does not match the manifest's entry and byte counts")]
    FactsMismatch,
    /// The tar or zstd stream is malformed.
    #[error("archive stream is malformed")]
    Malformed,
}

/// Writes `pod_data_dir` as an encrypted archive to `output`.
pub(crate) fn write(
    pod_data_dir: &Path,
    output: File,
    recipients: &[PqRecipient],
) -> Result<PodArchiveFacts, PodArchiveError> {
    let encrypted =
        ArchiveWriter::new(BufWriter::new(output), recipients).map_err(PodArchiveError::Encrypt)?;
    let compressed = zstd::Encoder::new(encrypted, ZSTD_LEVEL).map_err(PodArchiveError::Io)?;
    let mut builder = tar::Builder::new(compressed);
    builder.follow_symlinks(false);
    let mut facts = PodArchiveFacts {
        entries: 0,
        bytes: 0,
    };
    append_dir(&mut builder, pod_data_dir, Path::new(""), &mut facts)?;
    let compressed = builder.into_inner().map_err(PodArchiveError::Io)?;
    let encrypted = compressed.finish().map_err(PodArchiveError::Io)?;
    let buffered = encrypted.finish().map_err(PodArchiveError::Io)?;
    let file = buffered
        .into_inner()
        .map_err(|err| PodArchiveError::Io(err.into_error()))?;
    file.sync_all().map_err(PodArchiveError::Io)?;
    Ok(facts)
}

fn header(kind: tar::EntryType, size: u64, mode: u32, mtime: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header
}

fn mtime(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// Appends the children of `dir` (relative name `relative`) in name order.
fn append_dir<W: Write>(
    builder: &mut tar::Builder<W>,
    dir: &Path,
    relative: &Path,
    facts: &mut PodArchiveFacts,
) -> Result<(), PodArchiveError> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .map_err(PodArchiveError::Io)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<Result<_, _>>()
        .map_err(PodArchiveError::Io)?;
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let rel = relative.join(&name);
        let meta = fs::symlink_metadata(&path).map_err(PodArchiveError::Io)?;
        let kind = meta.file_type();
        if kind.is_dir() {
            let mut head = header(tar::EntryType::Directory, 0, DIR_MODE, mtime(&meta));
            builder
                .append_data(&mut head, &rel, io::empty())
                .map_err(PodArchiveError::Io)?;
            count_entry(facts)?;
            append_dir(builder, &path, &rel, facts)?;
        } else if kind.is_file() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
                .open(&path)
                .map_err(PodArchiveError::Io)?;
            let size = file.metadata().map_err(PodArchiveError::Io)?.len();
            let mut head = header(tar::EntryType::Regular, size, FILE_MODE, mtime(&meta));
            builder
                .append_data(&mut head, &rel, Exact::new(file, size))
                .map_err(PodArchiveError::Io)?;
            count_entry(facts)?;
            facts.bytes += size;
        } else {
            return Err(PodArchiveError::UnsupportedEntry(
                rel.to_string_lossy().into_owned(),
            ));
        }
    }
    Ok(())
}

/// Counts one archived entry; more than [`MAX_POD_ENTRIES`] fails the
/// backup, so no archive is written that restore would refuse.
fn count_entry(facts: &mut PodArchiveFacts) -> Result<(), PodArchiveError> {
    facts.entries += 1;
    if facts.entries > MAX_POD_ENTRIES {
        return Err(PodArchiveError::TooManyEntries);
    }
    Ok(())
}

/// A reader that yields exactly `size` bytes of `inner` and fails if the
/// file ends sooner, so a file that shrank while being archived cannot
/// produce a malformed entry.
struct Exact<R> {
    inner: io::Take<R>,
    remaining: u64,
}

impl<R: Read> Exact<R> {
    fn new(inner: R, size: u64) -> Self {
        Self {
            inner: inner.take(size),
            remaining: size,
        }
    }
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n == 0 && self.remaining > 0 && !buf.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= u64::try_from(n).unwrap_or(u64::MAX).min(self.remaining);
        Ok(n)
    }
}

/// Returns the entry's path as a relative path of normal components only.
fn safe_relative(path: &Path) -> Result<PathBuf, PodArchiveError> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return Err(PodArchiveError::EntryPath),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(PodArchiveError::EntryPath);
    }
    Ok(out)
}

/// Creates every missing directory between `dest` and `relative`'s parent.
fn create_parents(dest: &Path, relative: &Path) -> Result<(), PodArchiveError> {
    if let Some(parent) = relative.parent() {
        if !parent.as_os_str().is_empty() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(DIR_MODE)
                .create(dest.join(parent))
                .map_err(PodArchiveError::Io)?;
        }
    }
    Ok(())
}

/// Decrypts, decompresses and unpacks an archive from `input` into `dest`,
/// an empty directory the caller owns, and checks it against `expected`.
pub(crate) fn extract(
    input: File,
    identity: &PqIdentity,
    dest: &Path,
    expected: PodArchiveFacts,
) -> Result<(), PodArchiveError> {
    let decrypted =
        ArchiveReader::new(BufReader::new(input), identity).map_err(PodArchiveError::Decrypt)?;
    let mut decoder = zstd::Decoder::new(decrypted).map_err(|_| PodArchiveError::Malformed)?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(|_| PodArchiveError::Malformed)?;
    let mut archive = tar::Archive::new(decoder);
    let max_entries = expected.entries.min(MAX_POD_ENTRIES);
    let mut seen = BTreeSet::new();
    let mut entries: u64 = 0;
    let mut bytes: u64 = 0;
    let iter = archive.entries().map_err(|_| PodArchiveError::Malformed)?;
    for entry in iter {
        let mut entry = entry.map_err(|_| PodArchiveError::Malformed)?;
        entries += 1;
        if entries > max_entries {
            return Err(PodArchiveError::TooManyEntries);
        }
        let kind = entry.header().entry_type();
        let path = entry.path().map_err(|_| PodArchiveError::EntryPath)?;
        let relative = safe_relative(&path)?;
        if !seen.insert(relative.clone()) {
            return Err(PodArchiveError::DuplicateEntry);
        }
        let target = dest.join(&relative);
        match kind {
            tar::EntryType::Directory => {
                create_parents(dest, &relative)?;
                match fs::DirBuilder::new().mode(DIR_MODE).create(&target) {
                    Ok(()) => {}
                    // Created earlier as the parent of a file listed first.
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        let meta = fs::symlink_metadata(&target).map_err(PodArchiveError::Io)?;
                        if !meta.file_type().is_dir() {
                            return Err(PodArchiveError::DuplicateEntry);
                        }
                    }
                    Err(err) => return Err(PodArchiveError::Io(err)),
                }
            }
            tar::EntryType::Regular => {
                let size = entry
                    .header()
                    .size()
                    .map_err(|_| PodArchiveError::Malformed)?;
                bytes = bytes.saturating_add(size);
                if bytes > expected.bytes {
                    return Err(PodArchiveError::TooManyBytes);
                }
                create_parents(dest, &relative)?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(FILE_MODE)
                    .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
                    .open(&target)
                    .map_err(|err| match err.kind() {
                        io::ErrorKind::AlreadyExists => PodArchiveError::DuplicateEntry,
                        _ => PodArchiveError::Io(err),
                    })?;
                let copied = io::copy(&mut (&mut entry).take(size), &mut file)
                    .map_err(|_| PodArchiveError::Malformed)?;
                if copied != size {
                    return Err(PodArchiveError::Malformed);
                }
                file.sync_all().map_err(PodArchiveError::Io)?;
            }
            _ => return Err(PodArchiveError::EntryType),
        }
    }
    if entries != expected.entries || bytes != expected.bytes {
        return Err(PodArchiveError::FactsMismatch);
    }
    // Read to the end so the last encrypted chunk is authenticated, but
    // read no more than the zero padding a tar trailer may carry: anything
    // longer, or anything not zero, is not part of an archive we wrote.
    let mut trailing = Vec::new();
    archive
        .into_inner()
        .take(MAX_TRAILING_BYTES + 1)
        .read_to_end(&mut trailing)
        .map_err(|_| PodArchiveError::Malformed)?;
    let too_long = u64::try_from(trailing.len()).map_or(true, |len| len > MAX_TRAILING_BYTES);
    if too_long || trailing.iter().any(|&byte| byte != 0) {
        return Err(PodArchiveError::Malformed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::Path;

    use age::secrecy::ExposeSecret as _;
    use stratum_signer::{ArchiveWriter, PqIdentity, PqRecipient};

    use super::{extract, safe_relative, PodArchiveError, PodArchiveFacts, ZSTD_LEVEL};

    /// Encrypts `tar_then` (a tar stream and whatever follows it) as one
    /// zstd frame to a fresh identity; returns the archive file and the
    /// identity.
    fn archive_of(dir: &Path, tar_then: &[u8]) -> (std::fs::File, PqIdentity) {
        let identity = age::pq::Identity::generate();
        let recipient: PqRecipient = identity.to_public().to_string().parse().expect("recipient");
        let identity: PqIdentity = identity
            .to_string()
            .expose_secret()
            .parse()
            .expect("identity");
        let path = dir.join("archive");
        let file = std::fs::File::create(&path).expect("archive file");
        let encrypted = ArchiveWriter::new(file, &[recipient]).expect("writer");
        let mut compressed = zstd::Encoder::new(encrypted, ZSTD_LEVEL).expect("encoder");
        compressed.write_all(tar_then).expect("write");
        compressed
            .finish()
            .expect("zstd finish")
            .finish()
            .expect("age finish");
        (std::fs::File::open(&path).expect("reopen"), identity)
    }

    /// An empty tar stream: just the end-of-archive marker.
    fn empty_tar() -> Vec<u8> {
        tar::Builder::new(Vec::new())
            .into_inner()
            .expect("empty tar")
    }

    /// K10: data after the end of the tar stream, beyond the tar trailer's
    /// zero padding, is refused rather than read to its end unchecked.
    #[test]
    fn trailing_data_after_the_tar_is_refused() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let none = PodArchiveFacts {
            entries: 0,
            bytes: 0,
        };

        let (file, identity) = archive_of(dir.path(), &empty_tar());
        let dest = dir.path().join("plain");
        std::fs::create_dir(&dest).expect("dest");
        extract(file, &identity, &dest, none).expect("an empty archive extracts");

        let mut zeros = empty_tar();
        zeros.resize(zeros.len() + (1 << 20), 0);
        let (file, identity) = archive_of(dir.path(), &zeros);
        let dest = dir.path().join("zeros");
        std::fs::create_dir(&dest).expect("dest");
        let refused = extract(file, &identity, &dest, none);
        assert!(
            matches!(refused, Err(PodArchiveError::Malformed)),
            "a megabyte of zeros after the tar is refused: {refused:?}"
        );

        let mut junk = empty_tar();
        junk.extend_from_slice(b"x");
        let (file, identity) = archive_of(dir.path(), &junk);
        let dest = dir.path().join("junk");
        std::fs::create_dir(&dest).expect("dest");
        let refused = extract(file, &identity, &dest, none);
        assert!(
            matches!(refused, Err(PodArchiveError::Malformed)),
            "a non-zero byte after the tar is refused: {refused:?}"
        );
    }

    #[test]
    fn only_normal_relative_paths_are_safe() {
        assert!(safe_relative(Path::new("pods/a/b.txt")).is_ok(), "normal");
        for bad in ["/etc/passwd", "../x", "pods/../../x", "./x", ""] {
            assert!(
                matches!(
                    safe_relative(Path::new(bad)),
                    Err(PodArchiveError::EntryPath)
                ),
                "refused: {bad:?}"
            );
        }
    }
}
