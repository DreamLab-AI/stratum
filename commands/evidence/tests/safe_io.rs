//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

const PLAN: &str = env!("CARGO_BIN_EXE_stratum-plan");
const RUN: &str = env!("CARGO_BIN_EXE_stratum-experiment");
const PROVENANCE: &str = env!("CARGO_BIN_EXE_stratum-provenance");

fn command(dir: &Path, bin: &str, args: &[&str]) -> Command {
    let mut command = Command::new(bin);
    command.current_dir(dir).args(args);
    command
}

#[test]
fn a_named_pipe_is_refused_in_time() {
    let pipe = Fifo::new("pipe");
    let dir = pipe.dir();
    fs::write(dir.join("paper.pdf"), "example").unwrap();
    let file = "not a regular file";
    for (bin, args, says) in [
        (PROVENANCE, &["record", "paper.pdf", "pipe"][..], file),
        (RUN, &["--journal", "pipe", "status"], file),
        (RUN, &["--journal", "pipe/log", "status"], "Not a directory"),
        (PLAN, &["--root", "pipe", "check"], "Not a directory"),
    ] {
        refuses(&mut command(dir, bin, args), 1, says);
    }
}

#[test]
fn lost_output_is_a_failure_and_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let plan = |args: &[&str]| command(dir.path(), PLAN, args);
    let init = ["init", "Demo", "--stack", "Rust", "--description", "Test"];
    for args in [&init[..], &["new", "sprint", "One"]] {
        assert!(plan(args).output().unwrap().status.success());
    }
    reports_lost_output(&mut plan(&["check"]), 1);
    keeps_status(&mut plan(&["--root", "absent", "check"]), 1);
}
