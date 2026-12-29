//! A stream that cannot be written does not panic.
use std::process::Command;
use stratum_safe_io::probe::{keeps_status, Fifo};

/// Neither engine is started: each command is refused before that.
#[test]
fn a_lost_standard_error_keeps_the_status() {
    let dir = Fifo::new("unused");
    let render = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-shape-render"));
        command.env("STRATUM_BOB", dir.dir()).env("PATH", dir.dir());
        command
    };
    keeps_status(render().args(["absent.pipe", "out.png"]), 1);
    keeps_status(render().arg("--bob-reference"), 1);
    // The internal call that confines Bob, with nothing to start.
    keeps_status(render().arg("__jail"), 126);
    keeps_status(render().args(["__jail", "--", "/absent"]), 126);
}
