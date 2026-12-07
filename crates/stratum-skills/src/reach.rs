//! Does a service answer right now? The probes behind a feature's
//! `requires`.
//!
//! A socket requirement is met when a connection to the Unix socket is
//! accepted within [`CONNECT_TIMEOUT`]. `std`'s `UnixStream::connect` has no
//! timeout, so the connect runs on a short-lived thread that is abandoned if
//! it does not report in time. A sidecar requirement is the relay socket
//! `<name>-<port>.sock` in the sidecar directory, checked the same way; the
//! TCP leg through the bridge that `check` also exercises is not. A command
//! requirement is met by an executable on `PATH`.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::check::which;
use crate::profile::Requirement;

/// How long a socket may take to accept before it counts as not answering.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// Probes a requirement against the real system. `sidecars` is the
/// directory holding the relay sockets.
///
/// # Errors
///
/// A short reason when the requirement is not met.
pub(crate) fn probe(sidecars: &Path, requirement: &Requirement) -> Result<(), String> {
    match requirement {
        Requirement::Socket(path) => connect(path),
        Requirement::Sidecar { name, port } => {
            connect(&sidecars.join(format!("{name}-{port}.sock")))
        }
        Requirement::Command(name) => which(name)
            .map(|_| ())
            .ok_or_else(|| "not on PATH".to_owned()),
    }
}

fn connect(path: &Path) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let target: PathBuf = path.to_path_buf();
    std::thread::spawn(move || {
        // The receiver may have given up; there is nobody to tell.
        let _ = tx.send(UnixStream::connect(&target).map(|_| ()));
    });
    match rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("{} does not answer ({e})", path.display())),
        Err(_) => Err(format!(
            "{} did not answer within {} ms",
            path.display(),
            CONNECT_TIMEOUT.as_millis()
        )),
    }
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
}
