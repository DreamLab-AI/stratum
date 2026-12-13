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
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

pub use stratum_instance_lock::LockError;

/// The lock file in the state directory, which guards the usage database.
pub(crate) const STATE_LOCK: &str = "gateway.lock";
/// The lock file in the socket directory, which guards the sockets.
pub(crate) const SOCKET_LOCK: &str = ".gateway.lock";

/// An exclusive lock, held for as long as this value lives. The locking
/// itself is `stratum-instance-lock`, shared with the other host services.
#[derive(Debug)]
pub(crate) struct InstanceLock {
    // Held only so that the descriptor, and with it the lock, stays open.
    #[expect(dead_code, reason = "held for its drop, never read")]
    held: stratum_instance_lock::InstanceLock,
}

impl InstanceLock {
    /// Takes the lock on `<dir>/<name>` without waiting, making the
    /// directory (0700) and the file (0600) if absent.
    pub(crate) fn acquire(dir: &Path, name: &str) -> Result<Self, LockError> {
        if !dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|source| LockError::Io {
                    path: dir.to_owned(),
                    source,
                })?;
        }
        stratum_instance_lock::InstanceLock::acquire(&dir.join(name)).map(|held| Self { held })
    }
}
