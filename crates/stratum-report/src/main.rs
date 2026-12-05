//! `stratum-report`: the report application. The image runs it with no
//! argument; the fake container engine appends `--lease-dir <dir>` and, for
//! a job with a workspace slot, `--workspace-dir <dir>`, which the report
//! accepts and does not use.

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
    /// The workspace directory [default: /workspace]. Accepted and not
    /// used: the report keeps nothing in a workspace.
    #[arg(long = "workspace-dir", value_name = "DIR")]
    _workspace_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // `--help` and `--version` are answers, not usage errors.
            let _ = err.print();
            return ExitCode::from(if err.use_stderr() { 64 } else { 0 });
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
