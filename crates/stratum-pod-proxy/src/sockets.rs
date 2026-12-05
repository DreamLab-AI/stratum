//! Lease directories and sockets under the lease bridge.
//!
//! Each lease has `<lease dir>/<lease>/` (mode 0750) holding `pod.sock`
//! (mode 0660). Both modes are set with `chmod` after the directory is made
//! and after the socket is bound, because the kernel applies the process
//! umask when it creates either, before any default ACL is inherited.
//!
//! A running job container bind-mounts its lease's directory, which pins
//! that directory's inode, so a directory that already exists is kept and
//! only its socket is replaced: a restarted proxy rebinds at the same path
//! and the container reaches it. Only entries whose names are lease
//! identifiers are touched, and a directory is removed only by unlinking
//! its socket and then `rmdir`, never recursively.

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::LEASE_SOCKET_NAME;
use tokio::net::UnixListener;
use tokio::sync::Semaphore;

use crate::{handler, Shared};

/// The mode of a lease directory.
pub(crate) const DIR_MODE: u32 = 0o750;

/// The mode of a lease socket.
pub(crate) const SOCKET_MODE: u32 = 0o660;

fn lease_path(dir: &Path, lease: &LeaseId) -> PathBuf {
    dir.join(lease.to_hex())
}

/// Makes (or keeps) `<dir>/<lease>/`, sets it to 0750, replaces a stale
/// socket, binds `pod.sock` and sets it to 0660. Refuses a lease entry that
/// is not a directory, or a `pod.sock` that is not a socket.
pub(crate) fn bind_lease(dir: &Path, lease: &LeaseId) -> io::Result<StdUnixListener> {
    let lease_dir = lease_path(dir, lease);
    match fs::symlink_metadata(&lease_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the lease entry exists and is not a directory",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir(&lease_dir)?,
        Err(err) => return Err(err),
    }
    fs::set_permissions(&lease_dir, fs::Permissions::from_mode(DIR_MODE))?;
    let socket = lease_dir.join(LEASE_SOCKET_NAME);
    remove_socket(&socket)?;
    let listener = StdUnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(SOCKET_MODE))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Unlinks `path` if it is a socket; refuses anything else that is there.
fn remove_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the lease socket path holds something other than a socket",
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Removes `<dir>/<lease>/`: its socket, then the directory itself. A
/// directory that is already gone is not an error.
pub(crate) fn remove_lease(dir: &Path, lease: &LeaseId) -> io::Result<()> {
    let lease_dir = lease_path(dir, lease);
    match fs::symlink_metadata(&lease_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the lease entry is not a directory",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    }
    remove_socket(&lease_dir.join(LEASE_SOCKET_NAME))?;
    match fs::remove_dir(&lease_dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The lease directories present under `dir`: entries that are
/// directories and whose names are lease identifiers in their canonical
/// lower-case form. Anything else is left alone.
pub(crate) fn lease_dirs(dir: &Path) -> io::Result<Vec<LeaseId>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(lease) = name.parse::<LeaseId>() else {
            continue;
        };
        if lease.to_hex() != name || !entry.file_type()?.is_dir() {
            continue;
        }
        found.push(lease);
    }
    Ok(found)
}

/// Accepts connections on one lease socket until the task is aborted.
/// Each connection is served by its own task, which looks up only `lease`.
/// Beyond the per-socket connection limit a new connection is closed
/// unread.
pub(crate) async fn accept_loop(shared: Arc<Shared>, lease: LeaseId, listener: UnixListener) {
    let open = Arc::new(Semaphore::new(
        shared.limiter.limits().connections_per_socket,
    ));
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                if let Ok(permit) = Arc::clone(&open).try_acquire_owned() {
                    let shared = Arc::clone(&shared);
                    tokio::spawn(async move {
                        handler::serve(&shared, lease, stream).await;
                        drop(permit);
                    });
                } else {
                    tracing::warn!(lease = %lease, "lease socket at its connection limit; connection closed");
                    drop(stream);
                }
            }
            Err(err) => {
                tracing::warn!(lease = %lease, error = %err, "accept on a lease socket failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt as _;

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).expect("metadata").mode() & 0o7777
    }

    #[test]
    fn e3b_33_bind_sets_modes_keeps_an_existing_directory_and_removes_cleanly() {
        let root = tempfile::tempdir().expect("tempdir");
        let lease = LeaseId::from_bytes([7; 16]);
        let listener = bind_lease(root.path(), &lease).expect("bind");
        let lease_dir = root.path().join(lease.to_hex());
        let socket = lease_dir.join(LEASE_SOCKET_NAME);
        assert_eq!(mode(&lease_dir), DIR_MODE, "directory mode");
        assert_eq!(mode(&socket), SOCKET_MODE, "socket mode");
        let inode = fs::metadata(&lease_dir).expect("meta").ino();
        drop(listener);
        // A restarted proxy finds the directory and a stale socket.
        let again = bind_lease(root.path(), &lease).expect("rebind over a stale socket");
        assert_eq!(
            fs::metadata(&lease_dir).expect("meta").ino(),
            inode,
            "the directory a container may have mounted is kept"
        );
        drop(again);
        remove_lease(root.path(), &lease).expect("remove");
        assert!(!lease_dir.exists(), "directory removed");
        remove_lease(root.path(), &lease).expect("removing twice is not an error");
    }

    #[test]
    fn e3b_33_bind_refuses_a_non_directory_or_a_non_socket() {
        let root = tempfile::tempdir().expect("tempdir");
        let lease = LeaseId::from_bytes([8; 16]);
        fs::write(root.path().join(lease.to_hex()), b"x").expect("file");
        assert!(
            bind_lease(root.path(), &lease).is_err(),
            "a file in the lease's place"
        );
        let other = LeaseId::from_bytes([9; 16]);
        let dir = root.path().join(other.to_hex());
        fs::create_dir(&dir).expect("dir");
        fs::write(dir.join(LEASE_SOCKET_NAME), b"x").expect("file");
        assert!(
            bind_lease(root.path(), &other).is_err(),
            "a file in the socket's place"
        );
        assert!(
            dir.join(LEASE_SOCKET_NAME).exists(),
            "and it was not removed"
        );
    }

    #[test]
    fn e3b_33_only_lease_named_directories_are_listed() {
        let root = tempfile::tempdir().expect("tempdir");
        let lease = LeaseId::from_bytes([0xab; 16]);
        fs::create_dir(root.path().join(lease.to_hex())).expect("lease dir");
        fs::create_dir(root.path().join(lease.to_hex().to_uppercase())).expect("upper");
        fs::create_dir(root.path().join("lost+found")).expect("other");
        fs::write(root.path().join("cd".repeat(16)), b"x").expect("a file named like a lease");
        assert_eq!(
            lease_dirs(root.path()).expect("list"),
            vec![lease],
            "only the lease directory"
        );
    }
}
