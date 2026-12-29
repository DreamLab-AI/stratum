//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("pipe");
    let places = pipe.dir().join("places.json");
    fs::write(&places, r#"{"park":"51.5,-0.13,51.501,-0.129"}"#).unwrap();
    let geocode = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-terrain"));
        command.arg("geocode");
        command
    };
    refuses(geocode().arg(pipe.path()).arg("park"), 1, "regular file");
    reports_lost_output(geocode().arg(places).arg("park"), 1);

    // 2 is this command's status for an incomplete review.
    let mut review = Command::new(env!("CARGO_BIN_EXE_stratum-review"));
    review.args(["/absent", "--rules", "/absent"]);
    keeps_status(&mut review, 2);
}
