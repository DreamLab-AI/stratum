//! A stream that cannot be written does not panic.
use std::process::Command;
use stratum_safe_io::probe::{keeps_status, reports_lost_output};

#[test]
fn lost_streams_keep_the_status() {
    let optimise = |tilt: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_solar-optimize"));
        command.args(["--lat", "52.2", "--lon", "-1.5", "--area-ha", "20"]);
        command.args(["--tilt", tilt]);
        command
    };
    reports_lost_output(&mut optimise("30"), 1);
    keeps_status(&mut optimise("steep"), 2);
    // A site outside the bounds is refused before any request is made.
    let mut fetch = Command::new(env!("CARGO_BIN_EXE_pvgis-fetch"));
    fetch.args(["--lat", "0", "--lon", "0", "--kwp", "1"]);
    keeps_status(&mut fetch, 2);
}
