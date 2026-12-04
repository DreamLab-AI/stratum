//! The exclusive lock on a state directory that `stratumd serve`,
//! `stratumd restore` and `stratumd purge` all take (E3a.18), so that none
//! of them runs beside another.
//!
//! The lock is an `flock(2)` exclusive lock on the file
//! `<parent>/.<state directory name>.lock`, beside the state directory
//! rather than inside it: a restore needs the state directory absent or
//! empty and renames a staged directory onto it. In the deployment the
//! state directory is a subdirectory of the state volume, so the lock file
//! is on the same volume in every container that mounts it, and `flock`
//! is honoured across containers on one host. The file is created `0600`
//! if absent, never followed if it is a symbolic link, and never removed;
//! the lock is released when the holder exits.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, Mode, OFlags, CWD};
use rustix::io::Errno;

/// Suffix of the lock file's name; the state directory's name, with a dot
/// in front, precedes it.
pub const STATE_LOCK_SUFFIX: &str = ".lock";

/// Why the state directory's lock could not be taken.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StateLockError {
    /// Another `stratumd serve`, `restore` or `purge` holds the lock.
    #[error("another stratumd serve, restore or purge holds the lock {0}; stop it first")]
    Held(PathBuf),
    /// The state directory path has no final component to name a lock by.
    #[error("the state directory path has no name to derive a lock file from")]
    Unnamed,
    /// The lock file could not be opened or locked.
    #[error("the state directory lock could not be taken")]
    Io(#[source] io::Error),
}

/// A held lock on a state directory, released when dropped.
#[derive(Debug)]
pub(crate) struct StateLock {
    _file: File,
}

/// The lock file of `state_dir`.
pub(crate) fn lock_path(state_dir: &Path) -> Result<PathBuf, StateLockError> {
    let name = state_dir.file_name().ok_or(StateLockError::Unnamed)?;
    let parent = match state_dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut file_name = std::ffi::OsString::from(".");
    file_name.push(name);
    file_name.push(STATE_LOCK_SUFFIX);
    Ok(parent.join(file_name))
}

impl StateLock {
    /// Takes the exclusive lock on `state_dir` without waiting. The parent
    /// directory must exist.
    pub(crate) fn acquire(state_dir: &Path) -> Result<Self, StateLockError> {
        let path = lock_path(state_dir)?;
        let fd = rustix::fs::openat(
            CWD,
            &path,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|err| StateLockError::Io(err.into()))?;
        match rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Self {
                _file: File::from(fd),
            }),
            Err(Errno::WOULDBLOCK) => Err(StateLockError::Held(path)),
            Err(err) => Err(StateLockError::Io(err.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{lock_path, StateLock, StateLockError};

    /// One holder at a time; the lock is free again once dropped, and the
    /// lock file sits beside the state directory.
    #[test]
    fn the_lock_has_one_holder() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let state = dir.path().join("state");
        assert_eq!(
            lock_path(&state).expect("path"),
            dir.path().join(".state.lock"),
            "beside the state directory"
        );
        let held = StateLock::acquire(&state).expect("first holder");
        assert!(
            matches!(StateLock::acquire(&state), Err(StateLockError::Held(_))),
            "a second holder is refused"
        );
        drop(held);
        drop(StateLock::acquire(&state).expect("free once released"));
        assert!(!state.exists(), "the state directory itself is not created");
    }
}
