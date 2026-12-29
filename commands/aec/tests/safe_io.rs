//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::process::Command;
use stratum_safe_io::probe::{refuses, reports_lost_output, Fifo};

fn aec(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-aec"));
    command.args(args);
    command
}

#[test]
fn a_named_pipe_is_refused_in_time() {
    let pipe = Fifo::new("schedule.csv");
    refuses(aec(&["check"]).arg(pipe.path()), 1, "not a regular file");
}

#[test]
fn lost_output_is_a_failure_and_not_a_panic() {
    for args in [&["list"][..], &["template"]] {
        reports_lost_output(&mut aec(args), 1);
    }
}
