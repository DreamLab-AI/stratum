//! Requests the gate builds and sends: to the pod server over TCP and to the
//! controller's tenant socket over a Unix socket. One attempt each, never
//! retried, one connection per request.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, UnixStream};
use tokio::time::Instant;

use crate::http::{
    is_dropped_response_field, parse_response_head, reason, response_framing, Chunk, Conn,
    ConnectionEnd, Framing, HeadError, ResponseHead, MAX_UPSTREAM_HEAD_BYTES,
};
use crate::len_u64;

/// A byte stream to upstream.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Where a request goes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Target {
    /// `host:port` over plain TCP.
    Tcp(String),
    /// A Unix socket path.
    Unix(PathBuf),
}

/// Why an exchange failed. Nothing is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpstreamError {
    /// The connection could not be made.
    Connect,
    /// No complete response head arrived in time.
    Timeout,
    /// The response head was malformed or its framing ambiguous.
    Protocol,
    /// The connection failed while sending or receiving.
    Io,
}

/// A request built from parsed parts: nothing in it is copied from the
/// bytes a caller sent, only from what the caller's request was parsed
/// into.
///
/// It is written as the request line `<method> <target> HTTP/1.1`, then
/// `Host: <host>`, then `headers` in order, then `Connection: close`, then
/// the body. Every value must already be free of CR and LF; the parsers in
/// [`wire`](crate::wire) only yield such values.
#[derive(Debug)]
pub struct Outgoing {
    /// The method, such as `GET` or `PUT`.
    pub method: String,
    /// Path and optional `?query`.
    pub target: String,
    /// Header fields, already filtered to the forwarded set, `Content-Length`
    /// included when there is a body. `Host` and `Connection` are added
    /// when the request is written.
    pub headers: Vec<(&'static str, String)>,
    /// The `Host` value: the canonical origin's authority, or the
    /// upstream's own name.
    pub host: String,
    /// The body, held whole; written straight after the head without being
    /// copied.
    pub body: Vec<u8>,
}

impl Outgoing {
    /// The request line and header section, through the blank line. The
    /// body is not copied in: [`exchange`] writes it from `body` directly
    /// after the head, so an upload is held once, which is what the body
    /// budget counts.
    fn encode_head(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(self.method.as_bytes());
        out.push(b' ');
        out.extend_from_slice(self.target.as_bytes());
        out.extend_from_slice(b" HTTP/1.1\r\nHost: ");
        out.extend_from_slice(self.host.as_bytes());
        out.extend_from_slice(b"\r\n");
        for (name, value) in &self.headers {
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"Connection: close\r\n\r\n");
        out
    }
}

/// A response head received, with the connection to read its body from.
///
/// Only [`exchange`] makes one. Pass it to [`relay`] to write it to a
/// caller, or to [`read_limited`] to read its body into memory.
pub struct Answer {
    /// The final (non-1xx) response head. Fields may be removed from it
    /// before [`relay`]; its framing was fixed when it was read.
    pub head: ResponseHead,
    /// How the body is delimited, from the head and the request's method.
    pub framing: Framing,
    conn: Conn<Box<dyn Io>>,
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answer")
            .field("head", &self.head)
            .field("framing", &self.framing)
            .finish_non_exhaustive()
    }
}

async fn connect(target: &Target) -> io::Result<Box<dyn Io>> {
    Ok(match target {
        Target::Tcp(addr) => {
            let stream = TcpStream::connect(addr.as_str()).await?;
            let _ = stream.set_nodelay(true);
            Box::new(stream)
        }
        Target::Unix(path) => Box::new(UnixStream::connect(path).await?),
    })
}

/// Sends `request` once and reads the response head, all within `timeout`.
/// Informational (1xx) heads are skipped; a 101 is refused. One new
/// connection per request, never reused and never retried.
///
/// # Errors
///
/// [`UpstreamError::Connect`] when the connection cannot be made,
/// [`UpstreamError::Timeout`] when `timeout` passes before a complete head,
/// [`UpstreamError::Protocol`] for a malformed head, a 101 or ambiguous
/// framing, [`UpstreamError::Io`] when the connection fails.
pub async fn exchange(
    target: &Target,
    request: &Outgoing,
    timeout: Duration,
) -> Result<Answer, UpstreamError> {
    let deadline = Instant::now() + timeout;
    let stream = match tokio::time::timeout_at(deadline, connect(target)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) => return Err(UpstreamError::Connect),
        Err(_) => return Err(UpstreamError::Timeout),
    };
    let mut conn = Conn::new(stream);
    // Head and body are two writes, so the body is never copied to send it.
    // The overall deadline bounds both; the per-write stall is the same.
    let send = async {
        conn.write_all_within(&request.encode_head(), timeout)
            .await?;
        conn.write_all_within(&request.body, timeout).await
    };
    match tokio::time::timeout_at(deadline, send).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return Err(UpstreamError::Io),
        Err(_) => return Err(UpstreamError::Timeout),
    }
    loop {
        let raw = match conn.read_head(MAX_UPSTREAM_HEAD_BYTES, deadline).await {
            Ok(raw) => raw,
            Err(HeadError::TimedOut) => return Err(UpstreamError::Timeout),
            Err(HeadError::Grammar(_)) => return Err(UpstreamError::Protocol),
            Err(HeadError::Closed | HeadError::Io) => return Err(UpstreamError::Io),
        };
        let head = parse_response_head(&raw).ok_or(UpstreamError::Protocol)?;
        if head.status == 101 {
            return Err(UpstreamError::Protocol);
        }
        if head.status < 200 {
            continue;
        }
        let framing = response_framing(&head, &request.method).ok_or(UpstreamError::Protocol)?;
        return Ok(Answer {
            head,
            framing,
            conn,
        });
    }
}

/// Why relaying a response body stopped early. Either way the caller's
/// connection is closed, since its framing is broken.
#[derive(Debug)]
#[non_exhaustive]
pub enum RelayError {
    /// Reading the response from upstream failed or stalled.
    Upstream,
    /// Writing to the caller failed, or made no progress within the
    /// caller's stall deadline.
    Caller,
}

/// The caller-side head for `answer`: status, the end-to-end fields that
/// are not dropped, then `extra` (fields the gate sets itself, which no
/// filter removes), then the gate's own framing.
fn caller_head(answer: &Answer, end: ConnectionEnd, extra: &[(&str, String)]) -> Vec<u8> {
    let status = answer.head.status;
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status)).into_bytes();
    let mut original_length = None;
    for (name, value) in &answer.head.headers {
        if name.eq_ignore_ascii_case("content-length") {
            original_length = Some(value.as_slice());
        }
        if is_dropped_response_field(name) {
            continue;
        }
        head.extend_from_slice(name.as_bytes());
        head.extend_from_slice(b": ");
        head.extend_from_slice(value);
        head.extend_from_slice(b"\r\n");
    }
    for (name, value) in extra {
        head.extend_from_slice(name.as_bytes());
        head.extend_from_slice(b": ");
        head.extend_from_slice(value.as_bytes());
        head.extend_from_slice(b"\r\n");
    }
    match answer.framing {
        Framing::Length(n) => head.extend_from_slice(format!("Content-Length: {n}\r\n").as_bytes()),
        Framing::Chunked | Framing::Close => {
            head.extend_from_slice(b"Transfer-Encoding: chunked\r\n");
        }
        Framing::Empty => {
            // A HEAD answer (or a 304) may state the length a GET would have.
            if let Some(value) = original_length.filter(|_| status != 204) {
                head.extend_from_slice(b"Content-Length: ");
                head.extend_from_slice(value);
                head.extend_from_slice(b"\r\n");
            }
        }
    }
    if end == ConnectionEnd::Close {
        head.extend_from_slice(b"Connection: close\r\n");
    }
    head.extend_from_slice(b"\r\n");
    head
}

/// Reads the next piece of a chunked or close-delimited body; `None` at its
/// end.
async fn next_piece(answer: &mut Answer, stall: Duration) -> io::Result<Option<Vec<u8>>> {
    if answer.framing == Framing::Chunked {
        answer.conn.read_chunk(stall).await
    } else {
        let data = answer.conn.read_some(64 * 1024, stall).await?;
        Ok((!data.is_empty()).then_some(data))
    }
}

/// Writes `answer` to the caller: a head, then the body, re-framed. Returns
/// the bytes written, also on failure.
///
/// The head is the status with the gate's reason phrase, then every field
/// of `answer.head` that [`is_dropped_response_field`] does not drop, in
/// order, then framing the gate generates itself (`Content-Length` for a
/// body of known length, chunked otherwise; for a body-less answer the
/// upstream's `Content-Length` is kept unless the status is 204), then
/// `Connection: close` when `end` is [`ConnectionEnd::Close`]. A relay that
/// must pass fewer fields removes the others from `answer.head.headers`
/// first.
///
/// `stall` bounds each read from upstream; `caller_stall` bounds each write
/// to the caller, so a caller that stops reading ends the relay (as
/// [`RelayError::Caller`]) instead of holding its connection slot.
///
/// # Errors
///
/// [`RelayError`] with the bytes written so far, when upstream or the
/// caller fails or stalls; the caller's connection must then be closed.
pub async fn relay<S: AsyncRead + AsyncWrite + Unpin>(
    answer: Answer,
    caller: &mut Conn<S>,
    end: ConnectionEnd,
    stall: Duration,
    caller_stall: Duration,
) -> Result<u64, (RelayError, u64)> {
    relay_with(answer, caller, end, stall, caller_stall, &[]).await
}

/// [`relay`], with `extra` fields written after the relayed ones and before
/// the framing. The gate's CORS fields travel this way: [`relay`] drops
/// every `Access-Control-*` field an upstream sends, and these are the
/// gate's own.
pub(crate) async fn relay_with<S: AsyncRead + AsyncWrite + Unpin>(
    mut answer: Answer,
    caller: &mut Conn<S>,
    end: ConnectionEnd,
    stall: Duration,
    caller_stall: Duration,
    extra: &[(&str, String)],
) -> Result<u64, (RelayError, u64)> {
    let head = caller_head(&answer, end, extra);
    let mut written: u64 = 0;
    caller
        .write_all_within(&head, caller_stall)
        .await
        .map_err(|_| (RelayError::Caller, written))?;
    written += len_u64(head.len());
    match answer.framing {
        Framing::Empty => {}
        Framing::Length(total) => {
            let mut left = total;
            while left > 0 {
                let max = usize::try_from(left.min(64 * 1024)).unwrap_or(64 * 1024);
                let data = answer
                    .conn
                    .read_some(max, stall)
                    .await
                    .map_err(|_| (RelayError::Upstream, written))?;
                if data.is_empty() {
                    return Err((RelayError::Upstream, written));
                }
                caller
                    .write_all_within(&data, caller_stall)
                    .await
                    .map_err(|_| (RelayError::Caller, written))?;
                left -= len_u64(data.len());
                written += len_u64(data.len());
            }
        }
        Framing::Chunked | Framing::Close => {
            while let Some(data) = next_piece(&mut answer, stall)
                .await
                .map_err(|_| (RelayError::Upstream, written))?
            {
                let mut framed = format!("{:x}\r\n", data.len()).into_bytes();
                framed.extend_from_slice(&data);
                framed.extend_from_slice(b"\r\n");
                caller
                    .write_all_within(&framed, caller_stall)
                    .await
                    .map_err(|_| (RelayError::Caller, written))?;
                written += len_u64(framed.len());
            }
            caller
                .write_all_within(b"0\r\n\r\n", caller_stall)
                .await
                .map_err(|_| (RelayError::Caller, written))?;
            written += 5;
        }
    }
    Ok(written)
}

/// Reads a whole response body into memory, up to `limit` bytes; used for
/// the directory answer. A longer body is [`UpstreamError::Protocol`].
pub(crate) async fn read_whole(
    answer: Answer,
    limit: usize,
    stall: Duration,
) -> Result<(u16, Vec<u8>), UpstreamError> {
    let status = answer.head.status;
    match read_limited(answer, limit, stall).await? {
        Some(body) => Ok((status, body)),
        None => Err(UpstreamError::Protocol),
    }
}

/// Reads a whole response body into memory if it is at most `limit`
/// bytes. `Ok(None)` when it is longer: a stated length over the limit is
/// refused before anything is read, and a chunked or close-delimited body
/// is read no further than one piece past it. A body cut short or stalled
/// is [`UpstreamError::Io`].
///
/// # Errors
///
/// [`UpstreamError::Io`] when the body is cut short, stalls for `stall`, or
/// its chunked framing is malformed.
pub async fn read_limited(
    mut answer: Answer,
    limit: usize,
    stall: Duration,
) -> Result<Option<Vec<u8>>, UpstreamError> {
    let mut body = Vec::new();
    match answer.framing {
        Framing::Empty => {}
        Framing::Length(n) => {
            let Some(n) = usize::try_from(n).ok().filter(|&n| n <= limit) else {
                return Ok(None);
            };
            body = answer
                .conn
                .read_body(n, stall)
                .await
                .map_err(|_| UpstreamError::Io)?;
        }
        Framing::Chunked => loop {
            // A chunk may state any size; never read one past the limit.
            let room = limit - body.len();
            match answer.conn.read_chunk_up_to(stall, room).await {
                Ok(Chunk::Data(data)) => body.extend_from_slice(&data),
                Ok(Chunk::End) => break,
                Ok(Chunk::TooLarge) => return Ok(None),
                Err(_) => return Err(UpstreamError::Io),
            }
        },
        Framing::Close => loop {
            let room = limit - body.len();
            let data = answer
                .conn
                .read_some(room.saturating_add(1).min(64 * 1024), stall)
                .await
                .map_err(|_| UpstreamError::Io)?;
            if data.is_empty() {
                break;
            }
            body.extend_from_slice(&data);
            if body.len() > limit {
                return Ok(None);
            }
        },
    }
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// K07: the bytes built for the head do not hold the body, so an upload
    /// is held once (in the request) and not copied again to send it.
    #[test]
    fn head_is_built_without_a_copy_of_the_body() {
        let request = Outgoing {
            method: "PUT".to_owned(),
            target: "/pods/x/y".to_owned(),
            headers: vec![("Content-Length", "1048576".to_owned())],
            host: "stratum.test".to_owned(),
            body: vec![b'a'; 1024 * 1024],
        };
        let head = request.encode_head();
        assert!(
            head.capacity() < 4096,
            "head holds {} bytes",
            head.capacity()
        );
        assert!(
            head.ends_with(b"Connection: close\r\n\r\n"),
            "the head only"
        );
    }
}
