//! `stratum-egress-proxy`: host-side allowlisting HTTP `CONNECT` proxy over a
//! Unix domain socket for `network_mode: none` workspace containers.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use stratum_egress::{default_allowlist, serve_unix, Allowlist};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-egress-proxy",
    about = "Allowlisting HTTP CONNECT egress proxy over a Unix socket for Stratum workspaces"
)]
struct Args {
    /// Unix socket path to bind (e.g. /var/lib/stratum-egress/egress.sock).
    #[arg(long)]
    socket: PathBuf,
    /// Octal permissions for the Unix socket (default 0666; access is gated by
    /// directory permissions and container bind-mounts).
    #[arg(long, default_value = "666")]
    mode: String,
    /// Extra allowed domain patterns (exact host or `*.suffix`), repeatable.
    #[arg(long = "allow")]
    allow: Vec<String>,
    /// Optional newline-delimited allowlist file (lines starting with `#` are
    /// ignored). Added on top of defaults unless `--no-defaults` is passed.
    #[arg(long)]
    allowlist_file: Option<PathBuf>,
    /// Start from an empty allowlist instead of the built-in harness/registry
    /// defaults.
    #[arg(long)]
    no_defaults: bool,
    /// Allowed destination TCP ports (default 443).
    #[arg(long = "allow-port", default_values_t = [443u16])]
    allow_ports: Vec<u16>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let args = Args::parse();
    let mode = u32::from_str_radix(args.mode.trim_start_matches("0o"), 8)?;
    let mut patterns = if args.no_defaults {
        Vec::new()
    } else {
        default_allowlist()
    };
    patterns.extend(args.allow);
    if let Some(path) = args.allowlist_file {
        let text = std::fs::read_to_string(&path)?;
        patterns.extend(text.lines().map(str::to_owned));
    }

    let allowlist = Arc::new(Allowlist::new(patterns, args.allow_ports));
    if let Err(error) = serve_unix(&args.socket, mode, allowlist).await {
        // Another instance serves this socket: nothing was touched.
        if let Some(lock @ stratum_instance_lock::LockError::AlreadyServed(_)) =
            error.downcast_ref::<stratum_instance_lock::LockError>()
        {
            stratum_instance_lock::exit_already_served(lock);
        }
        return Err(error);
    }
    Ok(())
}
