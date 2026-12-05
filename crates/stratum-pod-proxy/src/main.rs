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
    let stopped = wait_for_stop().await;
    proxy.shutdown().await;
    match stopped {
        Ok(()) => {
            tracing::info!("pod proxy stopped");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %err, "could not wait for a stop signal");
            ExitCode::FAILURE
        }
    }
}

/// Resolves on SIGTERM or SIGINT.
async fn wait_for_stop() -> std::io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    Ok(())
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
