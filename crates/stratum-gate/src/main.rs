//! `stratum-gate`: the gate binary. See the `stratum_gate` crate
//! documentation for what it does; this file only reads flags, starts the
//! gate and waits for a signal.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::Parser;
use stratum_gate::{
    GateOptions, ProxyListen, DEFAULT_BODY_BUDGET_BYTES, DEFAULT_LISTEN,
    DEFAULT_PROXY_BODY_BUDGET_BYTES,
};

#[derive(Debug, Parser)]
#[command(name = "stratum-gate", version, about = "Stratum gate")]
struct Cli {
    /// Listen address; must be a loopback address unless
    /// --bind-private-network is given.
    #[arg(long, default_value_t = DEFAULT_LISTEN)]
    listen: SocketAddr,
    /// Optional second listener on `proxy-gate`, for application keys only:
    /// IP:PORT, [IPv6]:PORT, or HOST:PORT with a host name resolved once at
    /// start. A host name binds every address it resolves to (all sharing
    /// the listener's 16 connections and body budget) and is refused if it
    /// resolves to none; in Compose, give the gate a network alias on
    /// `proxy-gate` alone and pass that alias. Every address must be
    /// loopback unless --bind-private-network is given.
    #[arg(long, value_name = "ADDR_OR_HOST:PORT")]
    proxy_listen: Option<ProxyListen>,
    /// Allow --listen (and --proxy-listen) to be a non-loopback address such
    /// as 0.0.0.0:7461.
    ///
    /// For containers, where a published port reaches the container's own
    /// interface and never its loopback. Giving this flag states that the
    /// network namespace is private and the port is published only on the
    /// host's loopback address. Nothing else is relaxed.
    #[arg(long)]
    bind_private_network: bool,
    /// The pod server, `host:port`, over plain HTTP.
    #[arg(long)]
    upstream: String,
    /// The run directory holding the controller's gate.sock and tenant.sock.
    #[arg(long)]
    run_dir: PathBuf,
    /// The most bytes of pod request bodies held in memory at once, across
    /// all connections. A request that does not fit now is refused with 503
    /// and `Retry-After: 1`; one larger than the whole budget with 413.
    #[arg(long, default_value_t = DEFAULT_BODY_BUDGET_BYTES)]
    body_budget_bytes: u64,
    /// The most bytes of pod request bodies held in memory at once on the
    /// proxy listener (counted toward --body-budget-bytes). May only lower
    /// the default, which is the ceiling: a higher figure is refused at
    /// start.
    #[arg(long, default_value_t = DEFAULT_PROXY_BODY_BUDGET_BYTES)]
    proxy_body_budget_bytes: u64,
}

async fn shutdown_signal() -> Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.context("waiting for ctrl-c")?,
        _ = term.recv() => {}
    }
    Ok(())
}

fn run(cli: Cli) -> Result<()> {
    let mut options = GateOptions::new(cli.upstream, cli.run_dir)
        .with_listen(cli.listen)
        .with_body_budget_bytes(cli.body_budget_bytes)
        .with_proxy_body_budget_bytes(cli.proxy_body_budget_bytes);
    if let Some(proxy_listen) = cli.proxy_listen {
        options = options.with_proxy_listen_at(proxy_listen);
    }
    if cli.bind_private_network {
        options = options.with_bind_private_network();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?;
    runtime.block_on(async move {
        let gate = stratum_gate::start(options)
            .await
            .context("stratum-gate refused to start")?;
        tracing::info!(addr = %gate.local_addr(), boot = gate.boot_id(), "started");
        shutdown_signal().await?;
        gate.shutdown().await;
        Ok(())
    })
}

fn main() -> ExitCode {
    // Operational messages go to standard error; standard output carries the
    // request log alone.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .init();
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(std::io::stderr().lock(), "stratum-gate: error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
