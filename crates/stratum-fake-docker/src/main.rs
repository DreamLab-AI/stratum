//! `stratum-fake-docker`: the test-only fake Docker engine. See the
//! `stratum_fake_docker` crate documentation for the API subset it serves
//! and its control routes; this file only reads flags and runs it.

use std::io::Write as _;
use std::process::ExitCode;

use clap::Parser as _;
use stratum_fake_docker::Args;

#[tokio::main]
async fn main() -> ExitCode {
    let own: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(code) = stratum_fake_docker::hold_entry(&own) {
        return ExitCode::from(code);
    }
    let args = Args::parse();
    match stratum_fake_docker::run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "stratum-fake-docker: {err:#}");
            ExitCode::FAILURE
        }
    }
}
