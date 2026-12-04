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
//!
//! An administrator's archive of one member (E3a.16) is the same format
//! holding only that member's pod data ([`crate::poddata`]) under
//! `pods/`. `stratumd verify-archive` reads it through the same extraction
//! rules into a sink that writes nothing, and also refuses any entry
//! outside that member's pod data.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};

use stratum_node_core::DidNostr;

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
    /// A member's archive holds an entry outside that member's pod data.
    #[error("archive entry is outside the member's pod data")]
    OutsideMember,
    /// An archive directory entry carries a payload; directories carry
    /// none.
    #[error("archive directory entry carries a payload")]
    DirectoryPayload,
    /// The pod data holds an entry with a pod data name but another type
    /// (a `<pk>` that is not a directory, a `<pk>.<suffix>` that is not a
    /// regular file); the message names it. Nothing is archived.
    #[error("{0}")]
    NotPodData(String),
}

/// Where extracted entries go.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Sink<'a> {
    /// Into this empty directory, which the caller owns.
    Dir(&'a Path),
    /// Nowhere: every byte is read and counted, nothing is written.
    Discard,
}

/// Which entries an archive may hold.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// Anything under the pod data root (a backup's archive).
    Whole,
    /// Only `pods/` and the pod data of the member with this key (an
    /// administrator's archive).
    Member(&'a str),
}

impl Scope<'_> {
    /// Whether an entry at `relative` of type `kind` may be in an archive
    /// of this scope. A member's archive holds `pods/` and the member's pod
    /// data as [`crate::poddata`] defines it: the directory `pods/<pk>` and
    /// anything below it, and the regular files `pods/<pk>.<suffix>`, with
    /// nothing below them (review R21).
    fn admits(self, relative: &Path, kind: tar::EntryType) -> bool {
        let Scope::Member(pk) = self else {
            return true;
        };
        let mut parts = relative.components();
        if parts.next() != Some(Component::Normal(OsStr::new(crate::poddata::PODS_DIR))) {
            return false;
        }
        let name = match parts.next() {
            None => return kind == tar::EntryType::Directory,
            Some(Component::Normal(name)) => name.as_bytes(),
            Some(_) => return false,
        };
        if !crate::poddata::is_pod_entry(name, pk) {
            return false;
        }
        let deeper = parts.next().is_some();
        if name == pk.as_bytes() {
            deeper || kind == tar::EntryType::Directory
        } else {
            !deeper && kind == tar::EntryType::Regular
        }
    }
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

/// Writes `did`'s pod data, under `pods/`, as an encrypted archive to
/// `output`: the `pods` directory entry, then each of the member's entries
/// in name order. A link or other special file in the pod data fails the
/// archive, as it fails a backup.
pub(crate) fn write_member(
    pod_data_dir: &Path,
    did: &DidNostr,
    output: File,
    recipients: &[PqRecipient],
) -> Result<PodArchiveFacts, PodArchiveError> {
    let names = crate::poddata::entry_names(pod_data_dir, did).map_err(|err| match err {
        crate::poddata::SelectError::Io(err) => PodArchiveError::Io(err),
        wrong @ crate::poddata::SelectError::WrongType { .. } => {
            PodArchiveError::NotPodData(wrong.to_string())
        }
    })?;
    let encrypted =
        ArchiveWriter::new(BufWriter::new(output), recipients).map_err(PodArchiveError::Encrypt)?;
    let compressed = zstd::Encoder::new(encrypted, ZSTD_LEVEL).map_err(PodArchiveError::Io)?;
    let mut builder = tar::Builder::new(compressed);
    builder.follow_symlinks(false);
    let mut facts = PodArchiveFacts {
        entries: 0,
        bytes: 0,
    };
    let pods = pod_data_dir.join(crate::poddata::PODS_DIR);
    let pods_rel = Path::new(crate::poddata::PODS_DIR);
    let mut head = header(tar::EntryType::Directory, 0, DIR_MODE, 0);
    builder
        .append_data(&mut head, pods_rel, io::empty())
        .map_err(PodArchiveError::Io)?;
    count_entry(&mut facts)?;
    for name in names {
        append_entry(
            &mut builder,
            &pods.join(&name),
            &pods_rel.join(&name),
            &mut facts,
        )?;
    }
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
        append_entry(builder, &dir.join(&name), &relative.join(&name), facts)?;
    }
    Ok(())
}

/// Appends one entry at `path` (relative name `rel`): a directory and its
/// children, or a regular file; anything else is refused.
fn append_entry<W: Write>(
    builder: &mut tar::Builder<W>,
    path: &Path,
    rel: &Path,
    facts: &mut PodArchiveFacts,
) -> Result<(), PodArchiveError> {
    let meta = fs::symlink_metadata(path).map_err(PodArchiveError::Io)?;
    let kind = meta.file_type();
    if kind.is_dir() {
        let mut head = header(tar::EntryType::Directory, 0, DIR_MODE, mtime(&meta));
        builder
            .append_data(&mut head, rel, io::empty())
            .map_err(PodArchiveError::Io)?;
        count_entry(facts)?;
        append_dir(builder, path, rel, facts)
    } else if kind.is_file() {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(path)
            .map_err(PodArchiveError::Io)?;
        let size = file.metadata().map_err(PodArchiveError::Io)?.len();
        let mut head = header(tar::EntryType::Regular, size, FILE_MODE, mtime(&meta));
        builder
            .append_data(&mut head, rel, Exact::new(file, size))
            .map_err(PodArchiveError::Io)?;
        count_entry(facts)?;
        facts.bytes += size;
        Ok(())
    } else {
        Err(PodArchiveError::UnsupportedEntry(
            rel.to_string_lossy().into_owned(),
        ))
    }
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
    extract_into(
        BufReader::new(input),
        identity,
        Sink::Dir(dest),
        Scope::Whole,
        expected,
    )
}

/// Decrypts, decompresses and reads an archive from `input`, entry by
/// entry, into `sink`, under the extraction rules in the module
/// documentation and the entries `scope` admits, and checks it against
/// `expected`. Reads the encrypted stream to its end.
pub(crate) fn extract_into<R: Read>(
    input: R,
    identity: &PqIdentity,
    sink: Sink<'_>,
    scope: Scope<'_>,
    expected: PodArchiveFacts,
) -> Result<(), PodArchiveError> {
    let decrypted = ArchiveReader::new(input, identity).map_err(PodArchiveError::Decrypt)?;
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
        if !matches!(kind, tar::EntryType::Directory | tar::EntryType::Regular) {
            return Err(PodArchiveError::EntryType);
        }
        if !scope.admits(&relative, kind) {
            return Err(PodArchiveError::OutsideMember);
        }
        if !seen.insert(relative.clone()) {
            return Err(PodArchiveError::DuplicateEntry);
        }
        if kind == tar::EntryType::Directory {
            // A directory carries no payload; one that did would be skipped
            // by the reader without counting towards the byte limit
            // (review R29).
            let size = entry
                .header()
                .size()
                .map_err(|_| PodArchiveError::Malformed)?;
            if size != 0 {
                return Err(PodArchiveError::DirectoryPayload);
            }
            if let Sink::Dir(dest) = sink {
                make_dir(dest, &relative)?;
            }
        } else {
            let size = entry
                .header()
                .size()
                .map_err(|_| PodArchiveError::Malformed)?;
            bytes = bytes.saturating_add(size);
            if bytes > expected.bytes {
                return Err(PodArchiveError::TooManyBytes);
            }
            let copied = match sink {
                Sink::Dir(dest) => {
                    let mut file = create_file(dest, &relative)?;
                    let copied = io::copy(&mut (&mut entry).take(size), &mut file)
                        .map_err(|_| PodArchiveError::Malformed)?;
                    file.sync_all().map_err(PodArchiveError::Io)?;
                    copied
                }
                Sink::Discard => io::copy(&mut (&mut entry).take(size), &mut io::sink())
                    .map_err(|_| PodArchiveError::Malformed)?,
            };
            if copied != size {
                return Err(PodArchiveError::Malformed);
            }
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

/// Creates the directory `relative` under `dest`, and any missing parents.
fn make_dir(dest: &Path, relative: &Path) -> Result<(), PodArchiveError> {
    create_parents(dest, relative)?;
    let target = dest.join(relative);
    match fs::DirBuilder::new().mode(DIR_MODE).create(&target) {
        Ok(()) => Ok(()),
        // Created earlier as the parent of a file listed first.
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(&target).map_err(PodArchiveError::Io)?;
            if meta.file_type().is_dir() {
                Ok(())
            } else {
                Err(PodArchiveError::DuplicateEntry)
            }
        }
        Err(err) => Err(PodArchiveError::Io(err)),
    }
}

/// Creates the regular file `relative` under `dest` exclusively, without
/// following a link.
fn create_file(dest: &Path, relative: &Path) -> Result<File, PodArchiveError> {
    create_parents(dest, relative)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(dest.join(relative))
        .map_err(|err| match err.kind() {
            io::ErrorKind::AlreadyExists => PodArchiveError::DuplicateEntry,
            _ => PodArchiveError::Io(err),
        })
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

    /// E3a.16: a member's archive admits `pods/` and that member's pod
    /// data only: another key, a prefix neighbour, or anything outside
    /// `pods/` is refused, as is a file named `pods`.
    #[test]
    fn a_member_scope_admits_only_that_members_pod_data() {
        use super::Scope;
        let pk = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
        let scope = Scope::Member(pk);
        let dir = tar::EntryType::Directory;
        let file = tar::EntryType::Regular;
        for (path, kind) in [
            ("pods".to_owned(), dir),
            (format!("pods/{pk}"), dir),
            (format!("pods/{pk}/a/b.txt"), file),
            (format!("pods/{pk}.acl"), file),
            (format!("pods/{pk}.meta.json"), file),
        ] {
            assert!(scope.admits(Path::new(&path), kind), "admits {path}");
        }
        for (path, kind) in [
            ("pods".to_owned(), file),
            ("other".to_owned(), dir),
            (format!("other/{pk}"), dir),
            (format!("pods/{pk}x/a"), file),
            (format!("pods/{pk}0.acl"), file),
            (format!("pods/{}", pk.replace("79be", "79bf")), dir),
            // Review R21: the types the definition names, and nothing below
            // a metadata file.
            (format!("pods/{pk}"), file),
            (format!("pods/{pk}.acl"), dir),
            (format!("pods/{pk}.acl/inside"), file),
            (format!("pods/{pk}.x/y"), dir),
        ] {
            assert!(!scope.admits(Path::new(&path), kind), "refuses {path}");
        }
        assert!(
            Scope::Whole.admits(Path::new("anything"), file),
            "a backup admits anything"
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

    /// Review R29: a directory entry with a payload is refused; the payload
    /// would otherwise be skipped without counting towards the byte limit.
    #[test]
    fn r29_a_directory_entry_with_a_payload_is_refused() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let mut builder = tar::Builder::new(Vec::new());
        let mut head = super::header(tar::EntryType::Directory, 100, 0o700, 0);
        builder
            .append_data(&mut head, "d", &[7_u8; 100][..])
            .expect("entry");
        let tar = builder.into_inner().expect("tar");
        let (file, identity) = archive_of(dir.path(), &tar);
        let dest = dir.path().join("out");
        std::fs::create_dir(&dest).expect("dest");
        let refused = extract(
            file,
            &identity,
            &dest,
            PodArchiveFacts {
                entries: 1,
                bytes: 0,
            },
        );
        assert!(
            matches!(refused, Err(PodArchiveError::DirectoryPayload)),
            "refused: {refused:?}"
        );
    }
}
