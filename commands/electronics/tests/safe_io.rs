//! A named pipe is refused in time, and a stream that cannot be written does not panic.
//!
//! No simulator is started: each command is refused before that.
use std::process::Command;
use stratum_safe_io::probe::{keeps_status, refuses, Fifo};

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("circuit.cir");
    let spice = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-spice"));
        // A directory where the simulator should be: it cannot be started.
        command.env("STRATUM_NGSPICE", pipe.dir());
        command.env("STRATUM_NGSPICE_MODELS", pipe.dir());
        command
    };
    refuses(spice().arg(pipe.path()), 1, "circuit.cir");
    keeps_status(spice().arg("absent.cir"), 1);
    // The internal call that confines the simulator, with nothing to start.
    keeps_status(spice().arg("__jail"), 126);
}
