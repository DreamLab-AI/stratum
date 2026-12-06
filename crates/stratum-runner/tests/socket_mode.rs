//! Plan §3.8 and risk 2: `runner.sock` is mode 0660 after `bind()`, even
//! under a restrictive umask; a stale socket is replaced; any other file
//! at the path refuses. Its own test binary, because the umask is
//! process-wide.

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};

use rustix::fs::Mode;
use rustix::process::umask;
use stratum_runner::server::{bind_socket, SOCKET_MODE};

#[tokio::test]
async fn e3b_33_the_socket_is_0660_after_bind_under_umask_077() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("runner.sock");
    let previous = umask(Mode::from_raw_mode(0o077));
    let first = bind_socket(&path);
    let stale_replaced = {
        drop(first);
        bind_socket(&path)
    };
    umask(previous);
    let listener = stale_replaced.expect("a stale socket is replaced");
    let meta = fs::symlink_metadata(&path).expect("the socket exists");
    assert!(meta.file_type().is_socket(), "a socket");
    assert_eq!(
        meta.permissions().mode() & 0o777,
        SOCKET_MODE,
        "0660 despite umask 077"
    );
    assert_eq!(SOCKET_MODE, 0o660, "the contract's mode");
    drop(listener);
}

#[tokio::test]
async fn e3b_33_a_file_that_is_not_a_socket_refuses() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("runner.sock");
    fs::write(&path, b"keep me").expect("writes");
    let err = bind_socket(&path).expect_err("refused");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(
        fs::read(&path).expect("still there"),
        b"keep me",
        "left alone"
    );
}

#[tokio::test]
async fn a_clean_stop_removes_its_own_socket_and_only_its_own() {
    use stratum_runner::server::{unlink_if_ours, SocketIdentity};
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("runner.sock");

    // Ours: removed.
    let first = bind_socket(&path).expect("binds");
    let ours = SocketIdentity::of(&path).expect("a socket");
    drop(first);
    assert!(unlink_if_ours(&path, ours).expect("removes"), "removed");
    assert!(!path.exists(), "nothing left in the bridge");

    // Already gone: not an error.
    assert!(!unlink_if_ours(&path, ours).expect("gone"), "nothing to do");

    // A later runner's socket at the same path: left alone. The older socket
    // file is renamed, not dropped, so its inode stays in use and the newer
    // one cannot be given the same number.
    let older = bind_socket(&path).expect("binds");
    let old_identity = SocketIdentity::of(&path).expect("a socket");
    let kept = dir.path().join("older.sock");
    fs::rename(&path, &kept).expect("renames");
    let newer = bind_socket(&path).expect("binds the newer socket");
    assert_ne!(
        SocketIdentity::of(&path).expect("a socket"),
        old_identity,
        "two live sockets are two files"
    );
    assert!(
        !unlink_if_ours(&path, old_identity).expect("checks"),
        "the newer socket is not removed"
    );
    assert!(path.exists(), "still there");
    drop((older, newer));
    fs::remove_file(&kept).ok();

    // Not a socket: left alone.
    fs::remove_file(&path).ok();
    fs::write(&path, b"keep me").expect("writes");
    assert!(
        !unlink_if_ours(&path, ours).expect("checks"),
        "a file is not removed"
    );
    assert_eq!(fs::read(&path).expect("still there"), b"keep me");
}
