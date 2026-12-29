//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

fn visualize(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-visualize"));
    command.current_dir(dir).env("PATH", dir).args(args);
    command.env("VISUALIZE_HOME", dir.join("absent"));
    command
}

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("part.glb");
    let dir = pipe.dir();
    let refused = "not a regular file";
    refuses(
        &mut visualize(dir, &["glb", "inspect", "part.glb"]),
        1,
        refused,
    );
    keeps_status(&mut visualize(dir, &[]), 2);
    keeps_status(&mut visualize(dir, &["no-such-tool"]), 1);
    for args in [&["--help"][..], &["info"], &["files", "."]] {
        reports_lost_output(&mut visualize(dir, args), 1);
    }
}
