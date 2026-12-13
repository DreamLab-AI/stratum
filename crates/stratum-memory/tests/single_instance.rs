//! One `stratum-memory` per socket: a second start against a served socket
//! exits with status 75 and removes nothing, and a lock file left by an
//! earlier run does not block a start.
//!
//! The lock is taken before the database is opened, so these run without a
//! database: the "running" instance is a test-held lock beside a live
//! listener, which is exactly what a running instance presents.

use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Command, Output};

use stratum_instance_lock::{lock_path_for, InstanceLock, EXIT_ALREADY_SERVED};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-memory");

fn run(socket: &Path, extra: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--socket")
        .arg(socket)
        .args(["--pg-db", "memory", "--pg-user", "memory"])
        .arg("--pg-password-file")
        .arg(socket.with_file_name("no-such-password"))
        .args(extra)
        .output()
        .expect("spawn")
}

#[test]
fn a_second_instance_exits_75_and_leaves_the_served_socket_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("memory.sock");
    let _held = InstanceLock::acquire(&lock_path_for(&socket)).expect("first instance's lock");
    let listener = UnixListener::bind(&socket).expect("first instance's socket");
    let inode = std::fs::symlink_metadata(&socket).expect("meta").ino();

    let second = run(&socket, &[]);
    assert_eq!(
        second.status.code(),
        Some(EXIT_ALREADY_SERVED),
        "{second:?}"
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("memory.sock.lock"), "{stderr}");
    assert!(stderr.contains("already served"), "{stderr}");

    assert_eq!(
        std::fs::symlink_metadata(&socket)
            .expect("still there")
            .ino(),
        inode,
        "the served socket was replaced"
    );
    // The first instance still answers: a client connects and is accepted.
    let client = UnixStream::connect(&socket).expect("connect");
    let (_stream, _) = listener.accept().expect("accept");
    drop(client);
}

#[test]
fn a_held_grant_socket_lock_also_refuses_the_start() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("member").join("memory.sock");
    let grant = dir.path().join("grants").join("grant.sock");
    std::fs::create_dir_all(grant.parent().expect("parent")).expect("mkdir");
    let _held = InstanceLock::acquire(&lock_path_for(&grant)).expect("grant lock");
    let listener = UnixListener::bind(&grant).expect("grant socket");
    let inode = std::fs::symlink_metadata(&grant).expect("meta").ino();

    let second = run(&socket, &["--grant-socket", grant.to_str().expect("utf8")]);
    assert_eq!(
        second.status.code(),
        Some(EXIT_ALREADY_SERVED),
        "{second:?}"
    );
    assert_eq!(
        std::fs::symlink_metadata(&grant).expect("meta").ino(),
        inode
    );
    assert!(!socket.exists(), "the member socket was created");
    drop(listener);
}

#[test]
fn a_stale_lock_file_and_socket_do_not_block_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("memory.sock");
    // What a killed instance leaves: the lock file with no holder, a dead
    // socket. The restart gets past the lock and fails later, for the
    // missing password file (an I/O error), with the ordinary status 1.
    drop(InstanceLock::acquire(&lock_path_for(&socket)).expect("make the lock file"));
    drop(UnixListener::bind(&socket).expect("dead socket"));

    let restart = run(&socket, &[]);
    assert_eq!(restart.status.code(), Some(1), "{restart:?}");
    // The password file is read right after the lock: the lock did not stop it.
    assert!(
        !String::from_utf8_lossy(&restart.stderr).contains("already served"),
        "{restart:?}"
    );
}

#[test]
fn a_grant_path_that_is_refused_leaves_no_lock_file_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("memory.sock");
    let same = socket.to_str().expect("utf8").to_owned();
    let inside = dir.path().join("grant.sock");
    let through_dots = dir.path().join(".").join("memory.sock");

    for (grant, message) in [
        (same.as_str(), "must not be the path given to --socket"),
        (
            through_dots.to_str().expect("utf8"),
            "must not be the path given to --socket",
        ),
        (
            inside.to_str().expect("utf8"),
            "must not be in the directory of --socket",
        ),
    ] {
        let refused = run(&socket, &["--grant-socket", grant]);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(message),
            "{refused:?}"
        );
        let left: Vec<_> = std::fs::read_dir(dir.path()).expect("dir").collect();
        assert!(left.is_empty(), "left behind: {left:?}");
    }
}
