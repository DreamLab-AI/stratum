//! `stratum-ws-bridge`: tiny in-container Unix-socket bridge for
//! `network_mode: none` workspace containers.
//!
//! Two subcommands:
//! - `egress`: listens on `127.0.0.1:8118` and forwards TCP connections to
//!   `/run/egress/egress.sock` (`HTTP_PROXY`/`HTTPS_PROXY`).
//! - `stdio`: bridges stdin/stdout directly to a Unix socket (e.g.
//!   `/run/memory/memory.sock` for per-tenant MCP servers).

use std::net::SocketAddr;
use std::path::PathBuf;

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
    /// Bridge stdin/stdout directly to a Unix domain socket (for MCP stdio).
    Stdio {
        #[arg(long, default_value = "/run/memory/memory.sock")]
        socket: PathBuf,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    match args.command {
        Command::Egress { listen, socket } => {
            if !listen.ip().is_loopback() {
                anyhow::bail!("egress bridge must bind to loopback only");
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
