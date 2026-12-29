//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("map.json");
    let reports = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-reports"));
        command.current_dir(pipe.dir()).env("PATH", pipe.dir());
        command
    };
    let refused = "not a regular file";
    refuses(reports().args(["map", "map.json", "out"]), 1, refused);
    keeps_status(reports().args(["map", "absent.json", "out"]), 1);

    // Stand-ins for the report toolchain: the check needs only their status.
    for tool in ["latexmk", "pdflatex", "pdfinfo", "pdftotext", "pdftoppm"] {
        let path = pipe.dir().join(tool);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    reports_lost_output(reports().arg("preflight"), 1);
}
