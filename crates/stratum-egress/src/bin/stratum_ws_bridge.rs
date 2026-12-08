//! `stratum-ws-bridge`: tiny in-container Unix-socket bridge for
//! `network_mode: none` workspace containers.
//!
//! Subcommands:
//! - `egress`: listens on `127.0.0.1:8118` and forwards TCP connections to
//!   `/run/egress/egress.sock` (`HTTP_PROXY`/`HTTPS_PROXY`).
//! - `gateway`: listens on `127.0.0.1:8119` and forwards TCP connections to
//!   the member's model gateway socket, `/run/gateway/gateway.sock`, so a
//!   harness reaches it as `http://127.0.0.1:8119`.
//! - `stdio`: bridges stdin/stdout directly to a Unix socket (e.g.
//!   `/run/memory/memory.sock` for per-tenant MCP servers).
//! - `sidecars`: for every `<name>-<port>.sock` in `/run/sidecars`, listens on
//!   `<name>:<port>` (the name resolves through `/etc/hosts` to the sidecar's
//!   own loopback address) and forwards each connection to that socket, so
//!   tools reach a sidecar by its usual name and port. New sockets are picked
//!   up as they appear.

use std::collections::BTreeSet;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, UnixStream};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-ws-bridge",
    about = "In-container Unix socket bridge for Stratum workspaces"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Listen on a local loopback TCP port and forward every connection to a
    /// Unix domain socket.
    Egress {
        #[arg(long, default_value = "127.0.0.1:8118")]
        listen: SocketAddr,
        #[arg(long, default_value = "/run/egress/egress.sock")]
        socket: PathBuf,
    },
    /// Listen on a local loopback TCP port and forward every connection to
    /// the member's model gateway socket.
    Gateway {
        #[arg(long, default_value = "127.0.0.1:8119")]
        listen: SocketAddr,
        #[arg(long, default_value = "/run/gateway/gateway.sock")]
        socket: PathBuf,
    },
    /// Bridge stdin/stdout directly to a Unix domain socket (for MCP stdio).
    Stdio {
        #[arg(long, default_value = "/run/memory/memory.sock")]
        socket: PathBuf,
    },
    /// Listen on `<name>:<port>` for every `<name>-<port>.sock` in DIR and
    /// forward connections to it; rescans DIR for new sockets.
    Sidecars {
        #[arg(long, default_value = "/run/sidecars")]
        dir: PathBuf,
        /// Seconds between rescans.
        #[arg(long, default_value_t = 10)]
        rescan: u64,
    },
}

/// `(name, port, socket)` for each well-named socket in `dir`.
fn sidecar_sockets(dir: &Path) -> Vec<(String, u16, PathBuf)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            let stem = file.strip_suffix(".sock")?;
            let (name, port) = stem.rsplit_once('-')?;
            let port: u16 = port.parse().ok()?;
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            valid.then(|| (name.to_owned(), port, e.path()))
        })
        .collect();
    out.sort();
    out
}

async fn serve_sidecars(dir: PathBuf, rescan: Duration) -> anyhow::Result<()> {
    let mut listening: BTreeSet<(String, u16)> = BTreeSet::new();
    loop {
        for (name, port, socket) in sidecar_sockets(&dir) {
            if listening.contains(&(name.clone(), port)) {
                continue;
            }
            // The name must resolve to a loopback address: the runner gives
            // each sidecar its own one through /etc/hosts.
            let addr = match (name.as_str(), port).to_socket_addrs() {
                Ok(mut addrs) => addrs.find(|a| a.ip().is_loopback()),
                Err(_) => None,
            };
            let Some(addr) = addr else {
                tracing::warn!(%name, port, "no loopback /etc/hosts entry; skipped");
                listening.insert((name, port));
                continue;
            };
            match TcpListener::bind(addr).await {
                Ok(listener) => {
                    tracing::info!(%name, port, %addr, socket = %socket.display(), "sidecar bridge listening");
                    listening.insert((name.clone(), port));
                    tokio::spawn(async move {
                        loop {
                            let Ok((mut tcp, _)) = listener.accept().await else {
                                continue;
                            };
                            let socket = socket.clone();
                            tokio::spawn(async move {
                                if let Ok(mut unix) = UnixStream::connect(&socket).await {
                                    let _ =
                                        tokio::io::copy_bidirectional(&mut tcp, &mut unix).await;
                                }
                            });
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!(%name, port, %addr, error = %e, "cannot listen; will retry");
                }
            }
        }
        tokio::time::sleep(rescan).await;
    }
}

/// Listens on `listen`, which must be a loopback address, and forwards
/// every connection to the Unix socket at `socket`.
async fn forward_loopback(what: &str, listen: SocketAddr, socket: PathBuf) -> anyhow::Result<()> {
    if !listen.ip().is_loopback() {
        anyhow::bail!("{what} bridge must bind to loopback only");
    }
    let listener = TcpListener::bind(listen).await?;
    loop {
        let (mut tcp, _) = listener.accept().await?;
        let sock_path = socket.clone();
        tokio::spawn(async move {
            if let Ok(mut unix) = UnixStream::connect(&sock_path).await {
                let _ = tokio::io::copy_bidirectional(&mut tcp, &mut unix).await;
            }
        });
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    match args.command {
        Command::Sidecars { dir, rescan } => {
            serve_sidecars(dir, Duration::from_secs(rescan.max(1))).await
        }
        Command::Egress { listen, socket } => forward_loopback("egress", listen, socket).await,
        Command::Gateway { listen, socket } => forward_loopback("gateway", listen, socket).await,
        Command::Stdio { socket } => {
            let mut unix = UnixStream::connect(&socket).await?;
            let (mut ur, mut uw) = unix.split();
            let mut stdin = tokio::io::stdin();
            let mut stdout = tokio::io::stdout();
            let to_unix = async {
                let _ = tokio::io::copy(&mut stdin, &mut uw).await;
                let _ = uw.shutdown().await;
            };
            let from_unix = async {
                let _ = tokio::io::copy(&mut ur, &mut stdout).await;
                let _ = stdout.flush().await;
            };
            let _ = tokio::join!(to_unix, from_unix);
            Ok(())
        }
    }
}
