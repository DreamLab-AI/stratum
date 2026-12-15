//! One `CONNECT`: parsing, the order of the checks, the connection and the
//! counted copy.

use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use stratum_work_wire::lease::LeaseId;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};

use super::hello::{names_match, read_hello, Hello};
use super::registry::{Class, Egress, LanPolicy, LeaseEntry, Refusal, TunnelSlot};
use crate::policy::is_public_ip;

const MAX_HEAD_BYTES: usize = 8192;
const CHUNK: usize = 16 * 1024;

/// Resolves a name to addresses. The binary uses [`SystemResolver`]; tests
/// use a fake of their own.
pub trait Resolver: Send + Sync + 'static {
    /// Resolves `host` once; the answer is every address the name has.
    fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = io::Result<Vec<IpAddr>>> + Send;
}

/// Opens a connection to an address that has been classified. The binary
/// uses [`TcpConnector`]; tests use a fake of their own.
pub trait Connector: Send + Sync + 'static {
    /// The connection.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// Connects to `addr`.
    fn connect(&self, addr: SocketAddr) -> impl Future<Output = io::Result<Self::Stream>> + Send;
}

/// The operating system's resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

/// `host` as an absolute name, with the root label: `getaddrinfo` applies
/// the container's `resolv.conf` search list and `ndots` to a name without
/// one, so `api.example.org` could be tried as
/// `api.example.org.<search-domain>` first. The allowlist is matched on the
/// bare name, before this; only the resolver call sees the dot.
pub fn absolute_name(host: &str) -> String {
    if host.ends_with('.') {
        host.to_owned()
    } else {
        format!("{host}.")
    }
}

/// Resolves `host` through `lookup`, which is given the absolute name. The
/// only path from [`SystemResolver`] to the operating system's resolver, so
/// that a test can see what name it is given.
async fn resolve_via<F, Fut>(host: &str, port: u16, lookup: F) -> io::Result<Vec<IpAddr>>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: Future<Output = io::Result<Vec<IpAddr>>>,
{
    lookup(absolute_name(host), port).await
}

impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
        resolve_via(host, port, |name, port| async move {
            Ok(tokio::net::lookup_host((name, port))
                .await?
                .map(|addr| addr.ip())
                .collect())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_via;

    /// SJ124: whatever name the allowlist matched, the operating system's
    /// resolver is asked for the absolute one, so the container's search
    /// list cannot apply.
    #[tokio::test]
    async fn sj124_the_resolver_is_given_the_absolute_name() {
        let seen = std::sync::Mutex::new(Vec::new());
        for host in ["api.example.org", "api.example.org."] {
            resolve_via(host, 443, |name, port| {
                seen.lock().unwrap().push((name, port));
                async { Ok(Vec::new()) }
            })
            .await
            .unwrap();
        }
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("api.example.org.".to_owned(), 443),
                ("api.example.org.".to_owned(), 443)
            ]
        );
    }
}

/// A plain TCP connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct TcpConnector;

impl Connector for TcpConnector {
    type Stream = TcpStream;

    async fn connect(&self, addr: SocketAddr) -> io::Result<TcpStream> {
        TcpStream::connect(addr).await
    }
}

/// Why `ip` does not belong to `class`, or `None` when it does: public for
/// an external destination; inside the node's LAN ranges, clear of the
/// table of addresses no class may reach, of this service's own networks
/// and of the node host's own addresses, for a LAN one. The host's
/// addresses are refused for an external destination too.
fn class_refusal(class: Class, ip: IpAddr, policy: &LanPolicy) -> Option<Refusal> {
    match class {
        Class::External => {
            if !is_public_ip(ip) {
                Some(Refusal::ADDRESS_CLASS)
            } else if policy.is_host(ip) {
                // A name the member controls can point at the host's own
                // public address; an empty list refuses nothing here.
                Some(Refusal::HOST_ADDRESS)
            } else {
                None
            }
        }
        // Without a reading of its own networks the service cannot tell
        // the host's gateway from a device: it reaches no LAN address.
        Class::Lan => policy.refusal(ip),
    }
}

/// The destination as the report records it, and so as the audit log shows
/// it: a host name in the grammar of RFC 1123 (labels of 1 to 63 lower-case
/// letters, digits and hyphens, none starting or ending with a hyphen, 253
/// characters at most), else the bucket the report uses for the rest. A job
/// chooses the names it asks for, so nothing else reaches the log.
fn recorded(host: &str, port: u16) -> (String, u16) {
    let clean = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    if clean && port != 0 {
        (host.to_owned(), port)
    } else {
        ("-".to_owned(), 1)
    }
}

/// Splits `host:port` at the last colon; the port is 1 to 65535. An IPv6
/// literal in brackets is returned without them and is refused later as a
/// literal.
fn parse_authority(target: &str) -> Option<(String, u16)> {
    let (host, port) = target.rsplit_once(':')?;
    let port: u16 = port.parse().ok().filter(|port| *port != 0)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

/// Reads the request head. Returns it and whatever the client sent behind
/// it: a client that does not wait for the answer sends its first bytes
/// right after the head, and they are the tunnel's, not the head's.
async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(buf[..pos].to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))?;
            return Ok((head, buf[pos + 4..].to_vec()));
        }
        if buf.len() >= MAX_HEAD_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "head too large"));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Records `refusal` for `destination` on the tunnel's own entry and
/// answers it.
async fn refuse_and_answer<S: AsyncWrite + Unpin>(
    slot: &TunnelSlot,
    destination: &(String, u16),
    client: &mut S,
    refusal: Refusal,
) {
    slot.refuse(&recorded(&destination.0, destination.1), refusal.reason);
    answer(client, refusal.status, refusal.client_reason()).await;
}

async fn answer<S: AsyncWrite + Unpin>(stream: &mut S, status: u16, text: &str) {
    let phrase = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = format!("{text}\n");
    let head = format!(
        "HTTP/1.1 {status} {phrase}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.flush().await;
}

impl<R: Resolver, C: Connector> Egress<R, C> {
    /// Serves one connection made to `lease`'s socket: reads its `CONNECT`
    /// and either refuses it with a status or tunnels it.
    pub async fn serve_connection<S>(&self, lease: LeaseId, mut client: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let Ok(Ok((head, behind))) = timeout(self.limits.handshake, read_head(&mut client)).await
        else {
            return;
        };
        let request = head.lines().next().unwrap_or_default();
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        if !method.eq_ignore_ascii_case("CONNECT") {
            answer(&mut client, 405, "only CONNECT is served").await;
            return;
        }
        let Some(destination) = parse_authority(target) else {
            answer(&mut client, 400, "the target is not host:port").await;
            return;
        };
        let record_as = recorded(&destination.0, destination.1);
        let mut slot = match self.admit(&lease, &destination, &record_as) {
            Ok(slot) => slot,
            Err(refusal) => {
                answer(&mut client, refusal.status, refusal.reason).await;
                return;
            }
        };
        let class = slot.class;
        let addrs = match (class, destination.0.parse::<IpAddr>()) {
            // A LAN destination that is an IP literal is connected to as
            // written: there is no name to resolve, and what it says is
            // judged below like any other address.
            (Class::Lan, Ok(ip)) => vec![ip],
            // Past the allowlist and the limits: only now is the name
            // resolved.
            _ => match timeout(
                self.limits.connect,
                self.resolver.resolve(&destination.0, destination.1),
            )
            .await
            {
                Ok(Ok(addrs)) if !addrs.is_empty() => addrs,
                _ => {
                    return refuse_and_answer(&slot, &destination, &mut client, Refusal::RESOLVE)
                        .await
                }
            },
        };
        // The policy is read only now, after the resolve (which may take as
        // long as `connect`): an address is judged by what the ranges and
        // the service's own networks say when it is about to be used.
        let policy = self.lan_policy();
        // Every address is classified, by the class the destination was
        // listed in; one that does not belong refuses the whole answer.
        if let Some(refusal) = addrs
            .iter()
            .find_map(|ip| class_refusal(class, *ip, &policy))
        {
            return refuse_and_answer(&slot, &destination, &mut client, refusal).await;
        }
        let upstream = self.connect_first(&slot, addrs, &destination, class).await;
        let upstream = match upstream {
            Ok(upstream) => upstream,
            Err(refusal) => {
                return refuse_and_answer(&slot, &destination, &mut client, refusal).await
            }
        };
        // `record_address` re-judged the connection against the policy of
        // this moment; if that (or a narrowing, or the lease leaving the
        // view) cut it, no 200 and no payload byte is sent. The refusal
        // recorded is the real cause.
        if *slot.kill.borrow() {
            let refusal = self.kill_cause(&slot, &destination);
            return refuse_and_answer(&slot, &destination, &mut client, refusal).await;
        }
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        let _ = client.flush().await;
        let mut first = behind;
        if class == Class::External {
            // The first bytes must be a TLS hello that names this very
            // destination; nothing is sent on until they do. The wait ends
            // at once if the lease leaves the view or narrows past this
            // destination, at its deadline, or when the view goes stale.
            let read = tokio::select! {
                read = read_hello(&mut client, first, self.limits.handshake) => read,
                _ = slot.kill.wait_for(|killed| *killed) => return,
                () = tokio::time::sleep_until(slot.expires) => return,
                () = self.view_gone() => return,
            };
            match read {
                (bytes, Hello::Name(name)) if names_match(&name, &destination.0) => first = bytes,
                _ => {
                    slot.refuse(
                        &recorded(&destination.0, destination.1),
                        Refusal::SERVER_NAME.reason,
                    );
                    return;
                }
            }
        }
        self.copy(slot, &destination, client, upstream, first).await;
    }

    /// Connects to the first address that answers and records it, which
    /// judges the connection again against the policy of this moment.
    async fn connect_first(
        &self,
        slot: &TunnelSlot,
        addrs: Vec<IpAddr>,
        destination: &(String, u16),
        class: Class,
    ) -> Result<C::Stream, Refusal> {
        for ip in addrs {
            // Each address is judged by the policy of the moment it is
            // dialled, not that of the resolve: a narrowing during an
            // earlier address's timeout is honoured, and a kill ends the
            // attempts. (The dial itself is a TCP handshake that cannot be
            // recalled once started; no payload follows it.)
            if *slot.kill.borrow() {
                return Err(self.kill_cause(slot, destination));
            }
            if let Some(refusal) = class_refusal(class, ip, &self.lan_policy()) {
                // One address out of policy refuses the whole answer, as at
                // the resolve.
                return Err(refusal);
            }
            let addr = SocketAddr::new(ip, destination.1);
            if let Ok(Ok(stream)) = timeout(self.limits.connect, self.connector.connect(addr)).await
            {
                self.record_address(slot, ip);
                return Ok(stream);
            }
        }
        // A kill that landed while the last dial was failing is the cause
        // of the refusal, not the dial.
        if *slot.kill.borrow() {
            return Err(self.kill_cause(slot, destination));
        }
        Err(Refusal::CONNECT)
    }

    /// The counted copy: both directions, the byte cap, the idle limit,
    /// the lease's deadline and the kill switch. Ends when both directions
    /// are done or any of them fails.
    async fn copy<S, U>(
        &self,
        mut slot: TunnelSlot,
        destination: &(String, u16),
        client: S,
        upstream: U,
        first: Vec<u8>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send,
        U: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let idle = self.limits.idle;
        let touched = AtomicU64::new(0);
        let started = Instant::now();
        let (client_r, client_w) = tokio::io::split(client);
        let (upstream_r, mut upstream_w) = tokio::io::split(upstream);
        let entry = Arc::clone(&slot.entry);
        // What the client sent before the tunnel was running (its first
        // bytes), counted against the cap like any other.
        if *slot.kill.borrow() {
            return;
        }
        if !first.is_empty() {
            let wanted = u64::try_from(first.len()).unwrap_or(u64::MAX);
            let allowed = usize::try_from(entry.reserve(wanted)).unwrap_or(0);
            let sent = timeout(idle, upstream_w.write_all(&first[..allowed]))
                .await
                .is_ok_and(|written| written.is_ok());
            if sent {
                entry.count(destination, u64::try_from(allowed).unwrap_or(0), 0);
            }
            if !sent || allowed < first.len() {
                return;
            }
        }
        let up = pump(
            client_r,
            upstream_w,
            &entry,
            destination,
            Direction::Up,
            idle,
            &touched,
            started,
        );
        let down = pump(
            upstream_r,
            client_w,
            &entry,
            destination,
            Direction::Down,
            idle,
            &touched,
            started,
        );
        let both = async { tokio::try_join!(up, down) };
        tokio::select! {
            biased;
            _ = slot.kill.wait_for(|killed| *killed) => {}
            _ = both => {}
            () = tokio::time::sleep_until(slot.expires) => {}
            () = self.view_gone() => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Up,
    Down,
}

/// Why a direction stopped early.
#[derive(Debug)]
enum Stop {
    Io,
    Cap,
    Idle,
}

#[expect(
    clippy::too_many_arguments,
    reason = "one direction of one tunnel: its two ends, its counters and its limits"
)]
async fn pump<R, W>(
    mut reader: R,
    mut writer: W,
    entry: &LeaseEntry,
    destination: &(String, u16),
    direction: Direction,
    idle: Duration,
    touched: &AtomicU64,
    started: Instant,
) -> Result<(), Stop>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = match timeout(idle, reader.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(_)) => return Err(Stop::Io),
            Err(_) => {
                // This direction was quiet for the idle limit; the tunnel
                // is idle only if the other one was too.
                let last = started + Duration::from_millis(touched.load(Ordering::SeqCst));
                if Instant::now().saturating_duration_since(last) >= idle {
                    return Err(Stop::Idle);
                }
                continue;
            }
        };
        if n == 0 {
            let _ = writer.shutdown().await;
            return Ok(());
        }
        touched.store(
            u64::try_from(
                Instant::now()
                    .saturating_duration_since(started)
                    .as_millis(),
            )
            .unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
        let wanted = u64::try_from(n).unwrap_or(u64::MAX);
        let allowed = usize::try_from(entry.reserve(wanted)).unwrap_or(0);
        if allowed == 0 {
            return Err(Stop::Cap);
        }
        match timeout(idle, writer.write_all(&buf[..allowed])).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(Stop::Io),
            Err(_) => return Err(Stop::Idle),
        }
        let carried = u64::try_from(allowed).unwrap_or(u64::MAX);
        match direction {
            Direction::Up => entry.count(destination, carried, 0),
            Direction::Down => entry.count(destination, 0, carried),
        }
        if allowed < n {
            return Err(Stop::Cap);
        }
    }
}
