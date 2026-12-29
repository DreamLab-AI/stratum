//! A stream that cannot be written does not panic.
use serde_json::json;
use std::{fs, process::Command};
use stratum_safe_io::probe::{keeps_status, reports_lost_output};

#[test]
fn lost_output_is_a_failure_and_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    // Too few events for a lesson: the command says so and makes nothing.
    let task = json!({"run_sha256":"00".repeat(32),"summary":{"scope":"rust","success":true,
        "events":[{"step":1,"tool":"test","status":"pass"}]}});
    fs::write(dir.path().join("task"), task.to_string()).unwrap();
    let plan = |source: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-candidates"));
        command.current_dir(dir.path());
        command.args(["lesson", "plan", source, "out"]);
        command
    };
    reports_lost_output(&mut plan("task"), 1);
    keeps_status(&mut plan("absent"), 1);
}
