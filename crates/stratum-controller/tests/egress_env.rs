//! `STRATUM_EGRESS_SOCKET_DIR` set in the environment with neither work flag
//! given: does clap's `requires_all` count a value that came from the
//! environment? The pods-only profile depends on the answer, because an
//! overlay that sets the variable on a node started without the work flags
//! would (if it counts) stop the node at argument parsing, in a restart loop.
//!
//! The binary is started with only `--state-dir`, so a parse that succeeds
//! would go on to run the server: the test gives it a few seconds, kills it
//! and reports which of the two happened.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn an_egress_directory_from_the_environment_needs_the_work_flags() {
    let state = tempfile::tempdir().expect("state dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .arg("serve")
        .arg("--state-dir")
        .arg(state.path())
        .env("STRATUM_EGRESS_SOCKET_DIR", "/run/egress")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stratumd");
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let status = status.unwrap_or_else(|| {
        panic!("clap did not refuse: the node started with the egress variable alone ({stderr})")
    });
    assert_eq!(status.code(), Some(2), "a usage error: {stderr}");
    assert!(
        stderr.contains("--runner-socket") && stderr.contains("--proxy-socket-dir"),
        "the refusal names the work flags: {stderr}"
    );
}
