//! `stratum-gateway`: the daemon. See the library documentation for the model.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use stratum_gateway::{describe, Config, Gateway};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-gateway",
    version,
    about = "Hold a node's model API keys and serve each member authorised, budgeted routes over a Unix socket"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Bind every member's socket and serve until SIGTERM or SIGINT.
    Serve {
        /// The gateway configuration.
        #[arg(long, default_value = "/etc/stratum/gateway.toml")]
        config: PathBuf,
    },
    /// Validate the configuration, print each member's socket, routes and
    /// budgets, and exit. Never prints a key.
    Check {
        /// The gateway configuration.
        #[arg(long, default_value = "/etc/stratum/gateway.toml")]
        config: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    match Args::parse().command {
        Command::Check { config } => {
            let config = Config::load(&config).context("configuration")?;
            let lines = describe(&config).context("configuration")?;
            let mut out = std::io::stdout().lock();
            for line in lines {
                writeln!(out, "{line}")?;
            }
            Ok(())
        }
        Command::Serve { config } => {
            let config = Config::load(&config).context("configuration")?;
            // Before the sockets are bound: a stop at any later time is held until
            // `wait`, so it reaches the graceful shutdown.
            let mut stop = StopSignals::install()?;
            let gateway = Gateway::start(config).context("start")?;
            stop.wait().await;
            tracing::info!("shutting down");
            gateway.shutdown().await;
            Ok(())
        }
    }
}

/// SIGTERM and SIGINT, with their handlers already installed when it is made.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn install() -> Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate()).context("SIGTERM handler")?,
            interrupt: signal(SignalKind::interrupt()).context("SIGINT handler")?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}
