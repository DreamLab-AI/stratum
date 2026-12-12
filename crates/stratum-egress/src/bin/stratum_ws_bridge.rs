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
use std::io::Write as _;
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

/// Copies `input` to the socket and the socket to `output`. Ends `Ok` when
/// the input closes (the end is passed on, and what the server still writes
/// is delivered until it closes its side). Ends `Err` with the reason when
/// the server closes its side first (an idle limit, a crash) or a write to it
/// fails: the harness is then told at once, not on its next call.
async fn bridge_stdio<R, W>(mut unix: UnixStream, mut input: R, mut output: W) -> Result<(), String>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let (mut ur, mut uw) = unix.split();
    let to_unix = async {
        let sent = tokio::io::copy(&mut input, &mut uw).await;
        (sent, uw)
    };
    let from_unix = async {
        let received = tokio::io::copy(&mut ur, &mut output).await;
        (received, output)
    };
    let mut to_unix = std::pin::pin!(to_unix);
    let mut from_unix = std::pin::pin!(from_unix);
    tokio::select! {
        (sent, mut uw) = &mut to_unix => {
            if let Err(e) = sent {
                return Err(format!("writing to the server failed: {e}"));
            }
            // The harness closed its end: pass it on and let the server finish.
            let _ = uw.shutdown().await;
            let (_, mut output) = from_unix.await;
            let _ = output.flush().await;
            Ok(())
        }
        (received, mut output) = &mut from_unix => {
            let _ = output.flush().await;
            Err(match received {
                Ok(_) => "the server closed the connection".to_owned(),
                Err(e) => format!("reading from the server failed: {e}"),
            })
        }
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
            let unix = UnixStream::connect(&socket).await?;
            if let Err(reason) = bridge_stdio(unix, tokio::io::stdin(), tokio::io::stdout()).await {
                // One line, then a non-zero exit, so a harness sees its MCP
                // server die instead of writing to a dead pipe.
                let _ = writeln!(std::io::stderr(), "stratum-ws-bridge: {reason}");
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    fn pair(name: &str) -> (UnixListener, PathBuf) {
        let dir = std::env::temp_dir().join(format!("wsb-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("s.sock");
        (UnixListener::bind(&path).expect("bind"), path)
    }

    /// The hub closing its end while the harness still has stdin open ends
    /// the bridge with an error (the exit code 1 and one stderr line in
    /// `main`), after delivering what the server had written.
    #[tokio::test]
    async fn the_server_closing_first_ends_the_bridge_with_a_reason() {
        let (listener, path) = pair("eof");
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.expect("accept");
            s.write_all(b"hello\n").await.expect("write");
            // Dropped: the hub's idle limit closing the session.
        });
        let unix = UnixStream::connect(&path).await.expect("connect");
        let (_keep_open, input) = tokio::io::duplex(64);
        let (output, mut seen) = tokio::io::duplex(64);
        let result = bridge_stdio(unix, input, output).await;
        server.await.expect("server");
        assert_eq!(result, Err("the server closed the connection".to_owned()));
        let mut got = String::new();
        seen.read_to_string(&mut got).await.expect("read");
        assert_eq!(got, "hello\n");
    }

    /// A write that fails because the server has gone ends the bridge with
    /// an error as well.
    #[tokio::test]
    async fn a_failed_write_ends_the_bridge_with_a_reason() {
        let (listener, path) = pair("write");
        let server = tokio::spawn(async move {
            let (s, _) = listener.accept().await.expect("accept");
            drop(s);
        });
        let unix = UnixStream::connect(&path).await.expect("connect");
        server.await.expect("server");
        let (mut feed, input) = tokio::io::duplex(64);
        feed.write_all(b"{}\n").await.expect("feed");
        let (output, _seen) = tokio::io::duplex(64);
        let result = bridge_stdio(unix, input, output).await;
        assert!(result.is_err(), "{result:?}");
    }

    /// The harness closing stdin is a normal end: the bridge passes it on,
    /// delivers the rest of the server's answer and returns `Ok`.
    #[tokio::test]
    async fn stdin_closing_is_a_clean_end_after_the_answer() {
        let (listener, path) = pair("clean");
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.expect("accept");
            let mut asked = Vec::new();
            s.read_to_end(&mut asked).await.expect("read");
            s.write_all(b"answer").await.expect("write");
            asked
        });
        let unix = UnixStream::connect(&path).await.expect("connect");
        let (mut feed, input) = tokio::io::duplex(64);
        feed.write_all(b"question").await.expect("feed");
        drop(feed);
        let (output, mut seen) = tokio::io::duplex(64);
        assert_eq!(bridge_stdio(unix, input, output).await, Ok(()));
        assert_eq!(server.await.expect("server"), b"question".to_vec());
        let mut got = String::new();
        seen.read_to_string(&mut got).await.expect("read");
        assert_eq!(got, "answer");
    }
}
