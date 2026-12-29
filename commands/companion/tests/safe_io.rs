//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use serde_json::json;
use std::{fs, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

fn companion(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-companion"));
    command.current_dir(dir).env("PATH", dir).args(args);
    command
}

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("pipe");
    let dir = pipe.dir();
    let spec = json!({"mode":"challenge","model":"local","timeout_seconds":1,"input_bytes":1024,
        "answer_bytes":24,"question":"Why?","files":[{"path":"source","first":1,"last":1}]});
    fs::write(dir.join("spec"), spec.to_string()).unwrap();
    fs::write(dir.join("source"), "line\n").unwrap();
    let plan = companion(dir, &["plan", "spec", "run"]).output();
    assert!(plan.unwrap().status.success());

    refuses(&mut companion(dir, &["plan", "pipe", "new"]), 1, "regular");
    refuses(&mut companion(dir, &["status", "pipe"]), 1, "directory");
    reports_lost_output(&mut companion(dir, &["status", "run"]), 1);
    keeps_status(&mut companion(dir, &["status", "absent"]), 1);
}
