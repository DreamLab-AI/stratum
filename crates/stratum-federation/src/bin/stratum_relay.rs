//! Standalone minimal TLS 1.3 Nostr relay for Stratum LAN federation.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use stratum_federation::{server_config, RelayServer};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-relay",
    version,
    about = "Minimal TLS 1.3 Nostr relay for Stratum LAN federation"
)]
struct Args {
    /// Socket address to bind (e.g. `10.10.10.1:7469`). Never bind `0.0.0.0` on a public host.
    #[arg(long)]
    listen: SocketAddr,
    /// Server TLS certificate chain in PEM format.
    #[arg(long)]
    cert: PathBuf,
    /// Server TLS private key in PEM format.
    #[arg(long)]
    key: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    let args = Args::parse();
    // Before the listener binds: a stop at any later time is held until the
    // wait below, so it reaches the graceful shutdown.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let tls_cfg = server_config(&args.cert, &args.key)?;
    let handle = RelayServer::start(args.listen, tls_cfg).await?;

    tokio::select! {
        _ = term.recv() => {}
        _ = interrupt.recv() => {}
    }
    tracing::info!("shutting down stratum-relay");
    handle.shutdown().await;
    Ok(())
}
