//! Binding the controller's Unix sockets: `tenant.sock` and `gate.sock` in
//! the run directory, and `proxy.sock` (Step 3b-2) alone in the proxy
//! socket directory.
//!
//! A socket is bound under a private temporary name, set to mode `0600`,
//! and renamed onto its final name, so it never exists under its final name
//! with a wider mode. A leftover file at the final name is replaced only if
//! it is a socket (from a previous run that crashed); anything else refuses
//! the start.

use std::io;
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::Path;

use tokio::net::UnixListener;

use crate::fsutil;

/// File name of the tenant socket in the run directory.
pub const TENANT_SOCKET_NAME: &str = "tenant.sock";

/// File name of the gate socket in the run directory.
pub const GATE_SOCKET_NAME: &str = "gate.sock";

/// File name of the proxy socket in the proxy socket directory
/// (`stratumd serve --proxy-socket-dir`), Step 3b-2. The proxy mounts that
/// directory read-only; nothing else is in it.
pub const PROXY_SOCKET_NAME: &str = "proxy.sock";

/// File name of the egress socket in the egress socket directory
/// (`stratumd serve --egress-socket-dir`), Step 4f, slice 3. The egress
/// service mounts that directory read-only; nothing else is in it, and the
/// pod proxy does not mount it.
pub(crate) const EGRESS_SOCKET_NAME: &str = "egress.sock";

/// Mode of every controller socket.
const SOCKET_MODE: u32 = 0o600;

/// Binds `run_dir/name` with mode `0600` (also used for `proxy.sock` in its
/// own directory).
///
/// # Errors
///
/// An I/O error when the run directory cannot be created, when something
/// other than a socket holds the name ([`io::ErrorKind::AlreadyExists`]),
/// or when binding fails.
pub(crate) fn bind(run_dir: &Path, name: &str) -> io::Result<UnixListener> {
    fsutil::create_dir_all(run_dir)?;
    let target = run_dir.join(name);
    match std::fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_socket() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "run directory holds a non-socket file at the socket name",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let temporary = run_dir.join(format!(".{name}.tmp-{}", fsutil::random_hex(8)?));
    let listener = UnixListener::bind(&temporary)?;
    let placed = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(SOCKET_MODE))
        .and_then(|()| std::fs::rename(&temporary, &target));
    if let Err(err) = placed {
        let _ = std::fs::remove_file(&temporary);
        return Err(err);
    }
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};

    use super::bind;

    #[tokio::test]
    async fn sockets_are_private_and_replace_only_stale_sockets() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let run = dir.path().join("run");
        let first = bind(&run, "tenant.sock").expect("bind");
        let meta = std::fs::symlink_metadata(run.join("tenant.sock")).expect("stat");
        assert!(meta.file_type().is_socket(), "a socket");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600, "owner-only");
        drop(first);
        let _second = bind(&run, "tenant.sock").expect("a stale socket is replaced");
        std::fs::write(run.join("gate.sock"), b"not a socket").expect("plant a file");
        assert!(
            bind(&run, "gate.sock").is_err(),
            "a regular file is not replaced"
        );
        let names: Vec<_> = std::fs::read_dir(&run)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| !n.contains(".tmp-")),
            "no temporary left: {names:?}"
        );
    }
}
