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
