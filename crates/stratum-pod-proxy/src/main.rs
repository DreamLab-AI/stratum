//! `stratum-pod-proxy`: the pod proxy process.
//!
//! Flags (defaults in brackets): `--controller-socket`
//! [`/run/proxy/proxy.sock`], `--signer-socket`
//! [`/run/signer-app/signer-app.sock`], `--gate`
//! [`gate-proxy-listener:7462`, resolved at each connection], `--lease-dir`
//! [`/run/leases`]. Clocks and limits are not flags: they are replaced only
//! through the library's test constructors. Logs go to standard error; no
//! log line carries a lease secret.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use stratum_pod_proxy::{
    start, ProxyOptions, DEFAULT_CONTROLLER_SOCKET, DEFAULT_GATE, DEFAULT_LEASE_DIR,
    DEFAULT_SIGNER_SOCKET,
};

/// The pod proxy: lease sockets for job containers, lease checks, signing
/// through the signer and forwarding to the gate's proxy listener.
#[derive(Debug, Parser)]
#[command(name = "stratum-pod-proxy", version)]
struct Args {
    /// The controller's proxy socket.
    #[arg(long, default_value = DEFAULT_CONTROLLER_SOCKET)]
    controller_socket: PathBuf,
    /// The signer's application socket.
    #[arg(long, default_value = DEFAULT_SIGNER_SOCKET)]
    signer_socket: PathBuf,
    /// The gate's proxy listener, `host:port`, resolved at each connection.
    #[arg(long, default_value = DEFAULT_GATE)]
    gate: String,
    /// The lease bridge, where each lease's directory and socket are made.
    #[arg(long, default_value = DEFAULT_LEASE_DIR)]
    lease_dir: PathBuf,
}

fn main() -> ExitCode {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(error = %err, "could not start the runtime");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run(args))
}

async fn run(args: Args) -> ExitCode {
    // Before the proxy binds its sockets: a stop at any later time is held
    // until `wait`, so it reaches `proxy.shutdown()`.
    let mut stop = match StopSignals::install() {
        Ok(stop) => stop,
        Err(err) => {
            tracing::error!(error = %err, "could not install the stop-signal handlers");
            return ExitCode::FAILURE;
        }
    };
    let options = ProxyOptions::new(
        args.controller_socket,
        args.signer_socket,
        args.gate,
        args.lease_dir,
    );
    let proxy = match start(options) {
        Ok(proxy) => proxy,
        Err(err) => {
            tracing::error!(error = %err, "the pod proxy could not start");
            return ExitCode::FAILURE;
        }
    };
    stop.wait().await;
    proxy.shutdown().await;
    tracing::info!("pod proxy stopped");
    ExitCode::SUCCESS
}

/// SIGTERM and SIGINT, with their handlers already installed when it is made.
struct StopSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

impl StopSignals {
    fn install() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Resolves on SIGTERM or SIGINT.
    async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_default_to_the_deployment_paths() {
        let args = Args::try_parse_from(["stratum-pod-proxy"]).expect("defaults");
        assert_eq!(
            args.controller_socket,
            PathBuf::from("/run/proxy/proxy.sock"),
            "controller"
        );
        assert_eq!(
            args.signer_socket,
            PathBuf::from("/run/signer-app/signer-app.sock"),
            "signer"
        );
        assert_eq!(args.gate, "gate-proxy-listener:7462", "gate");
        assert_eq!(args.lease_dir, PathBuf::from("/run/leases"), "lease dir");
        let args = Args::try_parse_from([
            "stratum-pod-proxy",
            "--gate",
            "127.0.0.1:1",
            "--lease-dir",
            "/x",
        ])
        .expect("flags");
        assert_eq!(
            (args.gate.as_str(), args.lease_dir),
            ("127.0.0.1:1", PathBuf::from("/x")),
            "set"
        );
    }
}
