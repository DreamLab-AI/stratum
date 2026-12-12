//! `stratum-egress-jobs`: the egress service for jobs (Step 4f, slices 3 and 4).
//!
//! It polls the controller's `egress.sock` once a second, makes a socket
//! for each lease the controller lists in `<egress bridge>/<lease>/` and
//! tunnels `CONNECT` through it to the destinations listed for that lease,
//! and nowhere else. It holds no key, no lease secret and no policy of its
//! own; see [`stratum_egress::jobs`] for what it enforces and in what
//! order.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use stratum_egress::jobs::{
    parse_host_addresses, read_own_networks, run_poller, Egress, Limits, PollerConfig, Sockets,
    SystemResolver, TcpConnector, HOST_ADDRESSES_ENV,
};
use stratum_work_wire::BootId;

#[derive(Debug, Parser)]
#[command(
    name = "stratum-egress-jobs",
    about = "Approved egress for Stratum jobs: per-lease CONNECT sockets to the destinations the controller lists"
)]
struct Args {
    /// The controller's egress socket (in Compose, /run/egress/egress.sock).
    #[arg(long, default_value = stratum_work_wire::egress::EGRESS_SOCKET_PATH)]
    controller_socket: PathBuf,
    /// The egress bridge directory, in which `<lease>/egress.sock` is made.
    /// It must not be the lease bridge.
    #[arg(long)]
    bridge: PathBuf,
    /// An address the node host holds, as a CIDR (`192.0.2.7/32`); repeat
    /// for each. Also read, comma-separated, from
    /// `STRATUM_EGRESS_HOST_ADDRESSES`. An address in one is never dialled
    /// as a LAN address, and with none the LAN class reaches nothing.
    #[arg(long = "host-address", value_name = "CIDR")]
    host_addresses: Vec<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    // Before any socket is made: a stop at any later time is held for the
    // select below instead of killing the process by default action.
    let mut stop = stratum_egress::StopSignals::install()?;
    let boot = BootId::generate().map_err(|err| anyhow::anyhow!("no boot identifier: {err}"))?;
    let environment = std::env::var(HOST_ADDRESSES_ENV).ok();
    let host_addresses = parse_host_addresses(&args.host_addresses, environment.as_deref())
        .map_err(|err| anyhow::anyhow!(err))?;
    if host_addresses.is_empty() {
        tracing::warn!(
            "no host address was given (--host-address, {HOST_ADDRESSES_ENV}): every LAN tunnel is refused (host_addresses_unset) while LAN ranges are configured"
        );
    }
    let egress = Egress::new(SystemResolver, TcpConnector, Limits::default());
    egress.set_host_addresses(host_addresses);
    let sockets = Arc::new(Sockets::new(&args.bridge));
    tracing::info!(bridge = %args.bridge.display(), %boot, "stratum-egress-jobs starting");
    let config = PollerConfig {
        controller_socket: args.controller_socket,
        boot,
        own_networks: read_own_networks,
    };
    tokio::select! {
        () = run_poller(config, egress, Arc::clone(&sockets)) => {}
        () = stop.wait() => {
            tracing::info!("shutting down stratum-egress-jobs");
        }
    }
    drop(sockets);
    Ok(())
}
