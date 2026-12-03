//! Small filesystem helpers: atomic replacement, exclusive creation,
//! directory sync and race-checked reads of regular files.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use stratum_node_core::Sha256Digest;

/// Mode of every file the controller writes: owner read and write only.
pub(crate) const FILE_MODE: u32 = 0o600;

/// Mode of every directory the controller creates.
pub(crate) const DIR_MODE: u32 = 0o700;

/// Returns `bytes` random bytes from the operating system as lowercase hex.
pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|_| io::Error::other("random source failed"))?;
    Ok(hex::encode(buf))
}

/// Creates `path` (and missing parents) with mode `0700` if it does not
/// exist.
pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(path)
}

/// Creates the directory `path`, failing if it exists.
pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(DIR_MODE).create(path)
}

/// Flushes a directory's entries to stable storage.
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Writes `bytes` to a new file at `path` (which must not exist) with mode
/// `0600`, and syncs it.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Removes a temporary file when dropped unless disarmed.
struct TempGuard(Option<PathBuf>);

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn temp_path(dir: &Path, name: &str) -> io::Result<PathBuf> {
    Ok(dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        random_hex(8)?
    )))
}

/// Replaces `dir/name` with `bytes` atomically: a temporary file with mode
/// `0600` is written and synced, renamed over the target, and the directory
/// is synced. A reader sees the old content or the new, never a mixture.
pub(crate) fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = temp_path(dir, name)?;
    let mut guard = TempGuard(Some(temp.clone()));
    write_new(&temp, bytes)?;
    fs::rename(&temp, dir.join(name))?;
    guard.0 = None;
    sync_dir(dir)
}

/// Whether [`create_exclusive`] wrote the file or found one in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Created {
    /// The file did not exist and now holds the given bytes.
    Written,
    /// A file of that name already existed; nothing was changed.
    AlreadyExists,
}

/// Creates `dir/name` holding `bytes` only if no such name exists, without
/// ever exposing a partly written file: the bytes go to a synced `0600`
/// temporary which is then hard-linked to the final name (`link(2)` fails
/// on an existing name), and the directory is synced.
pub(crate) fn create_exclusive(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<Created> {
    let temp = temp_path(dir, name)?;
    let _guard = TempGuard(Some(temp.clone()));
    write_new(&temp, bytes)?;
    let outcome = match fs::hard_link(&temp, dir.join(name)) {
        Ok(()) => Created::Written,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Created::AlreadyExists,
        Err(err) => return Err(err),
    };
    sync_dir(dir)?;
    Ok(outcome)
}

/// Why a file could not be read as a trusted regular file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReadFileError {
    /// The file does not exist.
    #[error("file does not exist")]
    Missing,
    /// The path is a symbolic link; it was not followed.
    #[error("file is a symbolic link")]
    Symlink,
    /// The path is not a regular file.
    #[error("file is not a regular file")]
    NotRegularFile,
    /// The file grants access beyond its owner.
    #[error("file mode {mode:o} is wider than 0600")]
    InsecureMode {
        /// The permission bits found.
        mode: u32,
    },
    /// The file is larger than the caller allows.
    #[error("file is larger than {max} bytes")]
    TooLarge {
        /// The limit in bytes.
        max: u64,
    },
    /// The file could not be read.
    #[error("file could not be read")]
    Io(#[source] io::Error),
}

/// Requirements a caller places on a file before trusting its content.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadRules {
    /// Refuse a mode granting group or other any access.
    pub(crate) owner_only: bool,
    /// Largest acceptable size in bytes.
    pub(crate) max_len: u64,
}

/// Opens `path` as a regular file without following a symlink at the final
/// component, then checks type, mode and size on the open handle.
///
/// The open uses `O_NOFOLLOW` (a symlink is refused, never followed),
/// `O_NONBLOCK` (a FIFO swapped in cannot stall the open waiting for a
/// writer) and `O_NOCTTY`; every check then runs on the descriptor with
/// `fstat`, so there is no window between check and use. This is the
/// pattern `stratum-signer` uses for the keystore (round 3 review A20).
pub(crate) fn open_regular(path: &Path, rules: ReadRules) -> Result<(File, u64), ReadFileError> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let fd = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Err(ReadFileError::Missing),
        Err(Errno::LOOP) => return Err(ReadFileError::Symlink),
        // A socket cannot be opened at all; it is not a regular file either.
        Err(Errno::NXIO) => return Err(ReadFileError::NotRegularFile),
        Err(err) => return Err(ReadFileError::Io(err.into())),
    };
    let file = File::from(fd);
    let meta = file.metadata().map_err(ReadFileError::Io)?;
    if !meta.file_type().is_file() {
        return Err(ReadFileError::NotRegularFile);
    }
    let mode = meta.permissions().mode() & 0o777;
    if rules.owner_only && mode & 0o077 != 0 {
        return Err(ReadFileError::InsecureMode { mode });
    }
    if meta.len() > rules.max_len {
        return Err(ReadFileError::TooLarge { max: rules.max_len });
    }
    Ok((file, meta.len()))
}

/// Reads a whole regular file under `rules`.
pub(crate) fn read_regular(path: &Path, rules: ReadRules) -> Result<Vec<u8>, ReadFileError> {
    let (file, len) = open_regular(path, rules)?;
    let mut out = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(rules.max_len.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(ReadFileError::Io)?;
    if u64::try_from(out.len()).unwrap_or(u64::MAX) > rules.max_len {
        return Err(ReadFileError::TooLarge { max: rules.max_len });
    }
    Ok(out)
}

/// Copies a regular file to a new `0600` file at `dest`, returning the
/// SHA-256 and length of what was copied. The source is opened as in
/// [`open_regular`]; at most `rules.max_len` bytes are accepted.
pub(crate) fn copy_regular(
    src: &Path,
    dest: &Path,
    rules: ReadRules,
) -> Result<(Sha256Digest, u64), ReadFileError> {
    let (file, _) = open_regular(src, rules)?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(dest)
        .map_err(ReadFileError::Io)?;
    let mut reader = file.take(rules.max_len.saturating_add(1));
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(ReadFileError::Io)?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).unwrap_or_default();
        hasher.update(chunk);
        out.write_all(chunk).map_err(ReadFileError::Io)?;
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if total > rules.max_len {
            return Err(ReadFileError::TooLarge { max: rules.max_len });
        }
    }
    out.sync_all().map_err(ReadFileError::Io)?;
    Ok((Sha256Digest::from_bytes(hasher.finalize().into()), total))
}

/// Returns the SHA-256 and length of a file's content.
pub(crate) fn hash_file(path: &Path) -> io::Result<(Sha256Digest, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
    }
    Ok((Sha256Digest::from_bytes(hasher.finalize().into()), total))
}

/// Removes a directory tree when dropped unless disarmed; used so that a
/// failed staging step never leaves a partial directory behind.
#[derive(Debug)]
pub(crate) struct DirGuard(Option<PathBuf>);

impl DirGuard {
    /// Guards `path`.
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    /// Keeps the directory: the guard no longer removes it.
    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for DirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    use rustix::fs::{FileType, Mode, CWD};

    use super::{open_regular, ReadFileError, ReadRules};

    const RULES: ReadRules = ReadRules {
        owner_only: false,
        max_len: 1024,
    };

    fn mkfifo(path: &Path) {
        rustix::fs::mknodat(CWD, path, FileType::Fifo, Mode::from_raw_mode(0o600), 0)
            .expect("mkfifo");
    }

    /// Runs `open_regular` on a thread and fails the test, rather than
    /// hanging it, if the open blocks.
    fn open_promptly(path: &Path) -> Result<u64, ReadFileError> {
        let (tx, rx) = mpsc::channel();
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(open_regular(&path, RULES).map(|(_, len)| len));
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("open_regular returned without blocking")
    }

    /// A20: the open itself refuses a FIFO without blocking. Before the fix
    /// the type was checked with `lstat` and the file then opened with a
    /// plain blocking `open`, so a FIFO swapped in between those two calls
    /// blocked the open waiting for a writer. That race cannot be staged
    /// deterministically; this test runs the open step alone on a FIFO.
    #[test]
    fn fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let fifo = dir.path().join("manifest.json");
        mkfifo(&fifo);
        assert!(
            matches!(open_promptly(&fifo), Err(ReadFileError::NotRegularFile)),
            "fifo refused"
        );
    }

    /// A20: a symlink at the final component is refused by the open, even
    /// when it points at a FIFO or a regular file.
    #[test]
    fn symlinks_are_refused_by_the_open() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let fifo = dir.path().join("fifo");
        mkfifo(&fifo);
        let file = dir.path().join("file");
        std::fs::write(&file, b"content").expect("file");
        for target in [&fifo, &file] {
            let link = dir.path().join(format!(
                "link-to-{}",
                target.file_name().expect("name").to_string_lossy()
            ));
            std::os::unix::fs::symlink(target, &link).expect("symlink");
            assert!(
                matches!(open_promptly(&link), Err(ReadFileError::Symlink)),
                "symlink to {} refused",
                target.display()
            );
        }
    }

    /// The checks run on the handle: a regular file within the rules opens,
    /// a missing one is `Missing`, an oversized one `TooLarge`, and a
    /// group-readable one is refused under `owner_only`.
    #[test]
    fn regular_file_rules_apply_on_the_handle() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("temporary directory");
        let file = dir.path().join("file");
        std::fs::write(&file, b"content").expect("file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        assert_eq!(open_promptly(&file).expect("opens"), 7, "length");
        assert!(
            matches!(
                open_regular(
                    &file,
                    ReadRules {
                        owner_only: true,
                        max_len: 1024
                    }
                ),
                Err(ReadFileError::InsecureMode { mode: 0o640 })
            ),
            "group-readable refused for owner-only reads"
        );
        assert!(
            matches!(
                open_regular(
                    &file,
                    ReadRules {
                        owner_only: false,
                        max_len: 3
                    }
                ),
                Err(ReadFileError::TooLarge { max: 3 })
            ),
            "oversized refused"
        );
        assert!(
            matches!(
                open_promptly(&dir.path().join("absent")),
                Err(ReadFileError::Missing)
            ),
            "missing"
        );
        assert!(
            matches!(
                open_promptly(dir.path()),
                Err(ReadFileError::NotRegularFile)
            ),
            "a directory is not a regular file"
        );
    }
}
