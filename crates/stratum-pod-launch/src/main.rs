//! `stratum-pod-launch`: the pod container's entrypoint. See the library
//! documentation for what it does.

use std::io::{self, Write as _};
use std::process::ExitCode;

use clap::Parser as _;
use stratum_pod_launch::{run, Args};

fn main() -> ExitCode {
    let args = Args::parse();
    let mut stderr = io::stderr().lock();
    match run(args, &mut stderr) {
        Ok(never) => match never {},
        Err(err) => {
            let _ = writeln!(stderr, "stratum-pod-launch: {err}");
            ExitCode::from(err.exit_code())
        }
    }
}
