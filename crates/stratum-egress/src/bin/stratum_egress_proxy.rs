//! `stratum-egress-proxy`: host-side allowlisting HTTP `CONNECT` proxy over a
//! Unix domain socket for `network_mode: none` workspace containers.
//!
//! By default a destination must be on the allowlist (built-in harness and
//! registry domains, `--allow` and every `--allowlist-file`). With
//! `--allow-any-public-host` any host name passes instead, for a
//! single-operator node that needs unhindered web access; IP literals, the
//! port list and the public-address check after DNS still apply.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use stratum_egress::proxy::BLOCKING_THREADS;
use stratum_egress::{default_allowlist, serve_unix, Allowlist, MAX_CONNECTIONS};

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
    /// Newline-delimited allowlist file, repeatable. Text from a `#` onwards
    /// is a comment. Added on top of defaults unless `--no-defaults` is passed.
    #[arg(long = "allowlist-file")]
    allowlist_files: Vec<PathBuf>,
    /// Start from an empty allowlist instead of the built-in harness/registry
    /// defaults.
    #[arg(long)]
    no_defaults: bool,
    /// Allowed destination TCP ports (default 443).
    #[arg(long = "allow-port", default_values_t = [443u16])]
    allow_ports: Vec<u16>,
    /// Accept any host name instead of matching the allowlist: open web
    /// access for a single-operator node. IP literals stay refused, the port
    /// list still applies, and only public addresses are dialled after DNS.
    /// Cannot be combined with the allowlist flags, which it would ignore.
    #[arg(
        long,
        conflicts_with_all = ["allow", "allowlist_files", "no_defaults"]
    )]
    allow_any_public_host: bool,
}

/// Builds the runtime `#[tokio::main]` would, with the blocking pool pinned
/// to [`BLOCKING_THREADS`] so the unit's `TasksMax` can be checked against it.
fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .max_blocking_threads(BLOCKING_THREADS)
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let args = Args::parse();
    let mode = u32::from_str_radix(args.mode.trim_start_matches("0o"), 8)?;
    let allowlist = if args.allow_any_public_host {
        Allowlist::any_public_host(args.allow_ports.clone())
    } else {
        let mut patterns = if args.no_defaults {
            Vec::new()
        } else {
            default_allowlist()
        };
        patterns.extend(args.allow);
        for path in &args.allowlist_files {
            let text = std::fs::read_to_string(path)
                .map_err(|e| anyhow::anyhow!("reading allowlist file {}: {e}", path.display()))?;
            patterns.extend(text.lines().map(str::to_owned));
        }
        Allowlist::new(patterns, args.allow_ports.clone())
    };
    if allowlist.is_any_public_host() {
        tracing::warn!(
            ports = ?args.allow_ports,
            "egress mode: any public host (no host allowlist; IP literals refused, only public addresses dialled)"
        );
    } else {
        tracing::info!(
            patterns = allowlist.pattern_count(),
            files = args.allowlist_files.len(),
            ports = ?args.allow_ports,
            "egress mode: allowlist"
        );
    }

    // A unit made by hand with the default soft limit of 1024 runs out of
    // descriptors before the connection cap and answers nothing (issue #76).
    // Said at start, where the operator reads it, and not enforced: the proxy
    // still serves what the limit allows.
    let open_files = rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
    if let Some(needed) =
        open_files.and_then(|limit| stratum_egress::descriptor_shortfall(limit, MAX_CONNECTIONS))
    {
        tracing::warn!(
            open_files = open_files.unwrap_or_default(),
            needed,
            cap = MAX_CONNECTIONS,
            "the open-file limit is below what the connection cap needs (two descriptors a tunnel); a burst will fail to accept before it is answered 503: set LimitNOFILE=4096 in the unit"
        );
    }

    let allowlist = Arc::new(allowlist);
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
