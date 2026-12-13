//! One `stratum-egress-proxy` and one `stratum-sidecar-relay` per socket: a
//! second start against a served socket exits with status 75, removes
//! nothing and leaves the first answering; a lock file left by a killed run
//! does not block a restart.

use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};
use stratum_instance_lock::EXIT_ALREADY_SERVED;

const PROXY: &str = env!("CARGO_BIN_EXE_stratum-egress-proxy");
const RELAY: &str = env!("CARGO_BIN_EXE_stratum-sidecar-relay");

/// Kills and reaps its child when dropped.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while UnixStream::connect(path).is_err() {
        assert!(Instant::now() < deadline, "{} never served", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Readiness by file, without connecting: a relay forwards every connection
/// to its sidecar, and a probe would be the one the sidecar accepts first.
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn proxy(socket: &Path) -> Command {
    let mut command = Command::new(PROXY);
    command.arg("--socket").arg(socket).stdout(Stdio::null());
    command
}

/// A CONNECT to a host the allowlist refuses is answered 403: proof the
/// proxy behind the socket is the one that is serving.
fn proxy_answers(socket: &Path) {
    let mut stream = UnixStream::connect(socket).expect("connect");
    stream
        .write_all(b"CONNECT blocked.example:443 HTTP/1.1\r\nHost: blocked.example:443\r\n\r\n")
        .expect("write");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer:?}");
}

#[test]
fn a_second_proxy_exits_75_and_the_first_keeps_its_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("egress.sock");
    let first = Reaped(proxy(&socket).stderr(Stdio::null()).spawn().expect("first"));
    wait_for(&socket);
    let inode = std::fs::symlink_metadata(&socket).expect("meta").ino();

    for _ in 0..2 {
        let second = proxy(&socket)
            .stderr(Stdio::piped())
            .output()
            .expect("second");
        assert_eq!(
            second.status.code(),
            Some(EXIT_ALREADY_SERVED),
            "{second:?}"
        );
        assert!(
            String::from_utf8_lossy(&second.stderr).contains("egress.sock.lock"),
            "{second:?}"
        );
        assert_eq!(
            std::fs::symlink_metadata(&socket)
                .expect("still there")
                .ino(),
            inode
        );
    }
    proxy_answers(&socket);

    // The first still removes its own socket on a clean stop, lock held.
    let pid = Pid::from_raw(i32::try_from(first.0.id()).expect("pid")).expect("pid");
    kill_process(pid, Signal::TERM).expect("term");
    let mut first = first;
    assert!(first.0.wait().expect("wait").success());
    assert!(!socket.exists());
}

#[test]
fn a_proxy_restarts_over_a_stale_lock_file_and_a_dead_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("egress.sock");
    let killed = Reaped(proxy(&socket).stderr(Stdio::null()).spawn().expect("old"));
    wait_for(&socket);
    let mut killed = killed;
    killed.0.kill().expect("kill");
    killed.0.wait().expect("wait");
    // SIGKILL left the socket file and the lock file, and no holder.
    assert!(socket.exists());
    assert!(dir.path().join("egress.sock.lock").exists());

    let restarted = Reaped(proxy(&socket).stderr(Stdio::null()).spawn().expect("new"));
    wait_for(&socket);
    proxy_answers(&socket);
    drop(restarted);
}

#[test]
fn the_proxy_lock_file_is_0600() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("egress.sock");
    let _proxy = Reaped(proxy(&socket).stderr(Stdio::null()).spawn().expect("proxy"));
    wait_for(&socket);
    let mode = std::fs::metadata(dir.path().join("egress.sock.lock"))
        .expect("lock file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

fn relay_config(dir: &Path, sidecar_port: u16) -> std::path::PathBuf {
    let sockets = dir.join("sockets");
    let config = dir.join("sidecars.toml");
    std::fs::write(
        &config,
        format!(
            "socket_dir = \"{}\"\nsocket_mode = \"600\"\n\n[[sidecar]]\nname = \"one\"\nport = {sidecar_port}\nconnect = \"127.0.0.1:{sidecar_port}\"\n",
            sockets.display()
        ),
    )
    .expect("config");
    config
}

fn relay(config: &Path) -> Command {
    let mut command = Command::new(RELAY);
    command.arg("--config").arg(config).stdout(Stdio::null());
    command
}

#[test]
fn a_second_relay_exits_75_and_the_first_keeps_every_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A sidecar the relay forwards to, so "answers" is an end-to-end byte.
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").expect("upstream");
    let port = upstream.local_addr().expect("addr").port();
    let config = relay_config(dir.path(), port);
    let socket = dir.path().join("sockets").join(format!("one-{port}.sock"));
    let first = Reaped(relay(&config).stderr(Stdio::null()).spawn().expect("first"));
    wait_for_file(&socket);
    let inode = std::fs::symlink_metadata(&socket).expect("meta").ino();

    let second = relay(&config)
        .stderr(Stdio::piped())
        .output()
        .expect("second");
    assert_eq!(
        second.status.code(),
        Some(EXIT_ALREADY_SERVED),
        "{second:?}"
    );
    assert!(
        String::from_utf8_lossy(&second.stderr).contains(".sidecar-relay.lock"),
        "{second:?}"
    );
    assert_eq!(
        std::fs::symlink_metadata(&socket)
            .expect("still there")
            .ino(),
        inode
    );

    // The first still relays a byte to the sidecar.
    let mut client = UnixStream::connect(&socket).expect("connect");
    let (mut upstream_side, _) = upstream.accept().expect("relayed");
    client.write_all(b"ping").expect("write");
    let mut got = [0u8; 4];
    upstream_side.read_exact(&mut got).expect("read");
    assert_eq!(&got, b"ping");

    let pid = Pid::from_raw(i32::try_from(first.0.id()).expect("pid")).expect("pid");
    kill_process(pid, Signal::TERM).expect("term");
    let mut first = first;
    assert!(first.0.wait().expect("wait").success());
    assert!(!socket.exists());
}

#[test]
fn a_relay_restarts_over_a_stale_lock_file_and_a_dead_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let upstream = std::net::TcpListener::bind("127.0.0.1:0").expect("upstream");
    let port = upstream.local_addr().expect("addr").port();
    let config = relay_config(dir.path(), port);
    let socket = dir.path().join("sockets").join(format!("one-{port}.sock"));
    let mut old = Reaped(relay(&config).stderr(Stdio::null()).spawn().expect("old"));
    wait_for_file(&socket);
    old.0.kill().expect("kill");
    old.0.wait().expect("wait");
    assert!(socket.exists());

    let _new = Reaped(relay(&config).stderr(Stdio::null()).spawn().expect("new"));
    wait_for_file(&socket);
    let mode = std::fs::metadata(dir.path().join("sockets/.sidecar-relay.lock"))
        .expect("lock file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}
