//! Async HTTP `CONNECT` tunnel server over a Unix domain socket.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::time::{sleep, sleep_until, timeout, Instant};

use crate::jobs::absolute_name;
use crate::policy::{is_public_ip, Allowlist};

const MAX_HEADER_BYTES: usize = 8192;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Most tunnels (and handshakes) served at once. Each holds two descriptors,
/// and the unit's `LimitNOFILE` is 4096, so this leaves room for the
/// listener, the resolver and the log.
pub const MAX_CONNECTIONS: usize = 1024;
/// Most threads the runtime's blocking pool may start, which is where name
/// lookups run. It is tokio's default, set explicitly so that the unit's
/// `TasksMax` can be checked against a number this crate owns.
pub const BLOCKING_THREADS: usize = 512;
/// How long a tunnel may carry no byte in either direction before it is
/// closed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(900);
/// Pause after a failed `accept`, so that a descriptor shortage is waited out
/// rather than spun on.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Descriptors kept for everything that is not a tunnel: the listener, the
/// lock file, the standard streams, the runtime's own and name lookups.
const DESCRIPTOR_HEADROOM: u64 = 64;

/// Returns the open-file limit a proxy with `max_connections` needs when
/// `open_files` (the soft `RLIMIT_NOFILE`) is below it, and `None` when the
/// limit is enough.
///
/// A tunnel holds two descriptors, one for each side. Below the returned
/// number a burst runs out of descriptors before the connection cap is
/// reached, so `accept` fails and the excess gets no answer where it should
/// get `503` (seen with a limit of 1024 against the cap of 1024, issue #76).
///
/// ```
/// use stratum_egress::{descriptor_shortfall, MAX_CONNECTIONS};
///
/// assert_eq!(descriptor_shortfall(1024, MAX_CONNECTIONS), Some(2112));
/// assert_eq!(descriptor_shortfall(4096, MAX_CONNECTIONS), None);
/// ```
#[must_use]
pub fn descriptor_shortfall(open_files: u64, max_connections: usize) -> Option<u64> {
    let needed = u64::try_from(max_connections)
        .unwrap_or(u64::MAX)
        .saturating_mul(2)
        .saturating_add(DESCRIPTOR_HEADROOM);
    (open_files < needed).then_some(needed)
}

/// The limits one proxy applies.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Most connections served at once; the next one is answered `503`.
    pub max_connections: usize,
    /// Quiet time after which a tunnel is closed.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_connections: MAX_CONNECTIONS,
            idle: IDLE_TIMEOUT,
        }
    }
}

/// Takes the lock `<socket_path>.lock`, then binds `socket_path` (removing any
/// stale socket first, setting `socket_mode`) and serves allowlisted HTTP
/// `CONNECT` tunnels until Ctrl-C / SIGTERM. The socket is removed on the way
/// out while the lock is still held.
///
/// # Errors
///
/// Returns an error if binding or setting socket permissions fails. When
/// another process holds the lock the error is a
/// [`stratum_instance_lock::LockError::AlreadyServed`] (found with
/// `downcast_ref`) and nothing has been created, replaced or removed.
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
    // Before any socket path is touched, and held to the end of the function:
    // a second instance must not unlink the socket a running one serves.
    let _lock = stratum_instance_lock::InstanceLock::acquire(
        &stratum_instance_lock::lock_path_for(socket_path),
    )?;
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

    serve_listener(listener, allowlist, Limits::default(), stop.wait()).await;
    let _ = std::fs::remove_file(socket_path);
    Ok(())
}

/// Accepts connections on `listener` until `stop` completes.
///
/// An `accept` error (descriptor exhaustion, an aborted connection) is
/// transient: it is logged and the loop pauses briefly and carries on, so one
/// bad moment does not take the proxy down for every workspace. Over
/// `limits.max_connections` the new connection is answered `503` and closed.
pub async fn serve_listener(
    listener: UnixListener,
    allowlist: Arc<Allowlist>,
    limits: Limits,
    stop: impl Future<Output = ()>,
) {
    let permits = Arc::new(Semaphore::new(limits.max_connections));
    tokio::pin!(stop);
    loop {
        tokio::select! {
            () = &mut stop => {
                tracing::info!("shutting down stratum-egress-proxy");
                break;
            }
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(err) => {
                        tracing::warn!(error = %err, "accept failed; retrying");
                        sleep(ACCEPT_BACKOFF).await;
                        continue;
                    }
                };
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                    tracing::warn!(cap = limits.max_connections, "egress proxy at its connection cap");
                    refuse_busy(&stream);
                    continue;
                };
                let list = Arc::clone(&allowlist);
                tokio::spawn(async move {
                    if let Err(err) = handle_client(stream, list, limits.idle).await {
                        tracing::debug!(error = %err, "egress tunnel closed");
                    }
                    drop(permit);
                });
            }
        }
    }
}

/// Best-effort `503` on a connection over the cap. A fresh socket's send
/// buffer is empty, so the one small non-blocking write lands or is skipped;
/// nothing waits on the client.
fn refuse_busy(stream: &UnixStream) {
    let body = "egress proxy is at its connection limit";
    let resp = format!(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.try_write(resp.as_bytes());
}

async fn handle_client(
    mut client: UnixStream,
    allowlist: Arc<Allowlist>,
    idle: Duration,
) -> anyhow::Result<()> {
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

    // The absolute name (root label), so the host's resolver does not try the
    // search list first; the allowlist was matched on the bare name above.
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((absolute_name(host), port))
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
    let Some((remote_addr, upstream)) = upstream else {
        write_error(&mut client, "502 Bad Gateway", "upstream connect failed").await?;
        return Ok(());
    };

    tracing::info!(%host, port, %remote_addr, "allowed egress CONNECT");
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    client.flush().await?;

    tunnel(client, upstream, idle).await;
    Ok(())
}

/// When the last byte moved, in milliseconds since `origin`.
#[derive(Debug)]
struct Activity {
    origin: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_ms: AtomicU64::new(0),
        }
    }

    fn touch(&self) {
        let ms = u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_ms.fetch_max(ms, Ordering::Relaxed);
    }

    fn last(&self) -> Instant {
        self.origin + Duration::from_millis(self.last_ms.load(Ordering::Relaxed))
    }

    /// Completes once nothing has moved for `idle`.
    async fn quiet_for(&self, idle: Duration) {
        loop {
            let seen = self.last();
            sleep_until(seen + idle).await;
            if self.last() == seen {
                return;
            }
        }
    }
}

/// A stream that records every byte it moves.
struct Counted<S> {
    inner: S,
    activity: Arc<Activity>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(polled, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            self.activity.touch();
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, buf);
        if matches!(polled, Poll::Ready(Ok(n)) if n > 0) {
            self.activity.touch();
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Copies both ways between `client` and `upstream` until either side closes
/// or nothing has moved in either direction for `idle`, then drops both.
pub async fn tunnel<A, B>(client: A, upstream: B, idle: Duration)
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let activity = Arc::new(Activity::new());
    let mut client = Counted {
        inner: client,
        activity: Arc::clone(&activity),
    };
    let mut upstream = Counted {
        inner: upstream,
        activity: Arc::clone(&activity),
    };
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
        () = activity.quiet_for(idle) => {
            tracing::debug!("egress tunnel closed after being idle");
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;
    use tokio::net::UnixStream;
    use tokio::sync::oneshot;

    #[test]
    fn a_limit_below_two_descriptors_a_tunnel_plus_headroom_is_a_shortfall() {
        // The hand-made unit of issue #76: the default soft limit.
        assert_eq!(descriptor_shortfall(1024, MAX_CONNECTIONS), Some(2112));
        assert_eq!(descriptor_shortfall(2111, MAX_CONNECTIONS), Some(2112));
        // The boundary, then the shipped unit's `LimitNOFILE=4096`.
        assert_eq!(descriptor_shortfall(2112, MAX_CONNECTIONS), None);
        assert_eq!(descriptor_shortfall(4096, MAX_CONNECTIONS), None);
        // A cap that cannot be doubled is a shortfall, not an overflow.
        assert_eq!(
            descriptor_shortfall(u64::MAX - 1, usize::MAX),
            Some(u64::MAX)
        );
    }

    fn serve(
        dir: &tempfile::TempDir,
        limits: Limits,
    ) -> (
        std::path::PathBuf,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        serve_with(
            dir,
            limits,
            Allowlist::new(vec!["example.org".to_owned()], vec![443]),
        )
    }

    fn serve_with(
        dir: &tempfile::TempDir,
        limits: Limits,
        allowlist: Allowlist,
    ) -> (
        std::path::PathBuf,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let path = dir.path().join("egress.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let allowlist = Arc::new(allowlist);
        let task = tokio::spawn(async move {
            serve_listener(listener, allowlist, limits, async {
                let _ = stop_rx.await;
            })
            .await;
        });
        (path, stop_tx, task)
    }

    /// A connection over the cap is answered 503 and closed, and the proxy
    /// keeps accepting: once a held connection goes, a new one is served.
    #[tokio::test]
    async fn a_connection_over_the_cap_gets_503_and_the_server_keeps_accepting() {
        let dir = tempfile::tempdir().expect("dir");
        let (path, stop, task) = serve(
            &dir,
            Limits {
                max_connections: 2,
                idle: Duration::from_secs(60),
            },
        );
        // Two clients that send nothing hold both permits (in the handshake).
        let first = UnixStream::connect(&path).await.expect("first");
        let second = UnixStream::connect(&path).await.expect("second");
        tokio::task::yield_now().await;

        let mut third = UnixStream::connect(&path).await.expect("third");
        let mut answer = String::new();
        third.read_to_string(&mut answer).await.expect("answer");
        assert!(answer.starts_with("HTTP/1.1 503"), "got {answer:?}");

        // A held connection closes: its permit returns and a new client is
        // served (a bad request line is answered, not refused as busy).
        drop(first);
        let fourth = loop {
            let mut c = UnixStream::connect(&path).await.expect("fourth");
            c.write_all(b"GET / HTTP/1.1\r\n\r\n").await.expect("write");
            let mut got = String::new();
            c.read_to_string(&mut got).await.expect("read");
            if got.starts_with("HTTP/1.1 405") {
                break c;
            }
            assert!(got.starts_with("HTTP/1.1 503"), "got {got:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        drop(fourth);
        drop(second);
        let _ = stop.send(());
        task.await.expect("serve ends");
    }

    /// A tunnel that carries no byte for the idle limit is closed; one that
    /// keeps moving bytes is not.
    #[tokio::test(start_paused = true)]
    async fn an_idle_tunnel_closes_after_the_idle_limit_and_a_busy_one_does_not() {
        let idle = Duration::from_secs(60);
        let (mut client_side, client) = duplex(1024);
        let (mut upstream_side, upstream) = duplex(1024);
        let task = tokio::spawn(tunnel(client, upstream, idle));

        // Traffic every 40 s keeps it open well past one idle period.
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_secs(40)).await;
            client_side.write_all(b"x").await.expect("write");
            let mut b = [0u8; 1];
            upstream_side.read_exact(&mut b).await.expect("read");
            assert!(!task.is_finished(), "a busy tunnel must stay open");
        }
        // Then silence: it closes once the idle limit has passed.
        tokio::time::sleep(idle + Duration::from_secs(1)).await;
        task.await.expect("tunnel ends");
        let mut rest = Vec::new();
        client_side.read_to_end(&mut rest).await.expect("closed");
        assert_eq!(rest, Vec::<u8>::new());
    }

    async fn connect_answer(path: &std::path::Path, target: &str) -> String {
        let mut c = UnixStream::connect(path).await.expect("connect");
        c.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .expect("write");
        let mut got = String::new();
        c.read_to_string(&mut got).await.expect("read");
        got
    }

    /// Any-host mode lets an unlisted name through the name check, but the
    /// public-IP guard still refuses a name that resolves only to loopback,
    /// and IP literals and unlisted ports are still refused before any lookup.
    #[tokio::test]
    async fn any_public_host_mode_keeps_the_ip_literal_port_and_public_address_guards() {
        let limits = Limits {
            max_connections: 8,
            idle: Duration::from_secs(60),
        };

        let listed_dir = tempfile::tempdir().expect("dir");
        let (listed, stop_listed, task_listed) = serve(&listed_dir, limits);
        let got = connect_answer(&listed, "localhost:443").await;
        assert!(got.starts_with("HTTP/1.1 403"), "got {got:?}");
        assert!(
            got.contains("not in the Stratum egress allowlist"),
            "got {got:?}"
        );

        let open_dir = tempfile::tempdir().expect("dir");
        let (open, stop_open, task_open) =
            serve_with(&open_dir, limits, Allowlist::any_public_host(vec![443]));
        let got = connect_answer(&open, "localhost:443").await;
        assert!(got.starts_with("HTTP/1.1 403"), "got {got:?}");
        assert!(
            got.contains("non-public IP addresses"),
            "the name passes, the loopback answer does not: {got:?}"
        );
        for refused in ["127.0.0.1:443", "localhost:22"] {
            let got = connect_answer(&open, refused).await;
            assert!(
                got.contains("not in the Stratum egress allowlist"),
                "{refused}: {got:?}"
            );
        }

        let _ = stop_listed.send(());
        let _ = stop_open.send(());
        task_listed.await.expect("serve ends");
        task_open.await.expect("serve ends");
    }
}
