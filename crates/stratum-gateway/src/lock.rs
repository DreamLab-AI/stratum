//! One gateway per socket directory and per state directory.
//!
//! Whether a gateway is already serving cannot be learnt by connecting to
//! its sockets: under the shipped unit the process is root with `CAP_CHOWN`
//! alone, and root without `CAP_DAC_OVERRIDE` cannot connect to another
//! user's 0600 socket, so a live socket looks dead. An advisory lock on a
//! file answers it instead. Two are taken, socket directory first: one in the
//! socket directory, where every unlink happens, and one in the state
//! directory, which guards the usage database. The kernel drops a lock when
//! its holder exits, however it exits, so a crash leaves nothing to clear and
//! a free socket-directory lock means every socket found there is stale.
//! `flock` is local to a host: on a network filesystem it may be lost or
//! per-client, which the shipped layouts do not use.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use crate::config::owned_by_us;

/// The lock file in the state directory, which guards the usage database.
pub(crate) const STATE_LOCK: &str = "gateway.lock";
/// The lock file in the socket directory, which guards the sockets.
pub(crate) const SOCKET_LOCK: &str = ".gateway.lock";

/// Why the lock could not be taken.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LockError {
    /// Another process holds the lock.
    #[error("{0} is held: the gateway is already served by another process")]
    AlreadyServed(PathBuf),
    /// The lock file is not one the gateway will use.
    #[error("{path}: {reason}")]
    Unsafe {
        /// The lock file.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Any other file operation.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
}

/// An exclusive lock, held for as long as this value lives.
#[derive(Debug)]
pub(crate) struct InstanceLock {
    // Held only so that the descriptor, and with it the lock, stays open.
    _file: fs::File,
}

impl InstanceLock {
    /// Takes the lock on `<dir>/<name>` without waiting, making the
    /// directory (0700) and the file (0600) if absent.
    ///
    /// The file is opened without following a symlink and checked through
    /// the open descriptor: a regular file owned by root or the gateway's
    /// user. It is never removed, so two starts cannot lock different files
    /// of one name.
    pub(crate) fn acquire(state_dir: &Path, name: &str) -> Result<Self, LockError> {
        let path = state_dir.join(name);
        let io_error = |at: &Path| {
            let at = at.to_owned();
            move |source| LockError::Io { path: at, source }
        };
        if !state_dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(state_dir)
                .map_err(io_error(state_dir))?;
        }
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = match rustix::fs::open(&path, flags, Mode::RUSR | Mode::WUSR) {
            Ok(descriptor) => fs::File::from(descriptor),
            Err(rustix::io::Errno::LOOP) => {
                return Err(LockError::Unsafe {
                    path,
                    reason: "is a symlink; refusing to lock through it",
                })
            }
            Err(errno) => return Err(io_error(&path)(errno.into())),
        };
        let meta = file.metadata().map_err(io_error(&path))?;
        if !meta.is_file() {
            return Err(LockError::Unsafe {
                path,
                reason: "is not a regular file",
            });
        }
        if !owned_by_us(&meta) || meta.mode() & 0o077 != 0 {
            return Err(LockError::Unsafe {
                path,
                reason: "is not owned by root or the gateway's user, or is open to group or others",
            });
        }
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Self { _file: file }),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(LockError::AlreadyServed(path)),
            Err(errno) => Err(io_error(&path)(errno.into())),
        }
    }
}
