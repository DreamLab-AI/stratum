//! A stream that cannot be written does not panic.
use std::{fs, process::Command};
use stratum_safe_io::probe::{keeps_status, reports_lost_output, Fifo};

#[test]
fn lost_streams_keep_the_status() {
    // The pipe is no profile, so the scan passes over it.
    let profiles = Fifo::new("pipe.json");
    let profile = r#"{"type":"machine","name":"Printer"}"#;
    fs::write(profiles.dir().join("printer.json"), profile).unwrap();
    let list = |profiles: &std::path::Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-slice"));
        command.args(["--list", "machine", "--profiles"]);
        command.arg(profiles);
        command
    };
    reports_lost_output(&mut list(profiles.dir()), 1);
    keeps_status(&mut list(&profiles.dir().join("absent")), 1);
}
