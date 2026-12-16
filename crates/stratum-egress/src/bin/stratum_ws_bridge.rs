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
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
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
            // The hub permits numeric installation IDs. Even a zero-padded
            // ID that parses as u16 belongs exclusively to the stdio bridge.
            if name == "pod" && port.len() == 32 {
                return None;
            }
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

/// How long the bridge waits for what the server has already sent, once a
/// write to it has failed, before it reports the failure.
const DRAIN_AFTER_WRITE_FAILURE: Duration = Duration::from_millis(500);

/// Which end of a copy failed.
enum CopyEnd {
    Read(std::io::Error),
    Write(std::io::Error),
}

/// Copies `from` to `to` until `from` ends, telling a failed read from a
/// failed write (`tokio::io::copy` does not).
async fn pump<R, W>(from: &mut R, to: &mut W) -> Result<(), CopyEnd>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = from.read(&mut buf).await.map_err(CopyEnd::Read)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n]).await.map_err(CopyEnd::Write)?;
        to.flush().await.map_err(CopyEnd::Write)?;
    }
}

/// Copies `input` to the socket and the socket to `output`. Ends `Ok` when
/// the input closes (the end is passed on, and what the server still writes
/// is delivered until it closes its side). Ends `Err` with the reason when
/// the server closes its side first (an idle limit, a crash), a write to it
/// fails (what it had already sent is delivered first, for a moment), or the
/// harness's own end fails: the harness is then told at once, not on its next
/// call.
async fn bridge_stdio<R, W>(mut unix: UnixStream, mut input: R, mut output: W) -> Result<(), String>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let (mut ur, mut uw) = unix.split();
    let to_unix = async {
        let sent = pump(&mut input, &mut uw).await;
        (sent, uw)
    };
    let from_unix = async {
        let received = pump(&mut ur, &mut output).await;
        (received, output)
    };
    let mut to_unix = std::pin::pin!(to_unix);
    let mut from_unix = std::pin::pin!(from_unix);
    tokio::select! {
        (sent, mut uw) = &mut to_unix => {
            match sent {
                Ok(()) => {}
                Err(CopyEnd::Write(e)) => {
                    // The server's side is gone or refusing: deliver what it
                    // sent before that, for a moment, then say so.
                    if let Ok((_, mut output)) =
                        tokio::time::timeout(DRAIN_AFTER_WRITE_FAILURE, &mut from_unix).await
                    {
                        let _ = output.flush().await;
                    }
                    return Err(format!("writing to the server failed: {e}"));
                }
                Err(CopyEnd::Read(e)) => {
                    return Err(format!("reading from the harness failed: {e}"));
                }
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
                Ok(()) => "the server closed the connection".to_owned(),
                Err(CopyEnd::Read(e)) => format!("reading from the server failed: {e}"),
                Err(CopyEnd::Write(e)) => format!("writing to the harness failed: {e}"),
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

    #[test]
    fn numeric_installations_are_never_exposed_as_tcp_ports() {
        let dir = tempfile::tempdir().expect("directory");
        for name in [format!("pod-{:032}.sock", 8080), "pod-8080.sock".to_owned()] {
            std::os::unix::net::UnixListener::bind(dir.path().join(name)).expect("bind");
        }
        let sockets = sidecar_sockets(dir.path());
        assert_eq!(
            sockets,
            vec![("pod".into(), 8080, dir.path().join("pod-8080.sock"))]
        );
    }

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

    /// A write that fails because the server no longer reads ends the bridge
    /// with a write error, after delivering what the server had already
    /// sent. The server keeps its end open, so the read side cannot end
    /// first and the write branch is the one taken.
    #[tokio::test]
    async fn a_failed_write_ends_the_bridge_with_a_reason() {
        let (listener, path) = pair("write");
        let (done, finished) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.expect("accept");
            s.write_all(b"bye\n").await.expect("write");
            let std_stream = s.into_std().expect("std");
            std_stream
                .shutdown(std::net::Shutdown::Read)
                .expect("shutdown read");
            let _ = finished.await;
            drop(std_stream);
        });
        let unix = UnixStream::connect(&path).await.expect("connect");
        // Let the server's shutdown land before anything is written.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (mut feed, input) = tokio::io::duplex(64);
        feed.write_all(b"{}\n").await.expect("feed");
        let (output, mut seen) = tokio::io::duplex(64);
        let result = bridge_stdio(unix, input, output).await;
        let _ = done.send(());
        server.await.expect("server");
        let reason = result.expect_err("a failed write");
        assert!(
            reason.starts_with("writing to the server failed"),
            "{reason}"
        );
        let mut got = [0u8; 4];
        seen.read_exact(&mut got).await.expect("delivered");
        assert_eq!(&got, b"bye\n");
    }

    /// A failure of the harness's own output is named as that, not as a read
    /// from the server.
    #[tokio::test]
    async fn a_failed_stdout_write_is_reported_as_the_harness_side() {
        let (listener, path) = pair("stdout");
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.expect("accept");
            s.write_all(b"hello\n").await.expect("write");
            let mut rest = Vec::new();
            let _ = s.read_to_end(&mut rest).await;
        });
        let unix = UnixStream::connect(&path).await.expect("connect");
        let (_keep_open, input) = tokio::io::duplex(64);
        let (output, seen) = tokio::io::duplex(64);
        drop(seen);
        let result = bridge_stdio(unix, input, output).await;
        let reason = result.expect_err("a failed stdout write");
        assert!(
            reason.starts_with("writing to the harness failed"),
            "{reason}"
        );
        server.abort();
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
