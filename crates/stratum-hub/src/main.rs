//! `stratum-hub`: the daemon. See the library documentation for the model.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use stratum_hub::{Config, Hub, ServerKind};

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
    /// Print the configured route kinds and names and exit without starting services.
    #[arg(long, conflicts_with = "check")]
    list_servers: bool,
    /// Require exactly this comma-separated set of kind:name entries, or "none".
    #[arg(long, value_name = "SET")]
    expect_servers: Option<String>,
    /// The node's `membership.max_tenants` from `stratum.toml`. Above 1, refuse
    /// any node-shared server that holds an `env_file`, `env` values or a
    /// credential-shaped argument (decision D22), and warn of plain arguments.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=10_000))]
    max_tenants: Option<u32>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let config = Config::load(&args.config).context("configuration")?;
    if let Some(max_tenants) = args.max_tenants {
        config.check_tenancy(max_tenants).context("configuration")?;
    }
    if args.list_servers || args.expect_servers.is_some() {
        let mut routes = Vec::new();
        for server in config.servers() {
            let kind = match server.kind() {
                ServerKind::Resident => "resident",
                ServerKind::PerConnection { .. } => "per_connection",
                _ => anyhow::bail!("unsupported route kind"),
            };
            routes.push(format!("{kind}:{}", server.name()));
        }
        routes.sort_unstable();
        if let Some(expected) = args.expect_servers.as_deref() {
            let mut approved: Vec<_> = if expected == "none" {
                Vec::new()
            } else {
                expected.split(',').collect()
            };
            approved.sort_unstable();
            anyhow::ensure!(
                routes == approved,
                "configured hub routes differ from the approved set. Review with --list-servers"
            );
        }
        if args.list_servers {
            let inventory = if routes.is_empty() {
                "none".to_owned()
            } else {
                routes.join(",")
            };
            writeln!(std::io::stdout().lock(), "{inventory}")?;
            return Ok(());
        }
    }
    // On standard error, so the socket list on standard output is unchanged.
    let mut warnings = config.scope_warnings();
    if let Some(max_tenants) = args.max_tenants {
        warnings.extend(config.tenancy_warnings(max_tenants));
    }
    if args.check {
        let mut err = std::io::stderr().lock();
        for warning in &warnings {
            writeln!(err, "warning: {warning}")?;
        }
        let mut out = std::io::stdout().lock();
        for path in config.socket_paths() {
            writeln!(out, "{}", path.display())?;
        }
        return Ok(());
    }
    // Before the sockets are bound: a stop at any later time is held until
    // `wait`, so it reaches the graceful shutdown.
    let mut stop = StopSignals::install()?;
    for warning in &warnings {
        tracing::warn!("{warning}");
    }
    let hub = Hub::start(&config).context("start")?;
    stop.wait().await;
    tracing::info!("shutting down");
    hub.shutdown().await;
    Ok(())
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
