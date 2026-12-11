//! The egress proxy stops cleanly on SIGTERM (what `docker stop` sends) and
//! on SIGINT, removing its socket, including when the signal arrives the
//! instant the socket appears.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-egress-proxy");

/// Kills and reaps its child when dropped, so a failed assertion never leaves
/// a proxy running.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(socket: &Path) -> Reaped {
    Reaped(
        Command::new(BIN)
            .arg("--socket")
            .arg(socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the egress proxy"),
    )
}

fn stop_at_first_sight_of_the_socket(signal: Signal) {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("egress.sock");
    let mut child = spawn(&socket);
    let pid = Pid::from_raw(i32::try_from(child.0.id()).expect("pid")).expect("pid");
    let started = Instant::now();
    while !socket.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the proxy did not bind"
        );
        std::thread::yield_now();
    }
    kill_process(pid, signal).expect("signal the proxy");
    let status = loop {
        if let Some(status) = child.0.try_wait().expect("wait") {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the proxy did not stop on the signal"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "exit status {status}");
    assert!(!socket.exists(), "the socket was left behind");
}

#[test]
fn sigterm_stops_the_proxy_cleanly_and_removes_its_socket() {
    for _ in 0..3 {
        stop_at_first_sight_of_the_socket(Signal::TERM);
    }
}

#[test]
fn sigint_stops_the_proxy_cleanly_and_removes_its_socket() {
    stop_at_first_sight_of_the_socket(Signal::INT);
}
