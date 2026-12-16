//! Does a service answer right now? The probes behind a feature's
//! `requires`.
//!
//! A socket requirement is met when a connection to the Unix socket is
//! accepted within [`CONNECT_TIMEOUT`] *and* the peer then keeps it open for
//! [`PEER_WAIT`]. `std`'s `UnixStream::connect` has no timeout, so the connect
//! runs on a short-lived thread that is abandoned if it does not report in
//! time. A connection that is closed straight away (end of file or a reset)
//! does not answer: the sidecar relay accepts first and only then dials its
//! upstream, and drops the client when that fails, so a bare `connect` would
//! pass for a stopped sidecar. A connection still open after the wait, or one
//! that sends something, answers. A sidecar requirement is the relay socket
//! `<name>-<port>.sock` in the sidecar directory, probed the same way. A
//! command requirement is met by an executable on `PATH`.
//!
//! Hub requirements share one local health request with a one-second timeout.
//! A capability allows up to three seconds for signed discovery.
//! Each ordinary requirement costs at most [`CONNECT_TIMEOUT`] + [`PEER_WAIT`], 800 ms,
//! which is under a second; requirements are probed one after another, so `N`
//! of them cost at most `N` × 800 ms. A healthy peer that sends nothing costs
//! the whole [`PEER_WAIT`].

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::check::which;
use crate::profile::Requirement;

/// How long a socket may take to accept before it counts as not answering.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// How long a connected peer is watched for closing the connection.
pub(crate) const PEER_WAIT: Duration = Duration::from_millis(300);

/// Probes a requirement against the real system. `sidecars` is the
/// directory holding the relay sockets.
///
/// # Errors
///
/// A short reason when the requirement is not met.
pub(crate) fn probe_with_hub(
    hub: &crate::hub::Snapshot,
    sidecars: &Path,
    requirement: &Requirement,
) -> Result<(), String> {
    match requirement {
        Requirement::Hub(name) => hub.require(sidecars, name),
        Requirement::Capability(id) => capability(sidecars, id),
        Requirement::Socket(path) => connect(path),
        Requirement::Sidecar { name, port } => {
            connect(&sidecars.join(format!("{name}-{port}.sock")))
        }
        Requirement::Command(name) => which(name)
            .map(|_| ())
            .ok_or_else(|| "not on PATH".to_owned()),
    }
}

/// Ask only the member's local socket. No command from a profile is run.
pub(crate) fn capability(sidecars: &Path, id: &str) -> Result<(), String> {
    let path = sidecars.join(format!("pod-{id}.sock"));
    let (tx, rx) = mpsc::channel();
    let expected = id.to_owned();
    std::thread::spawn(move || {
        let _ = tx.send(list_tools(&path, &expected).unwrap_or(false));
    });
    if rx.recv_timeout(Duration::from_secs(3)) == Ok(true) {
        Ok(())
    } else {
        Err(format!("no live tools from pod-{id}"))
    }
}

fn list_tools(path: &Path, id: &str) -> std::io::Result<bool> {
    use crate::check::{INIT, INITIALIZED, LIST};
    use std::io::{BufRead, BufReader, Write};
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    let mut peer = BufReader::new(stream);
    writeln!(peer.get_mut(), "{INIT}")?;
    let mut line = Vec::new();
    peer.by_ref().take(4096).read_until(b'\n', &mut line)?;
    let init: serde_json::Value = serde_json::from_slice(&line)?;
    if init["id"] != 1 || init["result"]["serverInfo"]["name"] != "stratum-app" {
        return Ok(false);
    }
    writeln!(peer.get_mut(), "{INITIALIZED}\n{LIST}")?;
    line.clear();
    peer.by_ref().take(16384).read_until(b'\n', &mut line)?;
    let list: serde_json::Value = serde_json::from_slice(&line)?;
    Ok(list["id"] == 2
        && list["result"]["_meta"]["installation"] == id
        && list["result"]["tools"].as_array().is_some_and(|t| {
            !t.is_empty() && t.len() <= 16 && t.iter().all(|tool| tool["name"].is_string())
        }))
}

fn connect(path: &Path) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let target: PathBuf = path.to_path_buf();
    std::thread::spawn(move || {
        // The receiver may have given up; there is nobody to tell.
        let _ = tx.send(UnixStream::connect(&target));
    });
    let mut stream = match rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return Err(format!("{} does not answer ({e})", path.display())),
        Err(_) => {
            return Err(format!(
                "{} did not answer within {} ms",
                path.display(),
                CONNECT_TIMEOUT.as_millis()
            ))
        }
    };
    stream
        .set_read_timeout(Some(PEER_WAIT))
        .map_err(|e| format!("{} could not be watched ({e})", path.display()))?;
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => Err(format!(
            "{} accepted and closed the connection (its upstream is probably down)",
            path.display()
        )),
        // Something was said: the peer is there.
        Ok(_) => Ok(()),
        // Still open after the wait.
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(()),
        Err(e) if e.kind() == ErrorKind::Interrupted => Ok(()),
        Err(e) => Err(format!("{} closed the connection ({e})", path.display())),
    }
}

#[cfg(test)]
pub(crate) fn probe(sidecars: &Path, requirement: &Requirement) -> Result<(), String> {
    probe_with_hub(&crate::hub::Snapshot::default(), sidecars, requirement)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn a_listening_socket_answers_and_an_absent_one_does_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("mem-8080.sock");
        let missing = probe(
            dir.path(),
            &Requirement::Sidecar {
                name: "mem".into(),
                port: 8080,
            },
        );
        assert!(missing.is_err());
        let _listener = UnixListener::bind(&sock).expect("bind");
        assert_eq!(
            probe(
                dir.path(),
                &Requirement::Sidecar {
                    name: "mem".into(),
                    port: 8080
                }
            ),
            Ok(())
        );
        assert_eq!(probe(dir.path(), &Requirement::Socket(sock)), Ok(()));
        assert!(probe(
            dir.path(),
            &Requirement::Command("surely-not-a-command-xyz".into())
        )
        .is_err());
    }

    #[test]
    fn m4_a_peer_that_accepts_and_drops_the_client_does_not_answer() {
        // What the sidecar relay does when its upstream is down.
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("down-9.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let relay = std::thread::spawn(move || {
            for _ in 0..2 {
                drop(listener.accept());
            }
        });
        for requirement in [
            Requirement::Sidecar {
                name: "down".into(),
                port: 9,
            },
            Requirement::Socket(sock),
        ] {
            let why = probe(dir.path(), &requirement).expect_err("a dropped client is no answer");
            assert!(why.contains("closed"), "{why}");
        }
        relay.join().expect("relay");
    }

    #[test]
    fn m4_a_peer_that_holds_the_connection_open_answers_within_the_bound() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("up.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let (done, stop) = mpsc::channel::<()>();
        let relay = std::thread::spawn(move || {
            let held = listener.accept();
            let _ = stop.recv();
            drop(held);
        });
        let started = std::time::Instant::now();
        assert_eq!(probe(dir.path(), &Requirement::Socket(sock)), Ok(()));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        drop(done);
        relay.join().expect("relay");
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn capability_needs_live_tools_for_the_requested_installation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let id = "ab".repeat(16);
        assert!(capability(dir.path(), &id).is_err());
        let sock = UnixListener::bind(dir.path().join(format!("pod-{id}.sock"))).expect("bind");
        for (installation, tools, ready) in [
            (id.clone(), serde_json::json!([]), false),
            ("cd".repeat(16), serde_json::json!([{"name":"echo"}]), false),
            (id.clone(), serde_json::json!([{"name":"echo"}]), true),
        ] {
            std::thread::scope(|scope| {
                scope.spawn(||{
                    let mut peer=BufReader::new(sock.accept().expect("accept").0);
                    let mut line=String::new();
                    peer.read_line(&mut line).expect("init");
                    writeln!(peer.get_mut(),"{}",serde_json::json!({"id":1,"result":{"serverInfo":{"name":"stratum-app"}}})).expect("init");
                    peer.read_line(&mut line).expect("notification");
                    peer.read_line(&mut line).expect("tools/list");
                    assert!(line.contains("tools/list"));
                    writeln!(peer.get_mut(),"{}",serde_json::json!({"id":2,"result":{"tools":tools,"_meta":{"installation":installation}}})).expect("tools");
                });
                assert_eq!(capability(dir.path(), &id).is_ok(), ready);
            });
        }
    }
}
