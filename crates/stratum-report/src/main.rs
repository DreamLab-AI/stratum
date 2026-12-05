//! `stratum-report`: the report application. The image runs it with no
//! argument; the fake container engine appends `--lease-dir <dir>`.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use stratum_node_sdk::client::{socket_in, LeaseClient, DEFAULT_LEASE_DIR};
use stratum_node_sdk::env::JobEnvironment;

/// The report application of a Stratum node.
#[derive(Debug, Parser)]
#[command(name = "stratum-report", version)]
struct Cli {
    /// The directory holding the lease socket `pod.sock`.
    #[arg(long, default_value = DEFAULT_LEASE_DIR)]
    lease_dir: PathBuf,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return ExitCode::from(64);
        }
    };
    let env = match JobEnvironment::from_process() {
        Ok(env) => env,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "stratum-report: {err}");
            return ExitCode::from(1);
        }
    };
    let client = LeaseClient::new(socket_in(&cli.lease_dir), env);
    let finished = stratum_report::report::run(&client, &mut std::io::stderr());
    let _ = writeln!(std::io::stdout(), "{}", finished.to_line());
    ExitCode::from(finished.exit_code())
}
