//! A strict, blocking HTTP/1.1 client exchange for the internal sockets: one
//! request per connection, `Content-Length` framing only, after the
//! signer's client (`stratum-signer/src/http.rs`, which is crate-private).
//!
//! With the `testing` feature it also reads one request, for the scripted
//! socket doubles.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The largest answer a client accepts.
pub(crate) const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// A response as a client reads it.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// Finds the end of the head: the index just past `\r\n\r\n`.
fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

/// What remains of `deadline`, or `None` once it has passed.
fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(left)
}

/// Writes one client request with `Connection: close`.
pub(crate) fn write_request<W: Write>(
    stream: &mut W,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
) -> io::Result<()> {
    let mut head =
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(body) = body {
        let _ = write!(
            head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(body) = body {
        stream.write_all(body)?;
    }
    stream.flush()
}

/// Reads one response, framed by `Content-Length`, by `deadline`.
pub(crate) fn read_response(stream: &mut UnixStream, deadline: Instant) -> io::Result<Response> {
    let protocol = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "answer timed out");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut framing: Option<(usize, u16, usize)> = None;
    loop {
        if let Some((head_len, _, body_len)) = framing {
            if buf.len() >= head_len + body_len {
                break;
            }
        }
        let left = remaining(deadline).ok_or_else(timed_out)?;
        stream.set_read_timeout(Some(left))?;
        let read = match stream.read(&mut chunk) {
            Ok(0) => return Err(protocol("closed before a complete answer")),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Err(timed_out()),
            Err(err) => return Err(err),
        };
        buf.extend_from_slice(&chunk[..read]);
        if buf.len() > MAX_RESPONSE_BYTES {
            return Err(protocol("answer too large"));
        }
        if framing.is_none() {
            if let Some(end) = head_end(&buf) {
                let (status, length) = parse_response_head(&buf[..end - 4])?;
                if end
                    .checked_add(length)
                    .is_none_or(|total| total > MAX_RESPONSE_BYTES)
                {
                    return Err(protocol("answer too large"));
                }
                framing = Some((end, status, length));
            }
        }
    }
    let (head_len, status, body_len) = framing.ok_or_else(|| protocol("no answer"))?;
    Ok(Response {
        status,
        body: buf[head_len..head_len + body_len].to_vec(),
    })
}

/// Parses a response head (without the blank line) into its status and
/// `Content-Length`.
fn parse_response_head(head: &[u8]) -> io::Result<(u16, usize)> {
    let protocol = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    let text = std::str::from_utf8(head).map_err(|_| protocol("answer head is not text"))?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix("HTTP/1.1 "))
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| protocol("malformed status line"))?;
    let mut length = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                if length.is_some() {
                    return Err(protocol("repeated content length"));
                }
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| protocol("malformed content length"))?,
                );
            }
        }
    }
    let length = length.ok_or_else(|| protocol("answer has no content length"))?;
    Ok((status, length))
}

/// Sends one request on a fresh connection and reads its answer.
///
/// A server at its connection limit may answer and close before the request
/// is written; after a broken pipe or reset on the write, the answer is
/// still read, and the write error is reported only when there is none.
pub(crate) fn exchange(
    socket: &std::path::Path,
    timeout: Duration,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
) -> io::Result<Response> {
    let deadline = Instant::now() + timeout;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(timeout))?;
    match write_request(&mut stream, method, target, body) {
        Ok(()) => read_response(&mut stream, deadline),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            read_response(&mut stream, deadline).map_err(|_| err)
        }
        Err(err) => Err(err),
    }
}

/// The server side, for the scripted doubles.
#[cfg(feature = "testing")]
pub(crate) mod server {
    use std::io::{self, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use super::{head_end, remaining};

    /// The largest request a double reads, head and body.
    const MAX_REQUEST_BYTES: usize = 1024 * 1024;

    /// A request as a double reads it.
    #[derive(Debug)]
    pub(crate) struct Request {
        pub(crate) method: String,
        pub(crate) target: String,
        pub(crate) body: Vec<u8>,
    }

    /// Reads one request within `timeout`; `None` if it is malformed,
    /// too large, late or the peer closed.
    pub(crate) fn read_request(stream: &mut UnixStream, timeout: Duration) -> Option<Request> {
        let deadline = Instant::now() + timeout;
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut parsed: Option<(usize, String, String, usize)> = None;
        loop {
            if let Some((head_len, _, _, body_len)) = &parsed {
                if buf.len() >= head_len + body_len {
                    break;
                }
            }
            stream.set_read_timeout(Some(remaining(deadline)?)).ok()?;
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(read) => buf.extend_from_slice(&chunk[..read]),
            }
            if buf.len() > MAX_REQUEST_BYTES {
                return None;
            }
            if parsed.is_none() {
                if let Some(end) = head_end(&buf) {
                    let (method, target, length) = parse_head(&buf[..end - 4])?;
                    parsed = Some((end, method, target, length));
                }
            }
        }
        let (head_len, method, target, body_len) = parsed?;
        if buf.len() != head_len + body_len {
            return None;
        }
        Some(Request {
            method,
            target,
            body: buf[head_len..].to_vec(),
        })
    }

    fn parse_head(head: &[u8]) -> Option<(String, String, usize)> {
        let text = std::str::from_utf8(head).ok()?;
        let mut lines = text.split("\r\n");
        let mut parts = lines.next()?.split(' ');
        let (Some(method), Some(target), Some("HTTP/1.1"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        let mut length = 0usize;
        for line in lines {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("transfer-encoding") {
                return None;
            }
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
        Some((method.to_owned(), target.to_owned(), length))
    }

    /// Writes one JSON answer with `Connection: close`.
    pub(crate) fn write_response(
        stream: &mut UnixStream,
        status: u16,
        body: &[u8],
    ) -> io::Result<()> {
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            409 => "Conflict",
            503 => "Service Unavailable",
            _ => "Other",
        };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()
    }
}
