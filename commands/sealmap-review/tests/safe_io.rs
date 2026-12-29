//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

fn review(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-sealmap-review"));
    command.current_dir(dir).args(args);
    command
}

#[test]
fn pipes_and_lost_streams() {
    // A preview directory whose preview is the pipe.
    let pipe = Fifo::new("preview.json");
    let dir = pipe.dir();
    let refused = "not a regular file";
    refuses(
        &mut review(dir, &["check", ".", "--digest", "00"]),
        1,
        refused,
    );

    fs::write(dir.join("topic.mmd"), "flowchart LR\nA --> B\n").unwrap();
    let mut prepare = review(dir, &["prepare", "out", "topic.mmd", "--revision", "3"]);
    prepare.args(["--installation", "0123456789abcdef0123456789abcdef"]);
    prepare.args([
        "--origin",
        "https://node.invalid",
        "--data-class",
        "private",
    ]);
    let made = prepare.output().unwrap();
    let said = String::from_utf8(made.stdout).unwrap();
    let digest = said.split_whitespace().last().unwrap();
    reports_lost_output(&mut review(dir, &["check", "out", "--digest", digest]), 1);
    keeps_status(&mut review(dir, &["check", "out", "--digest", "00"]), 1);
}
