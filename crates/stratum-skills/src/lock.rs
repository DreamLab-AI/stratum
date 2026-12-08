//! An exclusive advisory lock on a file, held until the value is dropped.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result};

/// An exclusive `flock` on a lock file. A second taker waits (blocking, not
/// an error) for the first. The lock goes when the value is dropped or the
/// process exits; the lock file is never removed, because removing it would
/// let two takers lock two different files of the same name.
#[derive(Debug)]
pub(crate) struct FileLock {
    _file: fs::File,
}

impl FileLock {
    /// Takes the lock on `path`, creating the file (mode 0600) and its
    /// parent directory if absent. A symlink at `path` is not followed.
    ///
    /// # Errors
    ///
    /// When the file cannot be created, opened or locked.
    pub(crate) fn take(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(path)
            .with_context(|| format!("open {}", path.display()))?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
            .map_err(std::io::Error::from)
            .with_context(|| format!("lock {}", path.display()))?;
        Ok(Self { _file: file })
    }
}
