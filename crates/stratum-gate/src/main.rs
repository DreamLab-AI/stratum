//! `stratum-gate`: the gate binary. See the `stratum_gate` crate
//! documentation for what it does; this file only reads flags, starts the
//! gate and waits for a signal.

use std::io::Write as _;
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
    /// Member listener: IP:PORT, [IPv6]:PORT, or HOST:PORT with a host name
    /// resolved once at start. A host name binds every address it resolves
    /// to (all sharing the gate's 256 connections) and is refused if it
    /// resolves to none; in Compose, give the gate a network alias on
    /// `gate-edge` alone and pass that alias. Every address must be loopback
    /// unless --bind-private-network is given.
    #[arg(long, value_name = "ADDR_OR_HOST:PORT", default_value_t = ProxyListen::Addr(DEFAULT_LISTEN))]
    listen: ProxyListen,
    /// Optional second listener on `proxy-gate`, for application keys only:
    /// IP:PORT, [IPv6]:PORT, or HOST:PORT with a host name resolved once at
    /// start. A host name binds every address it resolves to (all sharing
    /// the listener's 16 connections and body budget) and is refused if it
    /// resolves to none; in Compose, give the gate a network alias on
    /// `proxy-gate` alone and pass that alias. Every address must be
    /// loopback unless --bind-private-network is given.
    #[arg(long, value_name = "ADDR_OR_HOST:PORT")]
    proxy_listen: Option<ProxyListen>,
    /// Allow --listen (and --proxy-listen) to be, or to resolve to, a
    /// non-loopback address.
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

/// SIGTERM and SIGINT, with their handlers already installed.
///
/// The handlers go in when this value is made, before the gate binds
/// anything or logs `started`, so a stop at any later time is held until
/// `wait` and leads to the graceful shutdown instead of killing the process
/// by the signal's default action.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn install() -> Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate()).context("installing the SIGTERM handler")?,
            interrupt: signal(SignalKind::interrupt()).context("installing the SIGINT handler")?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let mut options = GateOptions::new(cli.upstream, cli.run_dir)
        .with_listen_at(cli.listen)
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
        // Before anything is started or logged: see `StopSignals`.
        let mut stop = StopSignals::install()?;
        let gate = stratum_gate::start(options)
            .await
            .context("stratum-gate refused to start")?;
        tracing::info!(addr = %gate.local_addr(), boot = gate.boot_id(), "started");
        stop.wait().await;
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

#[cfg(test)]
mod tests {
    use super::{Cli, Parser as _, ProxyListen, DEFAULT_LISTEN};

    fn listen_of(extra: &[&str]) -> Result<ProxyListen, clap::Error> {
        let mut command_line = vec![
            "stratum-gate",
            "--upstream",
            "pod:3000",
            "--run-dir",
            "/run",
        ];
        command_line.extend_from_slice(extra);
        Cli::try_parse_from(command_line).map(|cli| cli.listen)
    }

    /// E3b.33 (member listener): `--listen` takes the deployment's alias as
    /// HOST:PORT, a literal address as before, and the loopback default;
    /// a value that is neither does not parse.
    #[test]
    fn e3b_33_listen_flag_takes_a_host_name_or_an_address() {
        assert_eq!(
            listen_of(&["--listen", "gate-member-listener:7461"]).expect("host form"),
            ProxyListen::Host {
                host: "gate-member-listener".to_owned(),
                port: 7461
            }
        );
        assert_eq!(
            listen_of(&["--listen", "0.0.0.0:7461"]).expect("address"),
            ProxyListen::Addr("0.0.0.0:7461".parse().expect("addr"))
        );
        assert_eq!(
            listen_of(&[]).expect("default"),
            ProxyListen::Addr(DEFAULT_LISTEN)
        );
        for bad in ["gate-member-listener", "under_score:7461", "gate:99999"] {
            assert!(listen_of(&["--listen", bad]).is_err(), "{bad:?} refused");
        }
    }
}
