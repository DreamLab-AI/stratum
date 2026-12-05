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
//!
//! The lock file is named from the resolved state directory, so every
//! spelling of one directory (through a symbolic link to it or to a
//! parent, or with `.` components) takes the same lock: an existing state
//! directory is resolved in full, and a missing one is named in its
//! resolved parent. A state directory path that is a dangling symbolic
//! link is refused (review R22).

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
    /// The state directory path is a symbolic link to nothing, so the
    /// directory it would name cannot be resolved.
    #[error("the state directory {0} is a symbolic link to nothing")]
    DanglingLink(PathBuf),
    /// The lock file could not be opened or locked.
    #[error("the state directory lock could not be taken")]
    Io(#[source] io::Error),
}

/// A held lock on a state directory, released when dropped.
#[derive(Debug)]
pub(crate) struct StateLock {
    file: File,
}

impl Drop for StateLock {
    fn drop(&mut self) {
        // Explicitly unlock the open file description before closing it so
        // the lock is released at once even if a sibling thread in the same
        // process transiently forked before exec (where close alone waits for
        // the child's CLOEXEC).
        let _ = rustix::fs::flock(&self.file, FlockOperation::Unlock);
    }
}

/// `state_dir` resolved: in full if it exists, otherwise its resolved
/// parent joined with its final component.
fn resolve(state_dir: &Path) -> Result<PathBuf, StateLockError> {
    match std::fs::canonicalize(state_dir) {
        Ok(resolved) => return Ok(resolved),
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            return Err(StateLockError::Io(err));
        }
        Err(_) => {}
    }
    if std::fs::symlink_metadata(state_dir).is_ok() {
        return Err(StateLockError::DanglingLink(state_dir.to_path_buf()));
    }
    let name = state_dir.file_name().ok_or(StateLockError::Unnamed)?;
    let parent = match state_dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent = std::fs::canonicalize(parent).map_err(StateLockError::Io)?;
    Ok(parent.join(name))
}

/// The lock file of `state_dir`, named from the resolved directory.
pub(crate) fn lock_path(state_dir: &Path) -> Result<PathBuf, StateLockError> {
    let resolved = resolve(state_dir)?;
    let name = resolved.file_name().ok_or(StateLockError::Unnamed)?;
    let parent = match resolved.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("/"),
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
                file: File::from(fd),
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
            std::fs::canonicalize(dir.path())
                .expect("resolved")
                .join(".state.lock"),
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

    /// Review R22: two spellings of one state directory, through a
    /// symbolic link to it or to its parent, take the same lock.
    #[test]
    fn r22_every_spelling_of_the_directory_takes_one_lock() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let state = dir.path().join("state");
        std::fs::create_dir(&state).expect("state");
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&state, &alias).expect("alias");
        let parent_alias = dir.path().join("parent-alias");
        std::os::unix::fs::symlink(dir.path(), &parent_alias).expect("parent alias");
        let held = StateLock::acquire(&state).expect("first holder");
        for other in [
            alias.clone(),
            parent_alias.join("state"),
            dir.path().join(".").join("state"),
        ] {
            assert!(
                matches!(StateLock::acquire(&other), Err(StateLockError::Held(_))),
                "{} takes the same lock",
                other.display()
            );
        }
        drop(held);
        let held = StateLock::acquire(&alias).expect("through the alias");
        assert!(
            matches!(StateLock::acquire(&state), Err(StateLockError::Held(_))),
            "and the other way round"
        );
        drop(held);
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).expect("dangling");
        assert!(
            StateLock::acquire(&dangling).is_err(),
            "a dangling link is refused"
        );
    }
}
