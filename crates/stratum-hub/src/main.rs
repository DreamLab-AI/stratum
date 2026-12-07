//! `stratum-hub`: the daemon. See the library documentation for the model.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use stratum_hub::{Config, Hub};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-hub",
    version,
    about = "Serve stdio MCP servers to workspace containers over Unix sockets"
)]
struct Args {
    /// The hub configuration.
    #[arg(long, default_value = "/etc/stratum/hub.toml")]
    config: PathBuf,
    /// Validate the configuration, print the sockets it would create, and exit.
    #[arg(long)]
    check: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let config = Config::load(&args.config).context("configuration")?;
    if args.check {
        let mut out = std::io::stdout().lock();
        for path in config.socket_paths() {
            writeln!(out, "{}", path.display())?;
        }
        return Ok(());
    }
    let hub = Hub::start(&config).context("start")?;
    wait_for_signal().await?;
    tracing::info!("shutting down");
    hub.shutdown().await;
    Ok(())
}

async fn wait_for_signal() -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).context("SIGTERM handler")?;
    let mut int = signal(SignalKind::interrupt()).context("SIGINT handler")?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    Ok(())
}
