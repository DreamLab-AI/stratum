//! The shipped launcher. The release directory is fixed here and is not
//! read from the environment or the command line: both belong to the job.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let command: Vec<OsString> = std::env::args_os().skip(1).collect();
    ExitCode::from(stratum_start_gate::run(
        Path::new(stratum_start_gate::RELEASE_DIR),
        &command,
    ))
}
