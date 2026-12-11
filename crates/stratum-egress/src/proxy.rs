//! Async HTTP `CONNECT` tunnel server over a Unix domain socket.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::time::timeout;

use crate::policy::{is_public_ip, Allowlist};

const MAX_HEADER_BYTES: usize = 8192;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Binds `socket_path` (removing any stale socket first, setting `socket_mode`)
/// and serves allowlisted HTTP `CONNECT` tunnels until Ctrl-C / SIGTERM.
///
/// # Errors
///
/// Returns an error if binding or setting socket permissions fails.
pub async fn serve_unix(
    socket_path: &Path,
    socket_mode: u32,
    allowlist: Arc<Allowlist>,
) -> anyhow::Result<()> {
    // Before the socket exists: a stop at any later time is held for the loop
    // below, so it never kills the process with the socket file left behind.
    let mut stop = crate::StopSignals::install()?;
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(socket_mode))?;
    tracing::info!(
        socket = %socket_path.display(),
        mode = format!("{socket_mode:o}"),
        "stratum-egress-proxy listening"
    );

    loop {
        tokio::select! {
            () = stop.wait() => {
                tracing::info!("shutting down stratum-egress-proxy");
                break;
            }
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let list = Arc::clone(&allowlist);
                tokio::spawn(async move {
                    if let Err(err) = handle_client(stream, list).await {
                        tracing::debug!(error = %err, "egress tunnel closed");
                    }
                });
            }
        }
    }
    let _ = std::fs::remove_file(socket_path);
    Ok(())
}

async fn handle_client(mut client: UnixStream, allowlist: Arc<Allowlist>) -> anyhow::Result<()> {
    let head = timeout(HANDSHAKE_TIMEOUT, read_http_head(&mut client)).await??;
    let req_line = head.lines().next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if !method.eq_ignore_ascii_case("CONNECT") {
        write_error(
            &mut client,
            "405 Method Not Allowed",
            "only HTTPS CONNECT tunneling is permitted",
        )
        .await?;
        return Ok(());
    }

    let Some((host, port)) = parse_authority(target) else {
        write_error(&mut client, "400 Bad Request", "invalid CONNECT target").await?;
        return Ok(());
    };

    if !allowlist.allows_port(port) || !allowlist.allows_host(host) {
        tracing::warn!(%host, port, "blocked egress CONNECT by allowlist");
        write_error(
            &mut client,
            "403 Forbidden",
            "destination host or port is not in the Stratum egress allowlist",
        )
        .await?;
        return Ok(());
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await?
        .filter(|addr| is_public_ip(addr.ip()))
        .collect();
    if addrs.is_empty() {
        tracing::warn!(%host, port, "blocked egress CONNECT (no public IP after DNS resolution)");
        write_error(
            &mut client,
            "403 Forbidden",
            "destination resolved only to non-public IP addresses",
        )
        .await?;
        return Ok(());
    }

    let mut upstream = None;
    for addr in addrs {
        if let Ok(Ok(stream)) = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            upstream = Some((addr, stream));
            break;
        }
    }
    let Some((remote_addr, mut upstream)) = upstream else {
        write_error(&mut client, "502 Bad Gateway", "upstream connect failed").await?;
        return Ok(());
    };

    tracing::info!(%host, port, %remote_addr, "allowed egress CONNECT");
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    client.flush().await?;

    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

async fn read_http_head(stream: &mut UnixStream) -> anyhow::Result<String> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = std::str::from_utf8(&buf[..pos])?.to_owned();
            return Ok(head);
        }
        if buf.len() >= MAX_HEADER_BYTES {
            anyhow::bail!("HTTP request header too large");
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            anyhow::bail!("unexpected EOF reading CONNECT header");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn parse_authority(target: &str) -> Option<(&str, u16)> {
    let (host, port_str) = target.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

async fn write_error(stream: &mut UnixStream, status: &str, body: &str) -> anyhow::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}
