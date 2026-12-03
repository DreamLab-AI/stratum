//! Exclusive creation and checked reading of files that hold secrets.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use zeroize::Zeroizing;

/// The permission bits a private file is created with.
const PRIVATE_MODE: u32 = 0o600;

/// Permission bits that must be clear on a private file: any access by the
/// group or by others.
const GROUP_OTHER_BITS: u32 = 0o077;

/// Why a private file could not be created or read.
///
/// No variant carries any part of the file's contents.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PrivateFileError {
    /// The file exists and is never overwritten.
    #[error("file already exists and will not be overwritten")]
    AlreadyExists,
    /// The path is a symbolic link, which is refused for secret files.
    #[error("file is a symbolic link")]
    Symlink,
    /// The path is not a regular file.
    #[error("file is not a regular file")]
    NotRegularFile,
    /// The file grants access to its group or to others.
    #[error("file mode {mode:04o} is wider than 0600")]
    TooPermissive {
        /// The file's permission bits.
        mode: u32,
    },
    /// The file is larger than its format allows.
    #[error("file is larger than {limit} bytes")]
    TooLarge {
        /// The largest accepted size in bytes.
        limit: usize,
    },
    /// The path was replaced between checking and opening it.
    #[error("file was replaced while it was being opened")]
    Replaced,
    /// An operating-system error.
    #[error("{0}")]
    Io(#[source] io::Error),
}

/// Policy for the permission bits of a file being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModePolicy {
    /// Refuse a file that grants any access to group or others.
    OwnerOnly,
    /// Accept any mode (the file belongs to someone else, such as the node).
    Any,
}

/// Reads a regular file of at most `limit` bytes into zeroising memory.
///
/// Symbolic links are refused, the file opened is checked to be the one
/// examined, and under [`ModePolicy::OwnerOnly`] a mode wider than `0600`
/// is refused.
pub(crate) fn read(
    path: &Path,
    limit: usize,
    policy: ModePolicy,
) -> Result<Zeroizing<Vec<u8>>, PrivateFileError> {
    let before = fs::symlink_metadata(path).map_err(PrivateFileError::Io)?;
    if before.file_type().is_symlink() {
        return Err(PrivateFileError::Symlink);
    }
    // Checked before opening too, so that a FIFO cannot block the open.
    if !before.is_file() {
        return Err(PrivateFileError::NotRegularFile);
    }
    let file = File::open(path).map_err(PrivateFileError::Io)?;
    let opened = file.metadata().map_err(PrivateFileError::Io)?;
    if opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(PrivateFileError::Replaced);
    }
    if !opened.is_file() {
        return Err(PrivateFileError::NotRegularFile);
    }
    let mode = opened.mode() & 0o7777;
    if policy == ModePolicy::OwnerOnly && mode & GROUP_OTHER_BITS != 0 {
        return Err(PrivateFileError::TooPermissive { mode });
    }
    let cap = u64::try_from(limit).map_or(u64::MAX, |n| n.saturating_add(1));
    let mut contents = Zeroizing::new(Vec::with_capacity(limit.saturating_add(1)));
    file.take(cap)
        .read_to_end(&mut contents)
        .map_err(PrivateFileError::Io)?;
    if contents.len() > limit {
        return Err(PrivateFileError::TooLarge { limit });
    }
    Ok(contents)
}

/// Creates `path` exclusively with mode `0600`, writes `contents` and syncs
/// the file and its directory.
///
/// The mode is set at creation, so the file is never readable by others,
/// and an existing file or symbolic link at `path` is never followed or
/// overwritten. A partly written file is removed.
pub(crate) fn create(path: &Path, contents: &[u8]) -> Result<(), PrivateFileError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_MODE)
        .open(path)
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                PrivateFileError::AlreadyExists
            } else {
                PrivateFileError::Io(err)
            }
        })?;
    let written = file
        .write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(PrivateFileError::Io);
    if let Err(err) = written {
        drop(file);
        // Best effort: the error being returned is the one that matters.
        let _removed = fs::remove_file(path);
        return Err(err);
    }
    sync_parent(path);
    Ok(())
}

/// Removes a file and syncs its directory.
pub(crate) fn remove(path: &Path) -> Result<(), PrivateFileError> {
    fs::remove_file(path).map_err(PrivateFileError::Io)?;
    sync_parent(path);
    Ok(())
}

/// Syncs the directory holding `path` so a creation or removal is durable.
///
/// Best effort: some filesystems refuse to sync a directory, and the file
/// itself has already been synced.
fn sync_parent(path: &Path) {
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    if let Ok(dir) = File::open(parent) {
        let _synced = dir.sync_all();
    }
}
