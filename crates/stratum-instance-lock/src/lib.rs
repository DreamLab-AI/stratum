//! One host service per socket: an advisory lock taken before any socket path
//! is touched.
//!
//! Whether a service is already listening cannot be learnt by connecting to
//! its socket: a process without `CAP_DAC_OVERRIDE` cannot connect to a
//! socket another user owns, so a live socket looks dead. A `flock(2)` on a
//! file answers it instead. The kernel drops the lock when its holder exits,
//! however it exits, so a crash leaves nothing to clear: a lock file with no
//! holder is stale and never blocks a restart, and a free lock means every
//! socket found beside it is stale too.
//!
//! The rule for a service that binds Unix sockets:
//!
//! 1. Take the lock ([`InstanceLock::acquire_or_exit`]) before creating,
//!    replacing or removing any socket.
//! 2. Remove a socket file only while the lock is held, on the exit path
//!    included: keep the [`InstanceLock`] alive until after the removal.
//! 3. When the lock is held by another process, remove nothing and exit with
//!    [`EXIT_ALREADY_SERVED`].
//!
//! `flock` is local to a host: on a network filesystem it may be lost or
//! per-client, which the shipped layouts do not use. A process that predates
//! this lock does not take it, so an old binary and a new one can overlap
//! for the moment of a restart; the lock protects against two new ones.
//!
//! # Example
//!
//! ```
//! use stratum_instance_lock::{InstanceLock, LockError};
//!
//! let dir = tempfile::tempdir()?;
//! let path = dir.path().join("service.sock.lock");
//! let first = InstanceLock::acquire(&path)?;
//! assert!(matches!(
//!     InstanceLock::acquire(&path),
//!     Err(LockError::AlreadyServed(_))
//! ));
//! drop(first);
//! // Free again; the file is left in place, empty.
//! let _again = InstanceLock::acquire(&path)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, Mode, OFlags};

/// The exit status of a service that refused to start because another
/// instance holds the lock (`EX_TEMPFAIL`, "try again later").
///
/// It is distinct from `1`, which every other start-up failure returns, so a
/// unit can tell a duplicate from a fault (for example with
/// `RestartPreventExitStatus=75`).
pub const EXIT_ALREADY_SERVED: i32 = 75;

/// Why the lock could not be taken.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LockError {
    /// Another process holds the lock.
    #[error("{0} is held: the service is already served by another process")]
    AlreadyServed(PathBuf),
    /// The lock file is not one the service will use.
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
pub struct InstanceLock {
    // Held only so that the descriptor, and with it the lock, stays open.
    _file: fs::File,
}

impl InstanceLock {
    /// Takes the lock on the file `path` without waiting, creating the file
    /// (mode 0600, empty) if absent. The directory must exist.
    ///
    /// The file is opened without following a symlink and checked through
    /// the open descriptor: a regular file owned by root or the calling user
    /// and closed to group and others, so no other account can hold it and
    /// block every start. It is never removed, so two starts cannot lock
    /// different files of one name. A file left by an earlier run is simply
    /// locked: nothing holds it.
    ///
    /// # Errors
    ///
    /// [`LockError::AlreadyServed`] when another process holds the lock,
    /// [`LockError::Unsafe`] for a lock file of the wrong kind, owner or
    /// mode, and [`LockError::Io`] for anything else.
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let io_error = |source: io::Error| LockError::Io {
            path: path.to_owned(),
            source,
        };
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = match rustix::fs::open(path, flags, Mode::RUSR | Mode::WUSR) {
            Ok(descriptor) => fs::File::from(descriptor),
            Err(rustix::io::Errno::LOOP) => {
                return Err(LockError::Unsafe {
                    path: path.to_owned(),
                    reason: "is a symlink; refusing to lock through it",
                })
            }
            Err(errno) => return Err(io_error(errno.into())),
        };
        let meta = file.metadata().map_err(io_error)?;
        if !meta.is_file() {
            return Err(LockError::Unsafe {
                path: path.to_owned(),
                reason: "is not a regular file",
            });
        }
        let ours = meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw();
        if !ours || meta.mode() & 0o077 != 0 {
            return Err(LockError::Unsafe {
                path: path.to_owned(),
                reason: "is not owned by root or the service's user, or is open to group or others",
            });
        }
        match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Self { _file: file }),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(LockError::AlreadyServed(path.to_owned())),
            Err(errno) => Err(io_error(errno.into())),
        }
    }

    /// Like [`acquire`](Self::acquire), but a held lock ends the process:
    /// the message goes to standard error and the exit status is
    /// [`EXIT_ALREADY_SERVED`]. Nothing has been created or removed by then.
    /// Any other failure is returned for the caller to report as it does
    /// every start-up error.
    ///
    /// Call it from `main` before anything else is started.
    ///
    /// # Errors
    ///
    /// [`LockError::Unsafe`] or [`LockError::Io`], as for
    /// [`acquire`](Self::acquire).
    pub fn acquire_or_exit(path: &Path) -> Result<Self, LockError> {
        match Self::acquire(path) {
            Err(error @ LockError::AlreadyServed(_)) => exit_already_served(&error),
            other => other,
        }
    }
}

/// Reports a refused start on standard error and ends the process with
/// [`EXIT_ALREADY_SERVED`]. For a caller that took the lock deep inside a
/// function that returns `anyhow::Error`, where [`InstanceLock::acquire_or_exit`]
/// cannot be called from `main`.
#[expect(
    clippy::print_stderr,
    reason = "the refusal must reach the operator before any logging is set up"
)]
pub fn exit_already_served(error: &LockError) -> ! {
    eprintln!("refusing to start: {error}");
    std::process::exit(EXIT_ALREADY_SERVED)
}

/// The lock file for a socket: `<socket path>.lock`, beside the socket.
#[must_use]
pub fn lock_path_for(socket: &Path) -> PathBuf {
    let mut name = socket.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt as _};

    use super::*;

    #[test]
    fn a_second_lock_is_refused_and_the_first_release_frees_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.lock");
        let first = InstanceLock::acquire(&path).expect("first");
        assert!(matches!(
            InstanceLock::acquire(&path),
            Err(LockError::AlreadyServed(_))
        ));
        drop(first);
        InstanceLock::acquire(&path).expect("free after release");
    }

    #[test]
    fn a_stale_file_with_no_holder_does_not_block() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.lock");
        fs::write(&path, b"").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
        InstanceLock::acquire(&path).expect("stale lock file is taken");
    }

    #[test]
    fn the_file_is_made_0600() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.lock");
        let _lock = InstanceLock::acquire(&path).expect("lock");
        let mode = fs::metadata(&path).expect("meta").mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_symlink_a_directory_and_an_open_file_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        fs::write(&target, b"").expect("write");
        let link = dir.path().join("link.lock");
        symlink(&target, &link).expect("symlink");
        assert!(matches!(
            InstanceLock::acquire(&link),
            Err(LockError::Unsafe { .. })
        ));

        let open = dir.path().join("open.lock");
        fs::write(&open, b"").expect("write");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(matches!(
            InstanceLock::acquire(&open),
            Err(LockError::Unsafe { .. })
        ));
        assert!(matches!(
            InstanceLock::acquire(dir.path()),
            Err(LockError::Io { .. } | LockError::Unsafe { .. })
        ));
    }

    #[test]
    fn the_lock_file_sits_beside_the_socket() {
        assert_eq!(
            lock_path_for(Path::new("/run/x/memory.sock")),
            Path::new("/run/x/memory.sock.lock")
        );
    }
}
