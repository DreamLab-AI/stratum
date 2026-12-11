//! Creating the hub's sockets so that no other user can connect at any
//! moment.
//!
//! A socket is bound inside a staging directory only the hub can enter, given
//! its owner and mode there, and only then renamed into `socket_dir`. The
//! relay's order (bind, then `chmod`) leaves a moment at the process's umask;
//! this one has none.

use std::fs;
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;

use crate::config::Config;

/// Why the hub could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// A server's `user` or `group` cannot be used: it does not resolve, or
    /// the hub is not privileged to become it.
    #[error("server {server}: {reason}")]
    Identity {
        /// The server's name.
        server: String,
        /// What is wrong, without any environment value.
        reason: String,
    },
    /// The socket directory is not one the hub will use.
    #[error("socket_dir {path}: {reason}")]
    SocketDir {
        /// The directory.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Something other than a socket is where a socket must go.
    #[error("{0} exists and is not a socket; refusing to replace it")]
    NotASocket(PathBuf),
    /// Another hub holds the lock on this socket directory.
    #[error("{0} is held: the hub is already served by another process")]
    AlreadyServing(PathBuf),
    /// A socket could not be created.
    #[error("cannot create {path}: {source}")]
    Bind {
        /// The socket's final path.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// The socket could not be given to `socket_owner`. Changing a file's
    /// owner needs root or `CAP_CHOWN`.
    #[error("cannot give {path} to uid {uid}: {source} (needs root or CAP_CHOWN)")]
    Chown {
        /// The socket's final path.
        path: PathBuf,
        /// The configured owner.
        uid: u32,
        /// The operating system's reason.
        source: io::Error,
    },
    /// Any other file operation on the socket directory.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
}

/// Binds sockets for one run.
#[derive(Debug)]
pub(crate) struct Binder {
    staging: PathBuf,
    owner: Option<u32>,
    mode: u32,
    next: usize,
    lock: InstanceLock,
}

/// The exclusive lock on `<socket_dir>/.hub.lock`, held for the hub's life.
///
/// Whether a hub is already serving is not learnt by connecting to its
/// sockets: root without `CAP_DAC_OVERRIDE` (the shipped unit's set) cannot
/// connect to a socket given to another user, so a live socket would read as
/// stale and be unlinked. The kernel drops the lock when its holder exits, so
/// a crash leaves nothing to clear and a free lock means every socket found
/// is stale.
#[derive(Debug)]
pub(crate) struct InstanceLock {
    _file: fs::File,
}

impl InstanceLock {
    fn acquire(dir: &Path) -> Result<Self, StartError> {
        use rustix::fs::{flock, FlockOperation, Mode, OFlags};
        let path = dir.join(".hub.lock");
        let io = |source: io::Error| StartError::Io {
            path: path.clone(),
            source,
        };
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = fs::File::from(
            rustix::fs::open(&path, flags, Mode::RUSR | Mode::WUSR)
                .map_err(|errno| io(errno.into()))?,
        );
        let meta = file.metadata().map_err(io)?;
        let ours = meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw();
        if !meta.is_file() || !ours || meta.mode() & 0o022 != 0 {
            return Err(StartError::Io {
                path,
                source: io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "not a regular file owned by root or the hub's user and closed to others",
                ),
            });
        }
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Self { _file: file }),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(StartError::AlreadyServing(path)),
            Err(errno) => Err(StartError::Io {
                path,
                source: errno.into(),
            }),
        }
    }
}

impl Binder {
    /// Checks `socket_dir` (creating it if absent) and makes an empty staging
    /// directory in it.
    pub(crate) fn prepare(config: &Config) -> Result<Self, StartError> {
        let dir = &config.socket_dir;
        prepare_dir(dir)?;
        // Before the staging directory is cleared: a live hub's is in use.
        let lock = InstanceLock::acquire(dir)?;
        let staging = dir.join(".hub-staging");
        match fs::symlink_metadata(&staging) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&staging),
            Ok(_) => fs::remove_file(&staging),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
        .map_err(|source| StartError::Io {
            path: staging.clone(),
            source,
        })?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging)
            .map_err(|source| StartError::Io {
                path: staging.clone(),
                source,
            })?;
        Ok(Self {
            staging,
            owner: config.socket_owner,
            mode: config.socket_mode,
            next: 0,
            lock,
        })
    }

    /// Creates a listening socket at `path`, replacing a stale one.
    pub(crate) fn bind(&mut self, path: &Path) -> Result<UnixListener, StartError> {
        remove_stale(path)?;
        self.next += 1;
        let staged = self.staging.join(format!("{}.sock", self.next));
        let listener = UnixListener::bind(&staged).map_err(|source| StartError::Bind {
            path: path.to_owned(),
            source,
        })?;
        // Mode before owner. Once the socket belongs to another user this
        // process may change its mode only with CAP_FOWNER, which the shipped
        // unit does not grant. The socket is still inside the 0700 staging
        // directory, so nobody can reach it between the two steps.
        fs::set_permissions(&staged, fs::Permissions::from_mode(self.mode)).map_err(|source| {
            StartError::Io {
                path: path.to_owned(),
                source,
            }
        })?;
        if let Some(uid) = self.owner {
            if uid != rustix::process::getuid().as_raw() {
                std::os::unix::fs::chown(&staged, Some(uid), None).map_err(|source| {
                    StartError::Chown {
                        path: path.to_owned(),
                        uid,
                        source,
                    }
                })?;
            }
        }
        fs::rename(&staged, path).map_err(|source| StartError::Bind {
            path: path.to_owned(),
            source,
        })?;
        Ok(listener)
    }

    /// Removes the staging directory and hands back the instance lock, to be
    /// held for as long as the hub serves.
    pub(crate) fn finish(self) -> InstanceLock {
        let _ = fs::remove_dir_all(&self.staging);
        self.lock
    }
}

fn prepare_dir(dir: &Path) -> Result<(), StartError> {
    let refuse = |reason| StartError::SocketDir {
        path: dir.to_owned(),
        reason,
    };
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(refuse("is a symlink")),
        Ok(meta) if !meta.is_dir() => return Err(refuse("is not a directory")),
        Ok(meta) => {
            if meta.mode() & 0o022 != 0 {
                return Err(refuse("is writable by group or others"));
            }
            let uid = rustix::process::getuid().as_raw();
            if meta.uid() != 0 && meta.uid() != uid {
                return Err(refuse("is owned by neither root nor the hub's user"));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(dir)
                .map_err(|source| StartError::Io {
                    path: dir.to_owned(),
                    source,
                })?;
        }
        Err(source) => {
            return Err(StartError::Io {
                path: dir.to_owned(),
                source,
            })
        }
    }
    Ok(())
}

/// Removes a socket left by an earlier run. Refuses to touch anything else.
/// Called with the instance lock held, so a socket found is stale; it is not
/// probed by connecting (see [`InstanceLock`]).
fn remove_stale(path: &Path) -> Result<(), StartError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            fs::remove_file(path).map_err(|source| StartError::Io {
                path: path.to_owned(),
                source,
            })
        }
        Ok(_) => Err(StartError::NotASocket(path.to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(StartError::Io {
            path: path.to_owned(),
            source,
        }),
    }
}
