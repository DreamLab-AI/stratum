//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

fn chain(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-chain"));
    command.current_dir(dir).args(args);
    command
}

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("pipe");
    let dir = pipe.dir();
    let flow = r#"{"name":"demo","steps":[{"id":"one","task":"first"}]}"#;
    fs::write(dir.join("flow"), flow).unwrap();
    fs::write(dir.join("seed"), "raw\n").unwrap();
    let start = chain(dir, &["start", "flow", "seed", "state"]).output();
    assert!(start.unwrap().status.success());

    refuses(&mut chain(dir, &["status", "pipe"]), 1, "regular file");
    let below = "Not a directory";
    refuses(&mut chain(dir, &["status", "pipe/state"]), 1, below);
    reports_lost_output(&mut chain(dir, &["status", "state"]), 1);
    keeps_status(&mut chain(dir, &["status", "absent"]), 1);
}

/// What follows the last newline is written and counted like the rest.
#[test]
fn read_keeps_a_last_line_without_a_newline() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let flow = r#"{"name":"demo","steps":[{"id":"one","task":"first"}]}"#;
    fs::write(dir.join("flow"), flow).unwrap();
    fs::write(dir.join("seed"), "raw").unwrap();
    let json = |args: &[&str]| -> serde_json::Value {
        let done = chain(dir, args).output().unwrap();
        assert!(done.status.success(), "{done:?}");
        serde_json::from_slice(&done.stdout).unwrap()
    };
    for (state, result) in [
        ("short", "no newline"),
        ("tail", "first\nlast, no newline"),
        ("whole", "first\nlast\n"),
    ] {
        let started = json(&["start", "flow", "seed", state]);
        let checkpoint = started["checkpoint"].as_str().unwrap();
        let take = ["take", state, "--checkpoint", checkpoint, "--worker", "me"];
        let packet = json(&take);
        fs::write(dir.join("result"), result).unwrap();
        let ticket = packet["ticket"].as_str().unwrap();
        json(&["finish", state, "--ticket", ticket, "result"]);

        let read = chain(dir, &["read", state]).output().unwrap();
        assert!(read.status.success());
        assert_eq!(read.stdout, result.as_bytes());
        reports_lost_output(&mut chain(dir, &["read", state]), 1);
    }
}
