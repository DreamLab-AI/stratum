//! A strict HTTP/1.1 reader and writer, used on the listener (where every
//! byte is hostile) and towards the pod server and the controller sockets.
//!
//! The request side implements the contract's "Gate request grammar": one
//! request line in origin form ending `HTTP/1.1`, CRLF line endings only, no
//! folded or malformed fields, single `Host`, `Authorization`,
//! `Content-Length`, `Content-Type` and `Origin`, no `Transfer-Encoding`,
//! `Upgrade` or `Expect`, a `Connection` field naming only `keep-alive` or
//! `close`, and a head of at most [`MAX_HEAD_BYTES`]. Anything else is a
//! [`GrammarError`], which the gate answers with 400 before any other
//! decision.
//!
//! No general HTTP library is used here on purpose: a library normalises
//! exactly the things the grammar must refuse (duplicate fields, folded
//! lines, alternative framings), and the gate never relays the bytes it
//! read, so it needs a parser whose result is the whole of what it acts on.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// Largest request head the gate reads, request line included: 16 KiB.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;

/// Largest response head accepted from the pod server or the controller.
pub(crate) const MAX_UPSTREAM_HEAD_BYTES: usize = 64 * 1024;

/// Longest chunk-size or trailer line accepted from upstream.
const MAX_CHUNK_LINE: usize = 1024;

/// Most bytes read and discarded while closing a connection.
const MAX_LINGER_BYTES: usize = 1024 * 1024;

/// Size of one read from a socket.
const READ_CHUNK: usize = 16 * 1024;

/// Why a request head broke the grammar. The text is fixed, never taken from
/// the request, so it is safe to return and to log. The gate answers every
/// one of these with 400 before any other decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GrammarError {
    /// The head is larger than [`MAX_HEAD_BYTES`].
    #[error("request head is larger than 16 KiB")]
    HeadTooLarge,
    /// A carriage return or line feed outside a CRLF pair.
    #[error("line endings must be CRLF")]
    BareLineFeed,
    /// The request line is not `METHOD SP target SP version`, the method is
    /// not a token of at most 16 bytes, or the target holds a byte outside
    /// visible ASCII.
    #[error("malformed request line")]
    RequestLine,
    /// The version is not exactly `HTTP/1.1`.
    #[error("only HTTP/1.1 is served")]
    Version,
    /// The target does not start with `/` (absolute form, authority form
    /// or `*`).
    #[error("request target must be in origin form")]
    TargetForm,
    /// A field line without a token name and a colon, or a value holding a
    /// control character.
    #[error("malformed header field")]
    HeaderField,
    /// A field line starting with a space or tab (obsolete line folding).
    #[error("folded header lines are not accepted")]
    Folded,
    /// `Host`, `Authorization`, `Content-Length`, `Content-Type` or
    /// `Origin` given more than once.
    #[error("duplicate header field")]
    Duplicate,
    /// Any `Transfer-Encoding` field.
    #[error("transfer-encoding is not accepted")]
    TransferEncoding,
    /// A `Connection` token other than `keep-alive` or `close`.
    #[error("connection may name only keep-alive or close")]
    Connection,
    /// Any `Upgrade` or `Expect` field.
    #[error("upgrade and expect are not accepted")]
    UpgradeOrExpect,
    /// No `Host` field.
    #[error("host is required")]
    MissingHost,
    /// A `Content-Length` that is not 1 to 19 decimal digits.
    #[error("malformed content-length")]
    ContentLength,
    /// A `PUT` without `Content-Length`.
    #[error("put requires content-length")]
    PutWithoutLength,
    /// A `GET`, `HEAD` or `DELETE` with a non-zero `Content-Length`.
    #[error("this method takes no body")]
    UnexpectedBody,
    /// A query string with a character the pod query grammar
    /// (`stratum_node_core::is_valid_pod_query`) does not accept.
    #[error("query string holds a character that is not accepted")]
    Query,
}

/// A parsed request head. Field names are kept lowercased; values are
/// trimmed of surrounding whitespace and hold only visible ASCII, space and
/// tab.
///
/// Only [`parse_request_head`] makes one, so a value of this type has
/// passed the whole grammar.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestHead {
    /// The method as received (a token of at most 16 bytes; case kept).
    pub method: String,
    /// The request target exactly as received, path and query.
    pub target: String,
    /// Every field in the order received: name lowercased, value trimmed.
    pub headers: Vec<(String, String)>,
    /// The `Content-Length`, if one was given. Always present on `PUT`;
    /// never above zero on `GET`, `HEAD` or `DELETE`.
    pub content_length: Option<u64>,
    /// The caller asked for the connection to close after this response.
    pub close: bool,
}

impl RequestHead {
    /// The first value of field `name` (lowercase).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every value of field `name` (lowercase), in the order received.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The path part of the target.
    pub fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map_or(self.target.as_str(), |(p, _)| p)
    }

    /// The query part of the target, without its `?`, if a `?` is present.
    pub fn query(&self) -> Option<&str> {
        self.target.split_once('?').map(|(_, q)| q)
    }
}

/// `tchar` from RFC 9110: the characters of a method or field name.
fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn is_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().copied().all(is_tchar)
}

/// Field names that must appear at most once.
const SINGLE_FIELDS: [&str; 5] = [
    "host",
    "authorization",
    "content-length",
    "content-type",
    "origin",
];

/// Parses a `Content-Length` value: decimal digits only, at most 19.
pub(crate) fn parse_content_length(value: &str) -> Option<u64> {
    if value.is_empty() || value.len() > 19 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Splits one `name: value` field line. Returns the name as written and the
/// value trimmed of optional whitespace.
fn split_field(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|&b| b == b':')?;
    let (name, rest) = line.split_at(colon);
    if !is_token(name) {
        return None;
    }
    let value = &rest[1..];
    let start = value
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(start, |i| i + 1);
    Some((name, &value[start..end]))
}

/// Parses a request head (the bytes before the blank line that ends it,
/// without that blank line) under the gate grammar.
///
/// Read the bytes with [`Conn::read_head`] and [`MAX_HEAD_BYTES`]; that
/// read already refuses an oversized head or a bare line feed as soon as
/// it sees one.
///
/// # Errors
///
/// [`GrammarError`] naming the first rule the head breaks.
pub fn parse_request_head(head: &[u8]) -> Result<RequestHead, GrammarError> {
    if head.len() > MAX_HEAD_BYTES {
        return Err(GrammarError::HeadTooLarge);
    }
    let lines = split_crlf(head).ok_or(GrammarError::BareLineFeed)?;
    let (request_line, fields) = lines.split_first().ok_or(GrammarError::RequestLine)?;
    let (method, target) = parse_request_line(request_line)?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for &line in fields {
        if line.first().is_some_and(|&b| b == b' ' || b == b'\t') {
            return Err(GrammarError::Folded);
        }
        let (name, value) = split_field(line).ok_or(GrammarError::HeaderField)?;
        if !value
            .iter()
            .all(|&b| b == b'\t' || b == b' ' || (0x21..=0x7e).contains(&b))
        {
            return Err(GrammarError::HeaderField);
        }
        // Both are ASCII by the checks above.
        let name = String::from_utf8_lossy(name).to_ascii_lowercase();
        let value = String::from_utf8_lossy(value).into_owned();
        headers.push((name, value));
    }
    let head = RequestHead {
        method,
        target,
        headers,
        content_length: None,
        close: false,
    };
    check_fields(head)
}

/// Splits a head (without its final blank line) into lines at each CRLF.
/// `None` when a CR or LF appears anywhere but in a CRLF pair.
fn split_crlf(head: &[u8]) -> Option<Vec<&[u8]>> {
    let mut lines = Vec::new();
    let mut rest = head;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        lines.push(&rest[..pos]);
        rest = &rest[pos + 2..];
    }
    lines.push(rest);
    lines
        .iter()
        .all(|line| !line.contains(&b'\r') && !line.contains(&b'\n'))
        .then_some(lines)
}

fn parse_request_line(line: &[u8]) -> Result<(String, String), GrammarError> {
    let mut parts = line.split(|&b| b == b' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(GrammarError::RequestLine);
    };
    if !is_token(method) || method.len() > 16 {
        return Err(GrammarError::RequestLine);
    }
    if version != b"HTTP/1.1" {
        return Err(GrammarError::Version);
    }
    if target.is_empty() || !target.iter().all(|b| (0x21..=0x7e).contains(b)) {
        return Err(GrammarError::RequestLine);
    }
    // Origin form only: absolute form, authority form and `*` are refused.
    if target[0] != b'/' {
        return Err(GrammarError::TargetForm);
    }
    Ok((
        String::from_utf8_lossy(method).into_owned(),
        String::from_utf8_lossy(target).into_owned(),
    ))
}

/// The one route that accepts a WebSocket HTTP/1.1 upgrade (Step 4b).
pub(crate) const SESSION_STREAM_TARGET: &str = "/api/v1/sessions/stream";

/// The field rules of the grammar, applied once every field is read.
fn check_fields(mut head: RequestHead) -> Result<RequestHead, GrammarError> {
    for single in SINGLE_FIELDS {
        if head.all(single).count() > 1 {
            return Err(GrammarError::Duplicate);
        }
    }
    if head.get("transfer-encoding").is_some() {
        return Err(GrammarError::TransferEncoding);
    }
    let allow_ws_upgrade = head.method == "GET" && head.target == SESSION_STREAM_TARGET;
    if head.get("expect").is_some() {
        return Err(GrammarError::UpgradeOrExpect);
    }
    if let Some(upgrade) = head.get("upgrade") {
        if !(allow_ws_upgrade && upgrade.trim().eq_ignore_ascii_case("websocket")) {
            return Err(GrammarError::UpgradeOrExpect);
        }
    }
    let mut close = false;
    for value in head.all("connection") {
        for token in value.split(',') {
            let token = token.trim_matches([' ', '\t']);
            if token.eq_ignore_ascii_case("close")
                || (allow_ws_upgrade && token.eq_ignore_ascii_case("upgrade"))
            {
                close = true;
            } else if !token.eq_ignore_ascii_case("keep-alive") {
                return Err(GrammarError::Connection);
            }
        }
    }
    if head.get("host").is_none() {
        return Err(GrammarError::MissingHost);
    }
    let content_length = match head.get("content-length") {
        Some(value) => Some(parse_content_length(value).ok_or(GrammarError::ContentLength)?),
        None => None,
    };
    match head.method.as_str() {
        "PUT" if content_length.is_none() => return Err(GrammarError::PutWithoutLength),
        "GET" | "HEAD" | "DELETE" if content_length.is_some_and(|n| n > 0) => {
            return Err(GrammarError::UnexpectedBody)
        }
        _ => {}
    }
    if head
        .query()
        .is_some_and(|q| !stratum_node_core::is_valid_pod_query(q))
    {
        return Err(GrammarError::Query);
    }
    head.content_length = content_length;
    head.close = close;
    Ok(head)
}

/// One step of reading a chunked body.
#[derive(Debug)]
pub(crate) enum Chunk {
    /// A chunk's data.
    Data(Vec<u8>),
    /// The last chunk; its trailers have been read and dropped.
    End,
    /// A chunk stating a size over the caller's limit; not read.
    TooLarge,
}

/// Why reading a head failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum HeadError {
    /// The peer closed before sending anything.
    Closed,
    /// The head broke the grammar (too large or a bare line feed seen while
    /// reading).
    Grammar(GrammarError),
    /// The deadline passed.
    TimedOut,
    /// The peer closed mid-head, or the socket failed.
    Io,
}

/// A connection with its read buffer: bytes read past the end of one message
/// stay here for the next read.
///
/// Every read and write takes a deadline or a stall bound, so a peer that
/// stops sending or stops reading cannot hold the task. Works over any
/// stream: a TCP connection, or a Unix socket such as a lease socket.
#[derive(Debug)]
pub struct Conn<S> {
    pub(crate) stream: S,
    buf: Vec<u8>,
    /// Set when the socket is to be reset, not closed politely: its
    /// [`shutdown`](Self::shutdown) then does nothing.
    aborted: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Conn<S> {
    /// Wraps `stream` with an empty read buffer.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            aborted: false,
        }
    }

    /// Marks the connection as abandoned: the caller has set the socket to
    /// reset on close, so [`shutdown`](Self::shutdown) skips its polite
    /// close and its read of what the peer still sends.
    pub(crate) fn abandon(&mut self) {
        self.aborted = true;
    }

    /// Takes any unread bytes already buffered after the request head.
    pub(crate) fn take_buffered(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }

    async fn fill(&mut self) -> io::Result<usize> {
        let mut chunk = vec![0u8; READ_CHUNK];
        let n = self.stream.read(&mut chunk).await?;
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(n)
    }

    async fn fill_by(&mut self, deadline: Instant) -> Result<usize, HeadError> {
        match tokio::time::timeout_at(deadline, self.fill()).await {
            Ok(Ok(n)) => Ok(n),
            Ok(Err(_)) => Err(HeadError::Io),
            Err(_) => Err(HeadError::TimedOut),
        }
    }

    async fn fill_within(&mut self, stall: Duration) -> io::Result<usize> {
        match tokio::time::timeout(stall, self.fill()).await {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "read stalled")),
        }
    }

    /// Reads one head, up to and excluding its terminating blank line, which
    /// is consumed. A bare line feed, or a carriage return not followed by
    /// a line feed, is refused as soon as it is seen; so is a head longer
    /// than `limit` ([`MAX_HEAD_BYTES`] for a request). The whole head must
    /// arrive by `deadline`.
    ///
    /// # Errors
    ///
    /// [`HeadError::Closed`] when the peer closed before sending a byte,
    /// [`HeadError::Grammar`] for a head too large or a bare line feed,
    /// [`HeadError::TimedOut`] past `deadline`, [`HeadError::Io`] for a
    /// head cut short or a failed socket.
    pub async fn read_head(
        &mut self,
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, HeadError> {
        let mut scanned = 0usize;
        loop {
            if let Some(end) = find_head_end(&self.buf, &mut scanned)? {
                let head = self.buf[..end].to_vec();
                self.buf.drain(..end + 4);
                return Ok(head);
            }
            if self.buf.len() > limit + 4 {
                return Err(HeadError::Grammar(GrammarError::HeadTooLarge));
            }
            let was_empty = self.buf.is_empty();
            if self.fill_by(deadline).await? == 0 {
                return Err(if was_empty {
                    HeadError::Closed
                } else {
                    HeadError::Io
                });
            }
        }
    }

    /// Reads exactly `n` body bytes; each read must make progress within
    /// `stall`.
    pub(crate) async fn read_body(&mut self, n: usize, stall: Duration) -> io::Result<Vec<u8>> {
        while self.buf.len() < n {
            if self.fill_within(stall).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "body cut short",
                ));
            }
        }
        let rest = self.buf.split_off(n);
        Ok(std::mem::replace(&mut self.buf, rest))
    }

    /// Returns up to `max` buffered or newly read bytes; an empty vector at
    /// end of stream.
    pub(crate) async fn read_some(&mut self, max: usize, stall: Duration) -> io::Result<Vec<u8>> {
        if self.buf.is_empty() && self.fill_within(stall).await? == 0 {
            return Ok(Vec::new());
        }
        let take = self.buf.len().min(max);
        let rest = self.buf.split_off(take);
        Ok(std::mem::replace(&mut self.buf, rest))
    }

    /// Reads one CRLF-terminated line (chunked framing), without the CRLF.
    async fn read_line(&mut self, stall: Duration) -> io::Result<Vec<u8>> {
        loop {
            if let Some(pos) = self.buf.windows(2).position(|w| w == b"\r\n") {
                let line = self.buf[..pos].to_vec();
                self.buf.drain(..pos + 2);
                return Ok(line);
            }
            if self.buf.len() > MAX_CHUNK_LINE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
            if self.fill_within(stall).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "line cut short",
                ));
            }
        }
    }

    /// Reads the next chunk of a chunked body: `Some(data)` or `None` after
    /// the last chunk and its trailers.
    pub(crate) async fn read_chunk(&mut self, stall: Duration) -> io::Result<Option<Vec<u8>>> {
        match self.read_chunk_up_to(stall, usize::MAX).await? {
            Chunk::Data(data) => Ok(Some(data)),
            Chunk::End => Ok(None),
            // Nothing is larger than `usize::MAX`.
            Chunk::TooLarge => Err(io::Error::new(io::ErrorKind::InvalidData, "chunk size")),
        }
    }

    /// As [`read_chunk`](Self::read_chunk), but a chunk that states a size
    /// over `max` is not read: [`Chunk::TooLarge`], and the connection is
    /// left unusable.
    pub(crate) async fn read_chunk_up_to(
        &mut self,
        stall: Duration,
        max: usize,
    ) -> io::Result<Chunk> {
        let line = self.read_line(stall).await?;
        let size_text = line.split(|&b| b == b';').next().unwrap_or_default();
        let size_text = std::str::from_utf8(size_text)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "chunk size"))?
            .trim_matches([' ', '\t']);
        if size_text.is_empty() || size_text.len() > 15 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "chunk size"));
        }
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "chunk size"))?;
        if size == 0 {
            // Trailers are read and dropped.
            while !self.read_line(stall).await?.is_empty() {}
            return Ok(Chunk::End);
        }
        if size > max {
            return Ok(Chunk::TooLarge);
        }
        let data = self.read_body(size, stall).await?;
        if !self.read_line(stall).await?.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "chunk end"));
        }
        Ok(Chunk::Data(data))
    }

    /// Reads exactly `n` body bytes under a stall bound and a whole-body
    /// deadline: each read must make progress within `stall`, and the whole
    /// body must arrive within `total`. This is how the gate reads a pod
    /// request body (it answers either timeout with 408); see
    /// [`read_body_exact`](Self::read_body_exact) for how the body is held.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::TimedOut`] when a read stalls or `total` passes;
    /// [`io::ErrorKind::UnexpectedEof`] when the peer closes first (nobody
    /// is left to read an answer); [`io::ErrorKind::OutOfMemory`] when `n`
    /// bytes cannot be allocated; any other socket error as it came.
    pub async fn read_body_within(
        &mut self,
        n: usize,
        stall: Duration,
        total: Duration,
    ) -> io::Result<Vec<u8>> {
        match tokio::time::timeout(total, self.read_body_exact(n, stall)).await {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "body missed its deadline",
            )),
        }
    }

    /// Reads exactly `n` body bytes into one allocation of `n` bytes; each
    /// read must make progress within `stall`.
    ///
    /// Used for a pod request body, whose length the body budget has
    /// reserved. Unlike the reader for small bodies, the buffer is
    /// allocated once and each read asks only for what is still missing, so
    /// the body never sits in a buffer that grew by doubling (which could
    /// hold up to twice the length, and briefly two copies while it grew),
    /// and bytes the caller sent after the body stay unread on the socket.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::TimedOut`] when a read stalls,
    /// [`io::ErrorKind::UnexpectedEof`] when the peer closes first,
    /// [`io::ErrorKind::OutOfMemory`] when `n` bytes cannot be allocated,
    /// or the socket's own error.
    pub async fn read_body_exact(&mut self, n: usize, stall: Duration) -> io::Result<Vec<u8>> {
        if self.buf.len() >= n {
            let rest = self.buf.split_off(n);
            return Ok(std::mem::replace(&mut self.buf, rest));
        }
        let mut body = Vec::new();
        body.try_reserve_exact(n)
            .map_err(|_| io::Error::new(io::ErrorKind::OutOfMemory, "body allocation"))?;
        body.append(&mut self.buf);
        while body.len() < n {
            let start = body.len();
            body.resize(start + (n - start).min(READ_CHUNK), 0);
            let read = tokio::time::timeout(stall, self.stream.read(&mut body[start..])).await;
            let got = match read {
                Ok(Ok(got)) => got,
                Ok(Err(err)) => return Err(err),
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "read stalled")),
            };
            body.truncate(start + got);
            if got == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "body cut short",
                ));
            }
        }
        Ok(body)
    }

    /// Writes every byte of `data`; each write must make progress within
    /// `stall`, or the write fails with [`io::ErrorKind::TimedOut`].
    ///
    /// This is the only way the gate writes to a connection, so a peer that
    /// stops reading (a caller, or an upstream) cannot hold a task, and the
    /// connection slot it owns, for longer than `stall` per write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::TimedOut`] when a write stalls,
    /// [`io::ErrorKind::WriteZero`] when the peer accepts nothing more, or
    /// the socket's own error.
    pub async fn write_all_within(&mut self, data: &[u8], stall: Duration) -> io::Result<()> {
        let mut rest = data;
        while !rest.is_empty() {
            match tokio::time::timeout(stall, self.stream.write(rest)).await {
                Ok(Ok(0)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "peer accepts no more bytes",
                    ))
                }
                Ok(Ok(n)) => rest = &rest[n..],
                Ok(Err(err)) => return Err(err),
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "write stalled")),
            }
        }
        Ok(())
    }

    /// Flushes and shuts down the write side, then reads and discards what
    /// the peer still sends, for at most `linger` and at most 1 MiB.
    /// Closing a socket with unread input makes the kernel send a reset,
    /// which can destroy a response the peer has not read yet (for example
    /// a 413 or 400 sent before the body it refers to was read). The gate
    /// lingers 500 ms.
    pub async fn shutdown(&mut self, linger: Duration) {
        if self.aborted {
            return;
        }
        let _ = self.stream.flush().await;
        let _ = self.stream.shutdown().await;
        let drain = async {
            let mut chunk = vec![0u8; READ_CHUNK];
            let mut total = 0usize;
            while total < MAX_LINGER_BYTES {
                match self.stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total += n,
                }
            }
        };
        let _ = tokio::time::timeout(linger, drain).await;
    }
}

/// Finds the end of a head (the index of `\r\n\r\n`), refusing a line feed
/// not preceded by a carriage return, or a carriage return not followed by a
/// line feed, as soon as it is seen. `scanned` carries progress between
/// calls.
fn find_head_end(buf: &[u8], scanned: &mut usize) -> Result<Option<usize>, HeadError> {
    let mut i = *scanned;
    while i < buf.len() {
        match buf[i] {
            b'\n' if i == 0 || buf[i - 1] != b'\r' => {
                return Err(HeadError::Grammar(GrammarError::BareLineFeed));
            }
            b'\r' if i + 1 < buf.len() && buf[i + 1] != b'\n' => {
                return Err(HeadError::Grammar(GrammarError::BareLineFeed));
            }
            b'\r' if i + 1 == buf.len() => break,
            _ => {}
        }
        if i >= 3 && &buf[i - 3..=i] == b"\r\n\r\n" {
            *scanned = i + 1;
            return Ok(Some(i - 3));
        }
        i += 1;
    }
    *scanned = i;
    Ok(None)
}

/// A response head received from the pod server or the controller.
///
/// Only [`parse_response_head`] makes one. A caller may remove fields from
/// [`headers`](Self::headers) before relaying it (see
/// [`relay`](crate::wire::relay)).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ResponseHead {
    /// The status code, 100 to 599.
    pub status: u16,
    /// Field names as written by the sender, with their values (no control
    /// character but tab).
    pub headers: Vec<(String, Vec<u8>)>,
}

impl ResponseHead {
    /// Every value of field `name`, compared ASCII case-insensitively.
    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> + 'a {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_slice())
    }
}

/// Whether a connection stays open after the current response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionEnd {
    /// The connection serves another request.
    KeepAlive,
    /// The response carries `Connection: close` and the connection ends.
    Close,
}

/// How an upstream response body is delimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Framing {
    /// No body (`HEAD`, 1xx, 204, 304).
    Empty,
    /// Exactly this many bytes.
    Length(u64),
    /// Chunked transfer coding.
    Chunked,
    /// Until the sender closes the connection.
    Close,
}

/// Parses a response head from upstream. Upstream is more trusted than a
/// caller, but its head is still parsed strictly enough that its framing
/// cannot be read two ways: `None` for anything but an `HTTP/1.1` or
/// `HTTP/1.0` status line with a three-digit code from 100 to 599, a folded
/// line, a malformed field, or a value holding a control character.
pub fn parse_response_head(head: &[u8]) -> Option<ResponseHead> {
    let lines = split_crlf(head)?;
    let (status_line, fields) = lines.split_first()?;
    let rest = status_line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| status_line.strip_prefix(b"HTTP/1.0 "))?;
    let code = rest.get(..3)?;
    if !code.iter().all(u8::is_ascii_digit) || rest.get(3).is_some_and(|&b| b != b' ') {
        return None;
    }
    let status: u16 = std::str::from_utf8(code).ok()?.parse().ok()?;
    if !(100..=599).contains(&status) {
        return None;
    }
    let mut headers = Vec::new();
    for &line in fields {
        if line.first().is_some_and(|&b| b == b' ' || b == b'\t') {
            return None;
        }
        let (name, value) = split_field(line)?;
        if value.iter().any(|&b| b < 0x20 && b != b'\t' || b == 0x7f) {
            return None;
        }
        headers.push((String::from_utf8_lossy(name).into_owned(), value.to_vec()));
    }
    Some(ResponseHead { status, headers })
}

/// Decides how the body of `head` is framed, for a request with method
/// `method`. `None` when the framing is ambiguous or unsupported: both
/// `Content-Length` and `Transfer-Encoding`, more than one
/// `Content-Length`, a malformed length, or a coding other than exactly
/// `chunked`.
pub fn response_framing(head: &ResponseHead, method: &str) -> Option<Framing> {
    let lengths: Vec<&[u8]> = head.values("content-length").collect();
    let codings: Vec<&[u8]> = head.values("transfer-encoding").collect();
    if !codings.is_empty() && !lengths.is_empty() {
        return None;
    }
    if lengths.len() > 1 {
        return None;
    }
    let length = match lengths.first() {
        Some(value) => Some(parse_content_length(std::str::from_utf8(value).ok()?)?),
        None => None,
    };
    if method == "HEAD" || head.status < 200 || head.status == 204 || head.status == 304 {
        return Some(Framing::Empty);
    }
    if !codings.is_empty() {
        let [only] = codings.as_slice() else {
            return None;
        };
        return only
            .eq_ignore_ascii_case(b"chunked")
            .then_some(Framing::Chunked);
    }
    Some(length.map_or(Framing::Close, Framing::Length))
}

/// Header fields never passed from an upstream response to the caller: the
/// hop-by-hop and framing fields (the gate sets its own framing), cookies,
/// every CORS field, and `Service-Worker-Allowed`, which would let a script
/// stored in a pod widen the scope of a service worker on the node's
/// origin. Names are compared ASCII case-insensitively.
pub fn is_dropped_response_field(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "connection"
            | "keep-alive"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "set-cookie"
            | "set-cookie2"
            | "service-worker-allowed"
    ) || lower.starts_with("proxy-")
        || lower.starts_with("access-control-")
}

/// The reason phrase written for a status the gate sends; empty for a
/// status it has no phrase for (the status line is then `HTTP/1.1 <code> `,
/// which is still valid).
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        507 => "Insufficient Storage",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// K06: a write to a peer that never reads ends within the stall
    /// deadline instead of waiting for ever.
    #[tokio::test]
    async fn write_to_a_peer_that_never_reads_times_out() {
        let (ours, _theirs) = tokio::io::duplex(64);
        let mut conn = Conn::new(ours);
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            conn.write_all_within(&[0u8; 4096], Duration::from_millis(200)),
        )
        .await;
        let err = result
            .expect("the write ended by itself")
            .expect_err("nothing was read");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "kind");
    }

    /// The write deadline is a stall deadline: a peer that keeps reading,
    /// however slowly, is not cut off while it makes progress.
    #[tokio::test]
    async fn write_to_a_slow_reader_that_keeps_reading_completes() {
        let (ours, mut theirs) = tokio::io::duplex(64);
        let mut conn = Conn::new(ours);
        let reader = tokio::spawn(async move {
            let mut got = 0usize;
            let mut chunk = [0u8; 64];
            while got < 1024 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                got += theirs.read(&mut chunk).await.expect("read");
            }
            got
        });
        conn.write_all_within(&[1u8; 1024], Duration::from_millis(200))
            .await
            .expect("each write made progress");
        assert_eq!(reader.await.expect("reader"), 1024, "all read");
    }

    /// A pod body is read into one allocation of exactly its length, and
    /// bytes after it are left for the next read.
    #[tokio::test]
    async fn exact_body_read_allocates_once_and_stops_at_the_length() {
        let (ours, mut theirs) = tokio::io::duplex(1 << 20);
        let mut conn = Conn::new(ours);
        let n = 300 * 1024;
        let mut sent = vec![7u8; n];
        sent.extend_from_slice(b"NEXT");
        theirs.write_all(&sent).await.expect("write");
        let body = conn
            .read_body_exact(n, Duration::from_secs(1))
            .await
            .expect("body");
        assert_eq!(body.len(), n, "length");
        assert_eq!(body.capacity(), n, "one allocation of the length");
        assert!(body.iter().all(|&b| b == 7), "content");
        let next = conn
            .read_some(16, Duration::from_secs(1))
            .await
            .expect("next");
        assert_eq!(next, b"NEXT", "the rest is left");
    }

    fn parse(text: &str) -> Result<RequestHead, GrammarError> {
        let head = text.strip_suffix("\r\n\r\n").expect("test heads end blank");
        parse_request_head(head.as_bytes())
    }

    #[test]
    fn accepts_a_plain_request() {
        let head = parse("GET /pods/x/?a=1 HTTP/1.1\r\nHost: h\r\nAccept: */*\r\n\r\n")
            .expect("valid head");
        assert_eq!(head.method, "GET", "method");
        assert_eq!(head.path(), "/pods/x/", "path");
        assert_eq!(head.query(), Some("a=1"), "query");
        assert_eq!(head.get("accept"), Some("*/*"), "accept");
        assert!(!head.close, "keep-alive by default");
    }

    #[test]
    fn grammar_refusals() {
        let cases = [
            (
                "GET http://h/pods/ HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::TargetForm,
            ),
            (
                "OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::TargetForm,
            ),
            (
                "CONNECT h:443 HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::TargetForm,
            ),
            ("GET / HTTP/1.0\r\nHost: h\r\n\r\n", GrammarError::Version),
            (
                "GET  / HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::RequestLine,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n",
                GrammarError::Duplicate,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nAuthorization: a\r\nauthorization: b\r\n\r\n",
                GrammarError::Duplicate,
            ),
            (
                "PUT / HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
                GrammarError::Duplicate,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nContent-Type: a\r\nContent-Type: a\r\n\r\n",
                GrammarError::Duplicate,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nOrigin: a\r\nOrigin: a\r\n\r\n",
                GrammarError::Duplicate,
            ),
            (
                "PUT / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
                GrammarError::TransferEncoding,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nConnection: Authorization\r\n\r\n",
                GrammarError::Connection,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nUpgrade: websocket\r\n\r\n",
                GrammarError::UpgradeOrExpect,
            ),
            (
                "PUT / HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n",
                GrammarError::UpgradeOrExpect,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\n X: folded\r\n\r\n",
                GrammarError::Folded,
            ),
            (
                "GET / HTTP/1.1\r\nHost : h\r\n\r\n",
                GrammarError::HeaderField,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nX: a\x01b\r\n\r\n",
                GrammarError::HeaderField,
            ),
            ("GET / HTTP/1.1\r\n\r\n", GrammarError::MissingHost),
            (
                "PUT / HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::PutWithoutLength,
            ),
            (
                "PUT / HTTP/1.1\r\nHost: h\r\nContent-Length: +1\r\n\r\n",
                GrammarError::ContentLength,
            ),
            (
                "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 3\r\n\r\n",
                GrammarError::UnexpectedBody,
            ),
            (
                "GET /?a=<b> HTTP/1.1\r\nHost: h\r\n\r\n",
                GrammarError::Query,
            ),
            (
                "GET / HTTP/1.1\nHost: h\r\n\r\n",
                GrammarError::BareLineFeed,
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(parse(text).map(|_| ()), Err(expected), "{text:?}");
        }
    }

    #[test]
    fn connection_close_and_keep_alive() {
        let head = parse("GET / HTTP/1.1\r\nHost: h\r\nConnection: keep-alive, Close\r\n\r\n")
            .expect("valid");
        assert!(head.close, "close token seen");
    }

    #[test]
    fn head_end_refuses_bare_line_feeds_early() {
        let mut scanned = 0;
        assert!(
            matches!(
                find_head_end(b"GET / HTTP/1.1\nHo", &mut scanned),
                Err(HeadError::Grammar(GrammarError::BareLineFeed))
            ),
            "bare LF"
        );
        let mut scanned = 0;
        assert!(
            matches!(
                find_head_end(b"GET / HTTP/1.1\rX", &mut scanned),
                Err(HeadError::Grammar(GrammarError::BareLineFeed))
            ),
            "bare CR"
        );
        let mut scanned = 0;
        let buf = b"GET / HTTP/1.1\r\nHost: h\r\n\r\nrest";
        assert_eq!(
            find_head_end(buf, &mut scanned).ok().flatten(),
            Some(23),
            "end found at the blank line"
        );
    }

    #[test]
    fn response_framing_rules() {
        let head = |text: &str| parse_response_head(text.as_bytes()).expect("valid response");
        assert_eq!(
            response_framing(&head("HTTP/1.1 200 OK\r\nContent-Length: 5"), "GET"),
            Some(Framing::Length(5)),
            "length"
        );
        assert_eq!(
            response_framing(
                &head("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"),
                "GET"
            ),
            Some(Framing::Chunked),
            "chunked"
        );
        assert_eq!(
            response_framing(
                &head("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5"),
                "GET"
            ),
            None,
            "both is ambiguous"
        );
        assert_eq!(
            response_framing(&head("HTTP/1.1 200 OK\r\nContent-Length: 5"), "HEAD"),
            Some(Framing::Empty),
            "head has no body"
        );
        assert_eq!(
            response_framing(&head("HTTP/1.1 204 No Content"), "DELETE"),
            Some(Framing::Empty),
            "204"
        );
        assert_eq!(
            response_framing(&head("HTTP/1.1 200 OK"), "GET"),
            Some(Framing::Close),
            "close-delimited"
        );
        assert!(parse_response_head(b"HTTP/2 200 OK").is_none(), "version");
    }

    #[test]
    fn dropped_response_fields() {
        for name in [
            "Set-Cookie",
            "access-control-allow-origin",
            "Access-Control-Expose-Headers",
            "Connection",
            "Transfer-Encoding",
            "Proxy-Authenticate",
            "Keep-Alive",
            "Service-Worker-Allowed",
            "service-worker-allowed",
        ] {
            assert!(is_dropped_response_field(name), "{name} dropped");
        }
        for name in [
            "Content-Type",
            "ETag",
            "WWW-Authenticate",
            "Link",
            "Location",
        ] {
            assert!(!is_dropped_response_field(name), "{name} kept");
        }
    }

    #[test]
    fn session_stream_websocket_upgrade_rules() {
        let valid = parse(
            "GET /api/v1/sessions/stream HTTP/1.1\r\n\
             Host: h\r\n\
             Connection: Upgrade\r\n\
             Upgrade: websocket\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n",
        )
        .expect("websocket upgrade on session stream is valid");
        assert!(valid.close, "upgrade marks connection non-reusable");

        assert_eq!(
            parse(
                "GET /api/v1/sessions/stream HTTP/1.1\r\n\
                 Host: h\r\n\
                 Connection: Upgrade\r\n\
                 Upgrade: h2c\r\n\r\n",
            )
            .map(|_| ()),
            Err(GrammarError::UpgradeOrExpect),
            "non-websocket upgrade is refused"
        );
        assert_eq!(
            parse(
                "POST /api/v1/sessions/stream HTTP/1.1\r\n\
                 Host: h\r\n\
                 Connection: Upgrade\r\n\
                 Upgrade: websocket\r\n\r\n",
            )
            .map(|_| ()),
            Err(GrammarError::UpgradeOrExpect),
            "non-GET upgrade is refused"
        );
        assert_eq!(
            parse(
                "GET /api/v1/member/me HTTP/1.1\r\n\
                 Host: h\r\n\
                 Connection: Upgrade\r\n\
                 Upgrade: websocket\r\n\r\n",
            )
            .map(|_| ()),
            Err(GrammarError::UpgradeOrExpect),
            "upgrade on other routes is refused"
        );
    }
}
