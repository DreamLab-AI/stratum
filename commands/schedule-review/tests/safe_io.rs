//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::process::Command;
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("jobs.json");
    let review = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-schedule-review"));
        command.args(["--zone", "UTC", "--at", "2030-01-01T00:02:00Z"]);
        command
    };
    let example = "../../skills/scheduling/scheduled-jobs/examples/jobs.json";
    refuses(review().arg(pipe.path()), 1, "regular snapshot required");
    reports_lost_output(review().arg(example), 1);
    keeps_status(review().arg("/absent"), 1);
}
