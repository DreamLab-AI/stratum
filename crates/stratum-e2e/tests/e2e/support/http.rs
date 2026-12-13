//! Raw HTTP/1.1 on a socket, and requests signed outside the client.
//!
//! Requests are written byte for byte, so the gate's grammar refusals can be
//! exercised, and signed with `stratum-node-core` so the scenarios can sign
//! many requests at a chosen second, with or without a nonce.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use base64::Engine as _;
use stratum_node_core::{
    ExpectedRequest, NostrSecretKey, Sha256Digest, UnixTime, UnsignedEvent, HTTP_AUTH_KIND,
};

/// A parsed response.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Response {
    /// The first value of header `name`, compared case-insensitively.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body as text, for messages.
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `error.code` of an error envelope, if the body is one.
    pub(crate) fn code(&self) -> Option<String> {
        let value: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        value["error"]["code"].as_str().map(str::to_owned)
    }
}

/// The one path every signed pod write in the suite takes that can follow a
/// gate start. Sends a request as a correct client does to a gate that has
/// only just started: a pod write answered 503 with `Stratum-Hold: start` (the start hold) is
/// signed afresh by `send` after the answer's `Retry-After`, bounded to ten
/// seconds a wait, until the hold has ended. Any other answer, including a
/// 503 for a pause, is returned as it is.
pub(crate) fn through_start_hold(mut send: impl FnMut() -> Response) -> Response {
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        let response = send();
        if response.status != 503 || response.header("stratum-hold") != Some("start") {
            return response;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the gate's start hold did not end within 90 s"
        );
        let wait = response
            .header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1)
            .clamp(1, 10);
        std::thread::sleep(Duration::from_secs(wait));
    }
}

/// Writes `request` to `addr` and reads one response. A response the
/// server closes without sending gives `None`.
pub(crate) fn try_exchange(addr: SocketAddr, request: &[u8]) -> Option<Response> {
    let mut stream = TcpStream::connect(addr).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    stream.write_all(request).ok()?;
    read_response(&mut stream, Vec::new())
}

/// Reads one response from `stream`, after the `already` bytes received.
pub(crate) fn read_response(stream: &mut TcpStream, already: Vec<u8>) -> Option<Response> {
    let mut received = already;
    let mut buf = [0u8; 16 * 1024];
    loop {
        if let Some(response) = parse(&received) {
            return Some(response);
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return parse_at_eof(&received),
            Ok(n) => received.extend_from_slice(&buf[..n]),
        }
    }
}

/// Where the head of `request` ends.
pub(crate) fn head_len(request: &[u8]) -> usize {
    head_end(request).expect("a complete head")
}

/// As [`try_exchange`], panicking when no response arrives.
pub(crate) fn exchange(addr: SocketAddr, request: &[u8]) -> Response {
    try_exchange(addr, request).unwrap_or_else(|| {
        panic!(
            "no response from {addr} to {:?}",
            String::from_utf8_lossy(&request[..request.len().min(200)])
        )
    })
}

fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
}

fn parse_head(head: &[u8]) -> (u16, Vec<(String, String)>) {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("status line {status_line:?}"));
    let headers = lines
        .filter(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    (status, headers)
}

/// A complete response framed by `Content-Length`, if `bytes` holds one.
fn parse(bytes: &[u8]) -> Option<Response> {
    let end = head_end(bytes)?;
    let (status, headers) = parse_head(&bytes[..end]);
    let length: usize = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))?
        .1
        .parse()
        .ok()?;
    (bytes.len() >= end + length).then(|| Response {
        status,
        headers,
        body: bytes[end..end + length].to_vec(),
    })
}

/// A response delimited by the end of the stream.
fn parse_at_eof(bytes: &[u8]) -> Option<Response> {
    let end = head_end(bytes)?;
    let (status, headers) = parse_head(&bytes[..end]);
    Some(Response {
        status,
        headers,
        body: bytes[end..].to_vec(),
    })
}

/// Builds a request with `Host`, the given headers, `Content-Length` when
/// there is a body, and `Connection: close`.
pub(crate) fn request(
    method: &str,
    target: &str,
    host: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Vec<u8> {
    let mut out = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\n");
    for (key, value) in headers {
        let _ = write!(out, "{key}: {value}\r\n");
    }
    if let Some(body) = body {
        let _ = write!(out, "Content-Length: {}\r\n", body.len());
    }
    out.push_str("Connection: close\r\n\r\n");
    let mut bytes = out.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

/// The `Authorization` value `NostrSecretKey::sign_request` gives, the
/// path the client takes.
pub(crate) fn sign(
    key: &NostrSecretKey,
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    created_at: u64,
) -> String {
    let mut aux = [0u8; 32];
    getrandom::fill(&mut aux).expect("aux randomness");
    key.sign_request(
        &ExpectedRequest::new(method, url, body),
        UnixTime::from_secs(created_at),
        &aux,
    )
    .expect("sign")
}

/// The same event as [`sign`] with extra tags after `u`, `method` and
/// `payload`.
pub(crate) fn sign_with_tags(
    key: &NostrSecretKey,
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    created_at: u64,
    extra: &[[&str; 2]],
) -> String {
    let mut event = UnsignedEvent::new(HTTP_AUTH_KIND, UnixTime::from_secs(created_at))
        .with_tag(["u", url])
        .with_tag(["method", method]);
    if let Some(body) = body {
        event = event.with_tag(["payload".to_owned(), Sha256Digest::of(body).to_hex()]);
    }
    for tag in extra {
        event = event.with_tag(*tag);
    }
    let mut aux = [0u8; 32];
    getrandom::fill(&mut aux).expect("aux randomness");
    let signed = key.sign_event(&event, &aux).expect("sign");
    format!(
        "Nostr {}",
        base64::engine::general_purpose::STANDARD.encode(signed.to_json())
    )
}

/// The event ID inside an `Authorization` value.
pub(crate) fn event_id(authorization: &str) -> String {
    let token = authorization.strip_prefix("Nostr ").expect("Nostr scheme");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .expect("base64");
    let value: serde_json::Value = serde_json::from_slice(&json).expect("event JSON");
    value["id"].as_str().expect("id").to_owned()
}
