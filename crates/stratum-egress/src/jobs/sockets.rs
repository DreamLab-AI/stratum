//! The per-lease sockets: `<bridge>/<lease>/egress.sock`.
//!
//! The bridge is the one directory the runner prepares and the egress
//! service writes into: the runner makes `<bridge>/<lease>/` before the job
//! is created and mounts that directory into that lease's container,
//! read-only. It is a different directory from the lease bridge, which the
//! pod proxy writes and which holds the lease sockets through which a job
//! can sign: a process facing the outside must not be able to replace
//! `pod.sock` or collect what a lease holds.
//!
//! **The service never makes, renames, removes or replaces a lease
//! directory.** It has no write permission on the bridge itself (that is
//! what the runner requires of it), and only places `egress.sock`
//! (mode 0660, set with `chmod` after the bind, because the kernel applies
//! the umask first) in a directory that is already there. If the directory
//! is not there yet the lease is simply not bound, and the next poll tries
//! again. A restarted service rebinds at the path a running container has
//! mounted, because the directory stays. Only sockets named
//! `egress.sock`, in directories whose names are lease identifiers, are
//! touched.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use stratum_work_wire::egress::LEASE_EGRESS_SOCKET_NAME;
use stratum_work_wire::lease::LeaseId;
use tokio::net::UnixListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use super::registry::Egress;
use super::tunnel::{Connector, Resolver};

/// The mode of a lease socket.
const SOCKET_MODE: u32 = 0o660;

/// Connections one lease socket serves at once; a further one is closed
/// unread.
const CONNECTIONS_PER_SOCKET: usize = 16;

fn lease_path(dir: &Path, lease: &LeaseId) -> PathBuf {
    dir.join(lease.to_hex())
}

/// Binds `<dir>/<lease>/egress.sock` in the directory the runner made, and
/// sets it to 0660. A stale socket there is replaced. Refuses a lease entry
/// that is not a directory (a symlink included), a missing one (the runner
/// has not made it yet: `NotFound`), and an `egress.sock` that is not a
/// socket.
///
/// # Errors
///
/// An I/O error, including `NotFound` for a directory not yet made and
/// `AlreadyExists` for an entry of the wrong kind.
pub fn bind_lease(dir: &Path, lease: &LeaseId) -> io::Result<StdUnixListener> {
    let lease_dir = lease_path(dir, lease);
    let meta = fs::symlink_metadata(&lease_dir)?;
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the lease entry exists and is not a directory",
        ));
    }
    let socket = lease_dir.join(LEASE_EGRESS_SOCKET_NAME);
    remove_socket(&socket)?;
    let listener = StdUnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(SOCKET_MODE))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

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

/// Removes `<dir>/<lease>/egress.sock` and nothing else: the directory is
/// the runner's. A directory or socket already gone is not an error.
///
/// # Errors
///
/// An I/O error; `AlreadyExists` when the entry is not what the service
/// made.
pub fn remove_lease(dir: &Path, lease: &LeaseId) -> io::Result<()> {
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
    remove_socket(&lease_dir.join(LEASE_EGRESS_SOCKET_NAME))
}

/// The lease directories present under `dir`: directories whose names are
/// lease identifiers in their canonical lower-case form. Anything else is
/// left alone.
///
/// # Errors
///
/// An I/O error reading `dir`.
pub fn lease_dirs(dir: &Path) -> io::Result<Vec<LeaseId>> {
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

/// The lease sockets the service holds.
#[derive(Debug)]
pub struct Sockets {
    dir: PathBuf,
    bound: Mutex<HashMap<LeaseId, JoinHandle<()>>>,
    swept: Mutex<bool>,
}

impl Sockets {
    /// A manager for the egress bridge `dir`, with no socket bound.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            bound: Mutex::new(HashMap::new()),
            swept: Mutex::new(false),
        }
    }

    /// The leases whose socket is bound now: what a poll reports as held.
    pub fn held(&self) -> Vec<LeaseId> {
        let mut held: Vec<LeaseId> = self
            .bound
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        held.sort_by_key(|lease| *lease.as_bytes());
        held
    }

    /// Brings the sockets in line with the leases `egress` serves: binds a
    /// socket for each lease that has none (in the directory the runner
    /// made; a lease whose directory is not there yet is tried again at the
    /// next call), and unlinks the socket of each that is no longer served.
    /// The first call also unlinks the sockets of leases that are not
    /// served, which a stopped service left. No directory is ever removed.
    ///
    /// Must be called inside a Tokio runtime.
    pub fn sync<R: Resolver, C: Connector>(&self, egress: &Arc<Egress<R, C>>) {
        let served = egress.leases_served();
        let mut bound = self.bound.lock().unwrap_or_else(PoisonError::into_inner);
        let departed: Vec<LeaseId> = bound
            .keys()
            .filter(|lease| !served.contains(lease))
            .copied()
            .collect();
        for lease in departed {
            if let Some(task) = bound.remove(&lease) {
                task.abort();
            }
            if let Err(err) = remove_lease(&self.dir, &lease) {
                tracing::warn!(%lease, error = %err, "a lease's egress socket was not removed");
            }
        }
        let mut swept = self.swept.lock().unwrap_or_else(PoisonError::into_inner);
        if !*swept {
            *swept = true;
            match lease_dirs(&self.dir) {
                Ok(present) => {
                    for lease in present.into_iter().filter(|lease| !served.contains(lease)) {
                        if let Err(err) = remove_lease(&self.dir, &lease) {
                            tracing::warn!(%lease, error = %err, "a stale lease directory was not removed");
                        }
                    }
                }
                Err(err) => tracing::warn!(error = %err, "the egress bridge could not be read"),
            }
        }
        drop(swept);
        for lease in served {
            if bound.contains_key(&lease) {
                continue;
            }
            let listener = match bind_lease(&self.dir, &lease).and_then(UnixListener::from_std) {
                Ok(listener) => listener,
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    tracing::debug!(%lease, "the runner has not made the lease's egress directory yet");
                    continue;
                }
                Err(err) => {
                    tracing::warn!(%lease, error = %err, "a lease's egress socket was not bound");
                    continue;
                }
            };
            let service = Arc::clone(egress);
            bound.insert(lease, tokio::spawn(accept_loop(service, lease, listener)));
        }
    }
}

impl Sockets {
    /// Stops serving every socket and **leaves the bridge as it is**: used
    /// when a newer service has taken over, whose sockets are at the same
    /// paths and must not be unlinked from under it.
    pub fn forget_all(&self) {
        let mut bound = self.bound.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, task) in bound.drain() {
            task.abort();
        }
    }
}

impl Drop for Sockets {
    fn drop(&mut self) {
        let bound = self.bound.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (lease, task) in bound.drain() {
            task.abort();
            let _ = remove_lease(&self.dir, &lease);
        }
    }
}

async fn accept_loop<R: Resolver, C: Connector>(
    egress: Arc<Egress<R, C>>,
    lease: LeaseId,
    listener: UnixListener,
) {
    let open = Arc::new(Semaphore::new(CONNECTIONS_PER_SOCKET));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = Arc::clone(&open).try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let service = Arc::clone(&egress);
        tokio::spawn(async move {
            service.serve_connection(lease, stream).await;
            drop(permit);
        });
    }
}
