//! One HTTP/1.1 exchange over the lease socket: one request per
//! connection, `Connection: close`, the secret presented as
//! `Authorization: Bearer <64 hex>`.
//!
//! An answer is framed by `Content-Length`, by `Transfer-Encoding: chunked`
//! (the proxy re-frames a relayed body of unknown length that way), or by
//! the end of the connection. Every body is bounded by [`MAX_BODY_BYTES`].
//! The proxy refuses on the request head without reading the body, so an
//! answer that arrives while the body is still being written is read and
//! returned rather than lost to the broken write.

use std::fmt::{self, Write as _};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use stratum_work_wire::lease::LeaseSecret;
use zeroize::Zeroizing;

/// The largest response head the client reads.
const MAX_HEAD_BYTES: usize = 16 * 1024;
/// The largest response body the client reads, however it is framed.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// The longest chunk-size line, extensions included.
const MAX_CHUNK_LINE_BYTES: usize = 1024;
/// The most bytes of trailer lines read and dropped after the last chunk.
const MAX_TRAILER_BYTES: usize = MAX_HEAD_BYTES;

/// The methods a job sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Method {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// `PUT`.
    Put,
    /// `DELETE`.
    Delete,
    /// `POST`, for the result route only.
    Post,
}

impl Method {
    /// The method's name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Post => "POST",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A request is malformed before it is sent: a target or header value
/// that would break the request's framing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("request {0} is not a valid origin-form target or header value")]
pub struct BadRequest(&'static str);

/// One request a job sends on its lease socket.
///
/// # Examples
///
/// ```
/// use stratum_node_sdk::http::{Method, Request};
///
/// # fn main() -> Result<(), stratum_node_sdk::http::BadRequest> {
/// let put = Request::new(Method::Put, "/pods/ab/reports/r.json")?
///     .if_none_match_any()
///     .json(b"{}".to_vec());
/// assert_eq!(put.method(), Method::Put);
/// assert!(Request::new(Method::Get, "/pods/x\r\nHost: y").is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    method: Method,
    target: String,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
}

impl Request {
    /// A request for an origin-form `target`.
    ///
    /// # Errors
    ///
    /// [`BadRequest`] when `target` does not start with `/` or holds a byte
    /// outside visible ASCII.
    pub fn new(method: Method, target: &str) -> Result<Self, BadRequest> {
        if !target.starts_with('/') || !visible_ascii(target) {
            return Err(BadRequest("target"));
        }
        Ok(Self {
            method,
            target: target.to_owned(),
            headers: Vec::new(),
            body: None,
        })
    }

    /// Adds `If-None-Match: *`, for a write that must never overwrite.
    #[must_use]
    pub fn if_none_match_any(mut self) -> Self {
        self.headers.push(("If-None-Match", "*".to_owned()));
        self
    }

    /// Adds `If-Match: <etag>`.
    ///
    /// # Errors
    ///
    /// [`BadRequest`] when the value holds a byte that is not visible ASCII
    /// or a space.
    pub fn if_match(mut self, etag: &str) -> Result<Self, BadRequest> {
        if !header_value(etag) {
            return Err(BadRequest("If-Match"));
        }
        self.headers.push(("If-Match", etag.to_owned()));
        Ok(self)
    }

    /// Sets a body with `Content-Type: application/json`.
    #[must_use]
    pub fn json(self, body: Vec<u8>) -> Self {
        self.body_with_type("application/json", body)
    }

    /// Sets a body with the given static content type.
    #[must_use]
    pub fn body_with_type(mut self, content_type: &'static str, body: Vec<u8>) -> Self {
        self.headers.push(("Content-Type", content_type.to_owned()));
        self.body = Some(body);
        self
    }

    /// The method.
    pub fn method(&self) -> Method {
        self.method
    }

    /// The target.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The body, if any.
    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }
}

fn visible_ascii(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_graphic())
}

fn header_value(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// An answer read from the lease socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    /// Builds a response, for tests and for code that classifies answers.
    pub fn new(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// The status code.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The first value of a header, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Takes the body.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// `error.code` of a JSON error body, `{"error":{"code":…}}`.
    pub fn error_code(&self) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        value.get("error")?.get("code")?.as_str().map(str::to_owned)
    }

    /// `Retry-After` in whole seconds; the HTTP-date form is ignored.
    pub fn retry_after(&self) -> Option<Duration> {
        let text = self.header("Retry-After")?.trim();
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse().ok().map(Duration::from_secs))
            .flatten()
    }
}

/// Sends `request` once on a new connection to `socket` and reads the
/// answer, all within `timeout`.
pub(crate) fn exchange(
    socket: &Path,
    secret: &LeaseSecret,
    request: &Request,
    timeout: Duration,
) -> io::Result<Response> {
    let deadline = Instant::now() + timeout;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(timeout))?;
    if let Err(write_err) = write_request(&mut stream, secret, request) {
        // The proxy answers 401, 403, 413, 429 and 503 `busy` on the head
        // and closes without reading the body, so the write breaks while
        // that answer waits unread. Read it; without one, the write's
        // failure stands.
        return read_response(&mut stream, request.method, deadline).map_err(|_| write_err);
    }
    read_response(&mut stream, request.method, deadline)
}

/// Writes the request. The head, which holds the secret, is built in
/// memory that is zeroised when dropped.
fn write_request<W: Write>(
    stream: &mut W,
    secret: &LeaseSecret,
    request: &Request,
) -> io::Result<()> {
    let mut head = Zeroizing::new(String::with_capacity(256));
    let token = secret.expose_hex();
    // Writing to a String cannot fail.
    let _ = write!(
        head,
        "{} {} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nConnection: close\r\n",
        request.method,
        request.target,
        token.as_str()
    );
    for (name, value) in &request.headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    match (&request.body, request.method) {
        (Some(body), _) => {
            let _ = write!(head, "Content-Length: {}\r\n", body.len());
        }
        (None, Method::Put | Method::Post) => head.push_str("Content-Length: 0\r\n"),
        (None, _) => {}
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if let Some(body) = &request.body {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn protocol(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "answer timed out")
}

/// Where an answer's bytes come from: a socket read under a deadline.
trait Source {
    /// Reads once into `chunk` before `deadline`. Returns the bytes read; 0
    /// at end of stream.
    fn read_within(&mut self, chunk: &mut [u8], deadline: Instant) -> io::Result<usize>;
}

impl Source for UnixStream {
    fn read_within(&mut self, chunk: &mut [u8], deadline: Instant) -> io::Result<usize> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            self.set_read_timeout(Some(left))?;
            match self.read(chunk) {
                Ok(read) => return Ok(read),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(timed_out())
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// Reads into `buf` once, within `deadline`. Returns the bytes read; 0 at
/// end of stream.
fn read_some<S: Source>(stream: &mut S, buf: &mut Vec<u8>, deadline: Instant) -> io::Result<usize> {
    let mut chunk = [0u8; 16 * 1024];
    let read = stream.read_within(&mut chunk, deadline)?;
    buf.extend_from_slice(&chunk[..read]);
    Ok(read)
}

/// How an answer's body is delimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// No body: an answer to `HEAD`, a 1xx, 204 or 304.
    Empty,
    /// `Content-Length`.
    Length(usize),
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Until the end of the connection.
    Close,
}

/// Every value of a header, by case-insensitive name.
fn values<'h>(headers: &'h [(String, String)], name: &str) -> Vec<&'h str> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

/// The answer's framing from its head. Only `chunked` is accepted as a
/// transfer coding, stated once; with `Content-Length` beside it the
/// answer is refused, as an answer whose framing two fields state.
fn framing(method: Method, status: u16, headers: &[(String, String)]) -> io::Result<Framing> {
    let codings = values(headers, "Transfer-Encoding");
    let lengths = values(headers, "Content-Length");
    let chunked = match codings.as_slice() {
        [] => false,
        [one] if one.trim().eq_ignore_ascii_case("chunked") => true,
        _ => return Err(protocol("transfer coding not supported")),
    };
    if chunked && !lengths.is_empty() {
        return Err(protocol("both Transfer-Encoding and Content-Length"));
    }
    let length = match lengths.as_slice() {
        [] => None,
        [text] if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => Some(
            text.parse::<usize>()
                .map_err(|_| protocol("malformed Content-Length"))?,
        ),
        _ => return Err(protocol("malformed Content-Length")),
    };
    if method == Method::Head || status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(Framing::Empty);
    }
    Ok(match (chunked, length) {
        (true, _) => Framing::Chunked,
        (false, Some(length)) => Framing::Length(length),
        (false, None) => Framing::Close,
    })
}

/// Reads up to and past the next CRLF from `raw[*pos..]`, pulling more
/// bytes as needed; returns the line without its CRLF. A line longer than
/// `limit`, or the end of the stream first, is a protocol error.
fn read_line<S: Source>(
    stream: &mut S,
    raw: &mut Vec<u8>,
    pos: &mut usize,
    limit: usize,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let mut scanned = *pos;
    loop {
        let from = scanned.saturating_sub(1).max(*pos);
        if let Some(at) = raw[from..].windows(2).position(|w| w == b"\r\n") {
            let end = from + at;
            if end - *pos > limit {
                return Err(protocol("chunk line too long"));
            }
            let line = raw[*pos..end].to_vec();
            *pos = end + 2;
            return Ok(line);
        }
        if raw.len() - *pos > limit {
            return Err(protocol("chunk line too long"));
        }
        scanned = raw.len();
        if read_some(stream, raw, deadline)? == 0 {
            return Err(protocol("closed inside a chunked body"));
        }
    }
}

/// The size on a chunk-size line: one or more hex digits, then optionally
/// `;` and extensions, which are ignored.
fn chunk_size(line: &[u8]) -> io::Result<usize> {
    let mut digits = line.split(|&b| b == b';').next().unwrap_or_default();
    while let [rest @ .., b' ' | b'\t'] = digits {
        digits = rest;
    }
    if digits.is_empty() || digits.len() > 15 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err(protocol("malformed chunk size"));
    }
    let text = std::str::from_utf8(digits).map_err(|_| protocol("malformed chunk size"))?;
    usize::from_str_radix(text, 16).map_err(|_| protocol("malformed chunk size"))
}

/// Decodes a chunked body whose first bytes are `raw`. The decoded total is
/// bounded by [`MAX_BODY_BYTES`], checked before a chunk's data is read.
/// Trailers are read and dropped, at most [`MAX_TRAILER_BYTES`] of them.
fn read_chunked<S: Source>(
    stream: &mut S,
    mut raw: Vec<u8>,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut pos = 0usize;
    loop {
        let line = read_line(stream, &mut raw, &mut pos, MAX_CHUNK_LINE_BYTES, deadline)?;
        let size = chunk_size(&line)?;
        if size == 0 {
            let mut trailers = 0usize;
            loop {
                let line = read_line(stream, &mut raw, &mut pos, MAX_TRAILER_BYTES, deadline)?;
                if line.is_empty() {
                    return Ok(body);
                }
                trailers = trailers.saturating_add(line.len() + 2);
                if trailers > MAX_TRAILER_BYTES {
                    return Err(protocol("trailers too large"));
                }
            }
        }
        if body
            .len()
            .checked_add(size)
            .is_none_or(|total| total > MAX_BODY_BYTES)
        {
            return Err(protocol("response body too large"));
        }
        // `size` is at most MAX_BODY_BYTES here, so this cannot overflow.
        let end = pos + size + 2;
        while raw.len() < end {
            if read_some(stream, &mut raw, deadline)? == 0 {
                return Err(protocol("closed inside a chunk"));
            }
        }
        if &raw[pos + size..end] != b"\r\n" {
            return Err(protocol("chunk not followed by CRLF"));
        }
        body.extend_from_slice(&raw[pos..pos + size]);
        raw.drain(..end);
        pos = 0;
    }
}

fn read_response<S: Source>(
    stream: &mut S,
    method: Method,
    deadline: Instant,
) -> io::Result<Response> {
    let mut buf = Vec::new();
    let head_len = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(protocol("response head too large"));
        }
        if read_some(stream, &mut buf, deadline)? == 0 {
            return Err(protocol("closed before a complete head"));
        }
    };
    let head =
        std::str::from_utf8(&buf[..head_len - 4]).map_err(|_| protocol("head is not UTF-8"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.splitn(3, ' ');
    if parts.next() != Some("HTTP/1.1") {
        return Err(protocol("not an HTTP/1.1 status line"));
    }
    let status: u16 = parts
        .next()
        .filter(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| protocol("malformed status code"))?;
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| protocol("malformed header"))?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    let framing = framing(method, status, &headers)?;
    let mut body = buf.split_off(head_len);
    let body = match framing {
        Framing::Empty => Vec::new(),
        Framing::Length(length) => {
            if length > MAX_BODY_BYTES {
                return Err(protocol("response body too large"));
            }
            while body.len() < length {
                if read_some(stream, &mut body, deadline)? == 0 {
                    return Err(protocol("closed before the whole body"));
                }
            }
            body.truncate(length);
            body
        }
        Framing::Chunked => read_chunked(stream, body, deadline)?,
        Framing::Close => loop {
            if body.len() > MAX_BODY_BYTES {
                return Err(protocol("response body too large"));
            }
            if read_some(stream, &mut body, deadline)? == 0 {
                break body;
            }
        },
    };
    Ok(Response::new(status, headers, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_head_presents_the_secret_and_frames_the_body() {
        let secret = LeaseSecret::from_hex(&"ef".repeat(32)).expect("secret");
        let request = Request::new(Method::Put, "/pods/a/reports/x.json")
            .expect("request")
            .if_none_match_any()
            .json(b"{\"a\":1}".to_vec());
        let mut out = Vec::new();
        write_request(&mut out, &secret, &request).expect("write");
        let text = String::from_utf8(out).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "PUT /pods/a/reports/x.json HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nConnection: close\r\nIf-None-Match: *\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{{\"a\":1}}",
                "ef".repeat(32)
            )
        );
    }

    #[test]
    fn an_empty_put_says_content_length_zero_and_a_get_says_nothing() {
        let secret = LeaseSecret::from_hex(&"ef".repeat(32)).expect("secret");
        let mut out = Vec::new();
        write_request(
            &mut out,
            &secret,
            &Request::new(Method::Put, "/p").expect("r"),
        )
        .expect("w");
        assert!(String::from_utf8_lossy(&out).ends_with("Content-Length: 0\r\n\r\n"));
        let mut out = Vec::new();
        write_request(
            &mut out,
            &secret,
            &Request::new(Method::Get, "/p").expect("r"),
        )
        .expect("w");
        assert!(!String::from_utf8_lossy(&out).contains("Content-Length"));
    }

    #[test]
    fn header_values_cannot_inject_lines() {
        let request = Request::new(Method::Get, "/p").expect("request");
        assert!(request.clone().if_match("\"a\"\r\nX: y").is_err());
        assert!(request.if_match("\"abc\"").is_ok());
        assert!(Request::new(Method::Get, "relative").is_err());
        assert!(Request::new(Method::Get, "/a b").is_err());
    }

    #[test]
    fn retry_after_reads_seconds_only() {
        let with = |value: &str| {
            Response::new(
                503,
                vec![("retry-after".to_owned(), value.to_owned())],
                Vec::new(),
            )
            .retry_after()
        };
        assert_eq!(with("5"), Some(Duration::from_secs(5)));
        assert_eq!(with("-1"), None);
        assert_eq!(with("Wed, 21 Oct 2015 07:28:00 GMT"), None);
    }

    /// A source that yields one scripted piece per read, then end of
    /// stream: each piece boundary is a read boundary.
    struct Pieces(std::collections::VecDeque<Vec<u8>>);

    impl Source for Pieces {
        fn read_within(&mut self, chunk: &mut [u8], _deadline: Instant) -> io::Result<usize> {
            let Some(mut piece) = self.0.pop_front() else {
                return Ok(0);
            };
            if piece.len() > chunk.len() {
                let rest = piece.split_off(chunk.len());
                self.0.push_front(rest);
            }
            chunk[..piece.len()].copy_from_slice(&piece);
            Ok(piece.len())
        }
    }

    fn read(method: Method, pieces: &[&[u8]]) -> io::Result<Response> {
        let mut source = Pieces(pieces.iter().map(|p| p.to_vec()).collect());
        read_response(&mut source, method, Instant::now() + Duration::from_secs(5))
    }

    const CHUNKED: &[u8] =
        b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";

    fn kind_of(result: io::Result<Response>) -> String {
        match result {
            Ok(response) => panic!("expected a protocol error, got {response:?}"),
            Err(err) => {
                assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
                err.to_string()
            }
        }
    }

    #[test]
    fn e3b_19_chunked_body_is_decoded_across_any_read_split() {
        let wire = [CHUNKED, b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n"].concat();
        // Every split point, and one byte per read.
        for at in 1..wire.len() {
            let got = read(Method::Get, &[&wire[..at], &wire[at..]]).expect("decoded");
            assert_eq!(got.body(), b"hello world", "split at {at}");
        }
        let bytes: Vec<&[u8]> = wire.chunks(1).collect();
        let got = read(Method::Get, &bytes).expect("decoded");
        assert_eq!(got.body(), b"hello world");
        assert_eq!(got.status(), 200);
    }

    #[test]
    fn e3b_19_chunked_zero_length_body_and_trailers_are_dropped() {
        let empty = read(Method::Get, &[CHUNKED, b"0\r\n\r\n"]).expect("empty");
        assert_eq!(empty.body(), b"");
        let trailed = read(
            Method::Get,
            &[CHUNKED, b"2\r\nok\r\n0\r\nX-Sum: 1\r\nY: 2\r\n\r\n"],
        )
        .expect("trailers");
        assert_eq!(trailed.body(), b"ok");
        assert!(
            trailed.header("X-Sum").is_none(),
            "a trailer is not a header"
        );
        let huge_trailer = [
            b"0\r\n".as_slice(),
            &vec![b'a'; MAX_TRAILER_BYTES + 1],
            b"\r\n\r\n",
        ]
        .concat();
        assert_eq!(
            kind_of(read(Method::Get, &[CHUNKED, &huge_trailer])),
            "chunk line too long"
        );
        let many: Vec<u8> = [b"0\r\n".as_slice()]
            .into_iter()
            .chain(std::iter::repeat_n(
                b"X: yyyyyyyyyyyyyyyyyyyyyyyyyyyy\r\n".as_slice(),
                600,
            ))
            .chain([b"\r\n".as_slice()])
            .flatten()
            .copied()
            .collect();
        assert_eq!(
            kind_of(read(Method::Get, &[CHUNKED, &many])),
            "trailers too large"
        );
    }

    #[test]
    fn e3b_19_chunked_body_over_the_cap_is_refused_before_reading_it() {
        // One chunk stating more than the cap: refused on its size line.
        let line = format!("{:x}\r\n", MAX_BODY_BYTES + 1);
        assert_eq!(
            kind_of(read(Method::Get, &[CHUNKED, line.as_bytes()])),
            "response body too large"
        );
        // Many chunks whose total passes the cap.
        let piece = vec![b'z'; 1024 * 1024];
        let mut wire = CHUNKED.to_vec();
        for _ in 0..=MAX_BODY_BYTES / piece.len() {
            wire.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
            wire.extend_from_slice(&piece);
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"0\r\n\r\n");
        assert_eq!(
            kind_of(read(Method::Get, &[&wire])),
            "response body too large"
        );
        // Exactly the cap is accepted.
        let mut wire = CHUNKED.to_vec();
        for _ in 0..MAX_BODY_BYTES / piece.len() {
            wire.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
            wire.extend_from_slice(&piece);
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"0\r\n\r\n");
        assert_eq!(
            read(Method::Get, &[&wire])
                .expect("at the cap")
                .body()
                .len(),
            MAX_BODY_BYTES
        );
    }

    #[test]
    fn e3b_19_malformed_or_truncated_chunks_are_protocol_errors() {
        for (wire, why) in [
            (
                b"+a\r\n0123456789\r\n0\r\n\r\n".as_slice(),
                "malformed chunk size",
            ),
            (b"\r\nab\r\n0\r\n\r\n", "malformed chunk size"),
            (b"-1\r\n", "malformed chunk size"),
            (b"0x2\r\nab\r\n0\r\n\r\n", "malformed chunk size"),
            (b"g\r\n", "malformed chunk size"),
            (b"1000000000000000\r\n", "malformed chunk size"),
            (b"2\r\nabc\r\n0\r\n\r\n", "chunk not followed by CRLF"),
            (b"5\r\nab", "closed inside a chunk"),
            (b"2\r\nab\r\n", "closed inside a chunked body"),
            (b"2\r\nab\r\n0\r\n", "closed inside a chunked body"),
            (b"", "closed inside a chunked body"),
        ] {
            assert_eq!(
                kind_of(read(Method::Get, &[CHUNKED, wire])),
                why,
                "{wire:?}"
            );
        }
        let long = [vec![b'1'; MAX_CHUNK_LINE_BYTES + 1], b"\r\n".to_vec()].concat();
        assert_eq!(
            kind_of(read(Method::Get, &[CHUNKED, &long])),
            "chunk line too long"
        );
    }

    #[test]
    fn e3b_19_only_chunked_is_accepted_as_a_transfer_coding() {
        let with = |fields: &str| {
            let head = format!("HTTP/1.1 200 OK\r\n{fields}Connection: close\r\n\r\n");
            read(Method::Get, &[head.as_bytes(), b"2\r\nok\r\n0\r\n\r\n"])
        };
        assert_eq!(
            with("transfer-encoding:  CHUNKED \r\n")
                .expect("any case")
                .body(),
            b"ok"
        );
        for fields in [
            "Transfer-Encoding: gzip\r\n",
            "Transfer-Encoding: identity\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "Transfer-Encoding: chunked, chunked\r\n",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
            "Transfer-Encoding: \r\n",
        ] {
            assert_eq!(
                kind_of(with(fields)),
                "transfer coding not supported",
                "{fields}"
            );
        }
        assert_eq!(
            kind_of(with("Transfer-Encoding: chunked\r\nContent-Length: 2\r\n")),
            "both Transfer-Encoding and Content-Length"
        );
        assert_eq!(
            kind_of(with("Content-Length: 2\r\nContent-Length: 3\r\n")),
            "malformed Content-Length"
        );
    }

    #[test]
    fn e3b_19_a_head_answer_reads_no_body_whatever_its_framing() {
        let got = read(Method::Head, &[CHUNKED]).expect("head");
        assert_eq!(got.body(), b"");
        let got = read(
            Method::Head,
            &[b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 70\r\nConnection: close\r\n\r\n"],
        )
        .expect("head");
        assert_eq!((got.status(), got.body().len()), (503, 0));
    }

    #[test]
    fn e3b_19_content_length_and_close_framing_are_unchanged() {
        let got = read(
            Method::Get,
            &[
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nab",
                b"cdIGNORED",
            ],
        )
        .expect("length");
        assert_eq!(got.body(), b"abcd");
        let got = read(Method::Get, &[b"HTTP/1.1 200 OK\r\n\r\nab", b"cd"]).expect("close");
        assert_eq!(got.body(), b"abcd");
        let over = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert_eq!(
            kind_of(read(Method::Get, &[over.as_bytes()])),
            "response body too large"
        );
    }
}
