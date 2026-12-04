//! A strict, blocking HTTP/1.1 reader and writer for the signer's sockets:
//! one request per connection, `Content-Length` framing only.
//!
//! The server side reads one request within a total deadline and a total
//! size: the request line (`METHOD SP origin-form SP HTTP/1.1`), CRLF line
//! endings, well-formed header fields, at most one `Content-Length`, no
//! `Transfer-Encoding`, and exactly `Content-Length` body bytes after the
//! head, nothing more. The answer always carries `Connection: close`.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

/// The largest request, head and body together: 16 KiB.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// The longest the signer waits for a whole request: 5 s.
pub const READ_DEADLINE: Duration = Duration::from_secs(5);

/// The longest the signer spends writing an answer.
pub(crate) const WRITE_DEADLINE: Duration = Duration::from_secs(5);

/// The largest answer a client accepts: an export of the largest keystore
/// in base64 fits with room to spare.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// A request as read from a socket.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) body: Vec<u8>,
}

/// Why a request could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadError {
    /// More than [`MAX_REQUEST_BYTES`].
    TooLarge,
    /// Not complete within the deadline.
    Timeout,
    /// The bytes break the grammar.
    Grammar,
    /// The peer closed before a complete request, or the socket failed.
    Closed,
}

/// Finds the end of the head: the index just past `\r\n\r\n`.
fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

/// Sets the stream's read timeout to what remains of `deadline`.
fn remaining(deadline: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    (!left.is_zero()).then_some(left)
}

/// Reads exactly one request from `stream` by `deadline`.
pub(crate) fn read_request<S>(stream: &mut S, deadline: Instant) -> Result<Request, ReadError>
where
    S: Read + SetReadTimeout,
{
    let mut buf: Vec<u8> = Vec::with_capacity(MAX_REQUEST_BYTES + 1);
    let mut chunk = [0u8; 4096];
    // The head's length, the request, and the whole request's length
    // (head and body, checked not to overflow and to fit the bound).
    let mut parsed: Option<(usize, Request, usize)> = None;
    loop {
        if let Some((_, _, total)) = &parsed {
            if buf.len() >= *total {
                break;
            }
        }
        let left = remaining(deadline).ok_or(ReadError::Timeout)?;
        stream
            .set_read_timeout_to(left)
            .map_err(|_| ReadError::Closed)?;
        let read = match stream.read(&mut chunk) {
            Ok(0) => return Err(ReadError::Closed),
            Ok(read) => read,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ReadError::Timeout)
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(ReadError::Closed),
        };
        buf.extend_from_slice(&chunk[..read]);
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(ReadError::TooLarge);
        }
        if parsed.is_none() {
            if let Some(end) = head_end(&buf) {
                let (request, body_len) = parse_head(&buf[..end])?;
                let total = end
                    .checked_add(body_len)
                    .filter(|total| *total <= MAX_REQUEST_BYTES)
                    .ok_or(ReadError::TooLarge)?;
                parsed = Some((end, request, total));
            } else if buf.contains(&b'\n') && bare_line_feed(&buf) {
                return Err(ReadError::Grammar);
            }
        }
    }
    let (head_len, mut request, total) = parsed.ok_or(ReadError::Grammar)?;
    if buf.len() != total {
        return Err(ReadError::Grammar);
    }
    request.body = buf[head_len..].to_vec();
    Ok(request)
}

/// Whether a line feed appears without its carriage return.
fn bare_line_feed(buf: &[u8]) -> bool {
    buf.iter()
        .enumerate()
        .any(|(at, byte)| *byte == b'\n' && (at == 0 || buf[at - 1] != b'\r'))
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Parses the head (ending in the blank line) into a request with no body
/// yet, and the body's length.
fn parse_head(head: &[u8]) -> Result<(Request, usize), ReadError> {
    if bare_line_feed(head) {
        return Err(ReadError::Grammar);
    }
    let text = std::str::from_utf8(head).map_err(|_| ReadError::Grammar)?;
    let text = text.strip_suffix("\r\n\r\n").ok_or(ReadError::Grammar)?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or(ReadError::Grammar)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ReadError::Grammar);
    };
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || version != "HTTP/1.1"
        || !target.starts_with('/')
        || !target.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(ReadError::Grammar);
    }
    let mut content_length: Option<usize> = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(ReadError::Grammar)?;
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(ReadError::Grammar);
        }
        let value = value.trim_matches([' ', '\t']);
        if value.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
            return Err(ReadError::Grammar);
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(ReadError::Grammar);
        }
        if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some()
                || value.is_empty()
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ReadError::Grammar);
            }
            content_length = Some(value.parse().map_err(|_| ReadError::TooLarge)?);
        }
    }
    Ok((
        Request {
            method: method.to_owned(),
            target: target.to_owned(),
            body: Vec::new(),
        },
        content_length.unwrap_or(0),
    ))
}

/// The reason phrase for each status the signer sends.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

/// Writes one JSON answer with `Connection: close`.
pub(crate) fn write_response<W: Write>(stream: &mut W, status: u16, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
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

/// A response as a client reads it.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// Reads one response, framed by `Content-Length`, by `deadline`.
pub(crate) fn read_response<S>(stream: &mut S, deadline: Instant) -> io::Result<Response>
where
    S: Read + SetReadTimeout,
{
    let protocol = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut framing: Option<(usize, u16, usize)> = None;
    loop {
        if let Some((head_len, _, body_len)) = framing {
            if buf.len() >= head_len + body_len {
                break;
            }
        }
        let left = remaining(deadline)
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "signer answer timed out"))?;
        stream.set_read_timeout_to(left)?;
        let read = match stream.read(&mut chunk) {
            Ok(0) => return Err(protocol("signer closed before a complete answer")),
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "signer answer timed out",
                ))
            }
            Err(err) => return Err(err),
        };
        buf.extend_from_slice(&chunk[..read]);
        if buf.len() > MAX_RESPONSE_BYTES {
            return Err(protocol("signer answer too large"));
        }
        if framing.is_none() {
            if let Some(end) = head_end(&buf) {
                let text = std::str::from_utf8(&buf[..end - 4])
                    .map_err(|_| protocol("answer head is not text"))?;
                let mut lines = text.split("\r\n");
                let status_line = lines.next().unwrap_or_default();
                let status = status_line
                    .strip_prefix("HTTP/1.1 ")
                    .and_then(|rest| rest.get(..3))
                    .and_then(|code| code.parse::<u16>().ok())
                    .ok_or_else(|| protocol("malformed status line"))?;
                let mut length = None;
                for line in lines {
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse::<usize>().ok();
                        }
                    }
                }
                let length = length.ok_or_else(|| protocol("answer has no content length"))?;
                if end
                    .checked_add(length)
                    .is_none_or(|total| total > MAX_RESPONSE_BYTES)
                {
                    return Err(protocol("signer answer too large"));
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

/// A stream whose read timeout can be set, so a deadline can be applied as
/// the time remaining before each read.
pub(crate) trait SetReadTimeout {
    /// Sets the timeout of the next reads.
    fn set_read_timeout_to(&mut self, timeout: Duration) -> io::Result<()>;
}

impl SetReadTimeout for std::os::unix::net::UnixStream {
    fn set_read_timeout_to(&mut self, timeout: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Script {
        data: Vec<u8>,
        at: usize,
        step: usize,
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl SetReadTimeout for Script {
        fn set_read_timeout_to(&mut self, _: Duration) -> io::Result<()> {
            Ok(())
        }
    }

    fn read(data: &[u8]) -> Result<Request, ReadError> {
        let mut script = Script {
            data: data.to_vec(),
            at: 0,
            step: 7,
        };
        read_request(&mut script, Instant::now() + Duration::from_secs(5))
    }

    /// S15: a `Content-Length` near `usize::MAX` is the oversize refusal,
    /// never an overflow.
    #[test]
    fn a_huge_content_length_is_too_large_not_an_overflow() {
        for length in [
            u64::MAX,
            u64::MAX - 10,
            u64::try_from(MAX_REQUEST_BYTES).expect("fits") + 1,
        ] {
            let head = format!("POST /v1/keys HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{{}}");
            assert_eq!(
                read(head.as_bytes()).err(),
                Some(ReadError::TooLarge),
                "Content-Length {length}"
            );
        }
    }

    /// S15, the client side: a signer answering a `Content-Length` near
    /// `usize::MAX` is refused as too large.
    #[test]
    fn a_huge_answer_length_is_refused_not_an_overflow() {
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{{}}",
            u64::MAX
        );
        let mut script = Script {
            data: answer.into_bytes(),
            at: 0,
            step: 7,
        };
        let refused = read_response(&mut script, Instant::now() + Duration::from_secs(5))
            .expect_err("refused");
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData, "{refused}");
    }

    #[test]
    fn reads_a_request_in_small_pieces() {
        let request = read(b"POST /v1/keys HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}")
            .expect("valid");
        assert_eq!(
            (
                request.method.as_str(),
                request.target.as_str(),
                request.body.as_slice()
            ),
            ("POST", "/v1/keys", b"{}".as_slice()),
            "parsed"
        );
    }

    #[test]
    fn refuses_grammar_breaks() {
        for bad in [
            b"GET /v1/keys HTTP/1.0\r\n\r\n".as_slice(),
            b"GET /v1/keys HTTP/1.1\n\n",
            b"GET v1 HTTP/1.1\r\n\r\n",
            b"get /v1/keys HTTP/1.1\r\n\r\n",
            b"POST /v1/keys HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"POST /v1/keys HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n{",
            b"GET /v1/keys HTTP/1.1\r\nbad header\r\n\r\n",
        ] {
            assert!(
                matches!(read(bad), Err(ReadError::Grammar | ReadError::Closed)),
                "refused: {:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn refuses_oversize_before_reading_the_body() {
        let head = format!("POST /v1/keys HTTP/1.1\r\nContent-Length: {MAX_REQUEST_BYTES}\r\n\r\n");
        assert_eq!(
            read(head.as_bytes()).err(),
            Some(ReadError::TooLarge),
            "declared size"
        );
        let mut big = b"GET /".to_vec();
        big.extend(std::iter::repeat_n(b'a', MAX_REQUEST_BYTES));
        assert_eq!(read(&big).err(), Some(ReadError::TooLarge), "endless head");
    }
}
