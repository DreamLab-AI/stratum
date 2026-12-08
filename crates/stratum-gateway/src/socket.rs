//! Creating each member's socket so that no other user can connect at any
//! moment.
//!
//! A socket is bound inside a staging directory only the gateway can enter,
//! given its owner and mode there, and only then renamed into the member's
//! directory, as `stratum-hub` does.

use std::fs;
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;

use crate::config::{owned_by_us, Config};

/// Why the gateway could not create its sockets.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SocketError {
    /// A directory that must hold sockets is not one the gateway will use.
    #[error("{path}: {reason}")]
    Directory {
        /// The directory.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Something other than a socket is where a socket must go.
    #[error("{0} exists and is not a socket; refusing to replace it")]
    NotASocket(PathBuf),
    /// A live process already listens on the socket.
    #[error("{0} is already served by another process")]
    AlreadyServing(PathBuf),
    /// The socket could not be given to `socket_owner`.
    #[error("cannot give {path} to uid {uid}: {source} (needs root or CAP_CHOWN)")]
    Chown {
        /// The socket's final path.
        path: PathBuf,
        /// The configured owner.
        uid: u32,
        /// The operating system's reason.
        source: io::Error,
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

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> SocketError {
    let path = path.to_owned();
    move |source| SocketError::Io { path, source }
}

/// Binds sockets for one run.
#[derive(Debug)]
pub(crate) struct Binder {
    staging: PathBuf,
    owner: Option<u32>,
    mode: u32,
    next: usize,
}

impl Binder {
    /// Checks `socket_dir` (creating it if absent) and makes an empty
    /// staging directory in it.
    pub(crate) fn prepare(config: &Config) -> Result<Self, SocketError> {
        let dir = &config.socket_dir;
        prepare_dir(dir)?;
        let staging = dir.join(".staging");
        match fs::symlink_metadata(&staging) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&staging),
            Ok(_) => fs::remove_file(&staging),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
        .map_err(io_error(&staging))?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging)
            .map_err(io_error(&staging))?;
        Ok(Self {
            staging,
            owner: config.socket_owner,
            mode: config.socket_mode,
            next: 0,
        })
    }

    /// Creates a listening socket at `path`, in a directory of its own made
    /// here if absent, replacing a stale socket.
    pub(crate) fn bind(&mut self, path: &Path) -> Result<UnixListener, SocketError> {
        if let Some(parent) = path.parent() {
            prepare_dir(parent)?;
        }
        remove_stale(path)?;
        self.next += 1;
        let staged = self.staging.join(format!("{}.sock", self.next));
        let listener = UnixListener::bind(&staged).map_err(io_error(path))?;
        // The mode first: once the socket is another user's, changing its
        // mode would need a capability the unit does not grant.
        fs::set_permissions(&staged, fs::Permissions::from_mode(self.mode))
            .map_err(io_error(path))?;
        if let Some(uid) = self.owner {
            if uid != rustix::process::getuid().as_raw() {
                std::os::unix::fs::chown(&staged, Some(uid), None).map_err(|source| {
                    SocketError::Chown {
                        path: path.to_owned(),
                        uid,
                        source,
                    }
                })?;
            }
        }
        fs::rename(&staged, path).map_err(io_error(path))?;
        Ok(listener)
    }

    /// Removes the staging directory.
    pub(crate) fn finish(self) {
        let _ = fs::remove_dir_all(&self.staging);
    }
}

/// A directory the gateway keeps sockets in: real, owned by root or the
/// gateway's user, writable by its owner alone. Created 0755 if absent, so
/// the workspace's user can reach the socket inside.
fn prepare_dir(dir: &Path) -> Result<(), SocketError> {
    let refuse = |reason| SocketError::Directory {
        path: dir.to_owned(),
        reason,
    };
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(refuse("is a symlink")),
        Ok(meta) if !meta.is_dir() => Err(refuse("is not a directory")),
        Ok(meta) if meta.mode() & 0o022 != 0 => Err(refuse("is writable by group or others")),
        Ok(meta) if !owned_by_us(&meta) => {
            Err(refuse("is owned by neither root nor the gateway's user"))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(dir)
            .map_err(io_error(dir)),
        Err(source) => Err(io_error(dir)(source)),
    }
}

/// Removes a socket left by an earlier run. Refuses to touch anything else,
/// or a socket something still answers on.
fn remove_stale(path: &Path) -> Result<(), SocketError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                return Err(SocketError::AlreadyServing(path.to_owned()));
            }
            fs::remove_file(path).map_err(io_error(path))
        }
        Ok(_) => Err(SocketError::NotASocket(path.to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(io_error(path)(source)),
    }
}
