//! `stratum attach`: interactive terminal attachment to a member's persistent
//! workspace worker (`tmux` inside a hardened `workspace/1` container) over the
//! gate's WebSocket stream (`POST /api/v1/sessions/attach` followed by
//! `GET /api/v1/sessions/stream`), on the loopback transport or inside TLS
//! to the public origin.

use std::io::{self, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

use base64::Engine as _;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::termios::{isatty, tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
use stratum_node_core::{
    clamp_term_size, is_valid_session_name, ws, AttachControl, AttachRequest, AttachTicketResponse,
    ATTACH_TICKET_HEADER, DEFAULT_SESSION_NAME, DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS,
    MAX_WS_PAYLOAD_BYTES,
};

use crate::client::MAX_RESPONSE_BYTES;
use crate::error::CliError;
use crate::exit;
use crate::gate::{error_from, GateClient, Head, Request, Route, JSON};
use crate::origin::{GateTarget, GateTransport};
use crate::redact;
use crate::session::{to_body, Session};
use crate::tls::{self, TlsStream};
use crate::url::LoopbackUrl;

const ATTACH_PATH: &str = "/api/v1/sessions/attach";
const STREAM_PATH: &str = "/api/v1/sessions/stream";
const USER_AGENT: &str = concat!("stratum/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HANDSHAKE_HEAD: usize = 16 * 1024;
const MAX_ERROR_BODY: usize = 64 * 1024;
const MAX_WS_IN_BUF: usize = MAX_WS_PAYLOAD_BYTES * 2;
const POLL_INTERVAL_NS: i64 = 100_000_000; // 100 ms

/// Options for [`Session::attach`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachOptions {
    /// Private `tmux` session name inside the workspace worker (default `"main"`).
    pub session: String,
    /// Initial terminal columns; detected from the terminal when `None`.
    pub cols: Option<u16>,
    /// Initial terminal rows; detected from the terminal when `None`.
    pub rows: Option<u16>,
}

impl Default for AttachOptions {
    fn default() -> Self {
        Self {
            session: DEFAULT_SESSION_NAME.to_owned(),
            cols: None,
            rows: None,
        }
    }
}

/// Restores the terminal's saved `Termios` settings when dropped.
struct RawTerminalGuard {
    saved: Termios,
}

impl RawTerminalGuard {
    fn enter() -> io::Result<Self> {
        let stdin = io::stdin();
        let saved = tcgetattr(&stdin)?;
        let mut raw = saved.clone();
        raw.make_raw();
        tcsetattr(&stdin, OptionalActions::Now, &raw)?;
        Ok(Self { saved })
    }
}

impl Drop for RawTerminalGuard {
    fn drop(&mut self) {
        let stdin = io::stdin();
        let _ = tcsetattr(&stdin, OptionalActions::Now, &self.saved);
    }
}

fn current_winsize() -> Option<(u16, u16)> {
    let ws = tcgetwinsize(io::stdin()).ok()?;
    Some(clamp_term_size(ws.ws_col, ws.ws_row))
}

/// The session stream's connection: the socket itself on the loopback
/// transport, or a TLS session over it.
///
/// Reads and writes go through TLS when there is one; readiness and the
/// blocking mode are always those of the socket underneath.
enum Wire {
    Plain(TcpStream),
    Tls(Box<TlsStream>),
}

impl Wire {
    /// Returns the socket, for `poll` and for socket options.
    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(socket) => socket,
            Self::Tls(stream) => stream.get_ref(),
        }
    }
}

impl io::Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl io::Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    /// On TLS, sends the records a write left buffered; `WouldBlock` when
    /// the socket cannot take them yet.
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(socket) => socket.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

fn connect_addr(connect: &LoopbackUrl) -> Result<SocketAddr, CliError> {
    let host = connect.connect_host();
    let port = connect.port();
    let ip: IpAddr = if let Some(v6) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        IpAddr::V6(
            v6.parse::<Ipv6Addr>()
                .map_err(|_| CliError::Local(format!("invalid connect address: {host}")))?,
        )
    } else {
        IpAddr::V4(
            host.parse::<Ipv4Addr>()
                .map_err(|_| CliError::Local(format!("invalid connect address: {host}")))?,
        )
    };
    Ok(SocketAddr::new(ip, port))
}

fn random_ws_key() -> Result<String, CliError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| CliError::Local(format!("random source failed: {err}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn random_mask() -> Result<[u8; 4], CliError> {
    let mut mask = [0u8; 4];
    getrandom::fill(&mut mask)
        .map_err(|err| CliError::Local(format!("random source failed: {err}")))?;
    Ok(mask)
}

/// Waits until the socket can be written, at most ten seconds.
fn wait_writable(stream: &Wire) -> io::Result<()> {
    let timeout = Timespec {
        tv_sec: 10,
        tv_nsec: 0,
    };
    let mut fds = [PollFd::new(stream.socket(), PollFlags::OUT)];
    let ready = poll(&mut fds, Some(&timeout))
        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))?;
    if ready == 0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "write to gate timed out",
        ));
    }
    Ok(())
}

/// Writes all of `data` and sees it onto the socket, whether the socket is
/// blocking or not. Over TLS a write can leave records buffered, so the
/// flush is part of the write: nothing lingers until the next read.
fn write_all_nb(stream: &mut Wire, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "connection closed while writing",
                ));
            }
            Ok(n) => data = &data[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => wait_writable(stream)?,
            Err(err) => return Err(err),
        }
    }
    loop {
        match stream.flush() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => wait_writable(stream)?,
            Err(err) => return Err(err),
        }
    }
}

fn unreachable(target: &GateTarget, message: String) -> CliError {
    CliError::Unreachable {
        url: target.dialled_url(STREAM_PATH),
        message,
    }
}

fn send_masked_frame(
    target: &GateTarget,
    stream: &mut Wire,
    opcode: ws::Opcode,
    payload: &[u8],
) -> Result<(), CliError> {
    let mask = random_mask()?;
    let frame = ws::encode_frame(opcode, payload, Some(mask));
    write_all_nb(stream, &frame)
        .map_err(|err| unreachable(target, format!("session stream write failed: {err}")))
}

struct HandshakeHead {
    head: Head,
    upgrade: Option<String>,
    accept: Option<String>,
    content_length: Option<usize>,
}

fn parse_handshake_head(raw: &[u8]) -> Result<HandshakeHead, CliError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| CliError::Protocol("gate handshake response is not valid UTF-8".to_owned()))?;
    let mut lines = text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| CliError::Protocol("gate handshake response is empty".to_owned()))?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    if version != "HTTP/1.1" {
        return Err(CliError::Protocol(format!(
            "unexpected HTTP version in handshake: {version}"
        )));
    }
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| CliError::Protocol("missing HTTP status in handshake".to_owned()))?;
    let mut head = Head {
        status,
        ..Head::default()
    };
    let mut upgrade = None;
    let mut accept = None;
    let mut content_length = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-type") {
                head.content_type = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("retry-after") {
                head.retry_after = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("upgrade") {
                upgrade = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
                accept = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse::<usize>().ok();
            }
        }
    }
    Ok(HandshakeHead {
        head,
        upgrade,
        accept,
        content_length,
    })
}

/// Connects to the gate's `GET /api/v1/sessions/stream` and performs the
/// RFC 6455 WebSocket upgrade handshake, returning the stream and any bytes
/// already read past the response head.
fn open_stream(target: &GateTarget, auth: &str, ticket: &str) -> Result<(Wire, Vec<u8>), CliError> {
    let mut stream = match target.transport() {
        GateTransport::Loopback(connect) => {
            let addr = connect_addr(connect)?;
            let socket = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|err| {
                unreachable(target, format!("could not reach gate at {addr}: {err}"))
            })?;
            let _ = socket.set_nodelay(true);
            let _ = socket.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
            let _ = socket.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
            Wire::Plain(socket)
        }
        // The same TLS rules as every other request to the origin; the
        // handshake offers HTTP/1.1 alone, which the upgrade needs.
        GateTransport::Tls(options) => Wire::Tls(Box::new(tls::connect(
            target.origin(),
            options,
            CONNECT_TIMEOUT,
            HANDSHAKE_TIMEOUT,
        )?)),
    };

    let ws_key = random_ws_key()?;
    let request = format!(
        "GET {STREAM_PATH} HTTP/1.1\r\n\
         Host: {}\r\n\
         User-Agent: {USER_AGENT}\r\n\
         Authorization: {auth}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {ws_key}\r\n\
         {ATTACH_TICKET_HEADER}: {ticket}\r\n\r\n",
        target.origin().authority(),
    );
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|err| unreachable(target, format!("could not send stream upgrade: {err}")))?;

    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_HANDSHAKE_HEAD {
            return Err(CliError::Protocol(
                "gate handshake response exceeded size limit".to_owned(),
            ));
        }
        let n = stream
            .read(&mut tmp)
            .map_err(|err| unreachable(target, format!("reading stream handshake: {err}")))?;
        if n == 0 {
            return Err(CliError::Protocol(
                "gate closed connection during stream handshake".to_owned(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let HandshakeHead {
        head,
        upgrade,
        accept,
        content_length,
    } = parse_handshake_head(&buf[..head_end])?;
    let mut rest = buf.split_off(head_end + 4);

    if head.status != 101 {
        let want = content_length.unwrap_or(MAX_ERROR_BODY).min(MAX_ERROR_BODY);
        while rest.len() < want {
            match stream.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = n.min(want - rest.len());
                    rest.extend_from_slice(&tmp[..take]);
                }
            }
        }
        return Err(error_from(&head, &rest, Route::Admission));
    }

    if !upgrade
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        return Err(CliError::Protocol(
            "gate 101 response did not confirm Upgrade: websocket".to_owned(),
        ));
    }
    let expected = ws::accept_key(&ws_key);
    if accept.as_deref() != Some(expected.as_str()) {
        return Err(CliError::Protocol(
            "gate 101 response carried an invalid Sec-WebSocket-Accept".to_owned(),
        ));
    }

    let _ = stream.socket().set_read_timeout(None);
    let _ = stream.socket().set_write_timeout(None);
    Ok((stream, rest))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopFlow {
    Continue,
    Closed,
}

fn drain_ws_frames(
    target: &GateTarget,
    stream: &mut Wire,
    ws_buf: &mut Vec<u8>,
    stdout: &mut io::Stdout,
) -> Result<LoopFlow, CliError> {
    loop {
        match ws::decode_frame(ws_buf, ws::Role::Client) {
            Ok(Some((frame, consumed))) => {
                ws_buf.drain(..consumed);
                match frame.opcode {
                    ws::Opcode::Binary => {
                        if !frame.payload.is_empty() {
                            stdout
                                .write_all(&frame.payload)
                                .and_then(|()| stdout.flush())
                                .map_err(|err| {
                                    CliError::Local(format!("writing terminal output: {err}"))
                                })?;
                        }
                    }
                    ws::Opcode::Ping => {
                        send_masked_frame(target, stream, ws::Opcode::Pong, &frame.payload)?;
                    }
                    ws::Opcode::Pong | ws::Opcode::Text => {}
                    ws::Opcode::Close => {
                        let _ = send_masked_frame(target, stream, ws::Opcode::Close, &[]);
                        return Ok(LoopFlow::Closed);
                    }
                    _ => return Ok(LoopFlow::Closed),
                }
            }
            Ok(None) => return Ok(LoopFlow::Continue),
            Err(err) => {
                return Err(CliError::Protocol(format!(
                    "malformed WebSocket frame from gate: {err}"
                )));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StdinMode {
    Tty,
    Pipe,
}

fn pump_terminal(
    target: &GateTarget,
    stream: &mut Wire,
    mut ws_buf: Vec<u8>,
    initial_size: (u16, u16),
    stdin_mode: StdinMode,
) -> Result<(), CliError> {
    let mut stdout = io::stdout();
    if drain_ws_frames(target, stream, &mut ws_buf, &mut stdout)? == LoopFlow::Closed {
        return Ok(());
    }
    stream
        .socket()
        .set_nonblocking(true)
        .map_err(|err| CliError::Local(format!("setting stream non-blocking: {err}")))?;

    let stdin = io::stdin();
    let mut stdin_buf = [0u8; 4096];
    let mut net_buf = [0u8; 8192];
    let mut stdin_eof = false;
    let mut last_size = initial_size;
    let poll_timeout = Timespec {
        tv_sec: 0,
        tv_nsec: POLL_INTERVAL_NS,
    };

    loop {
        let mut fds = Vec::with_capacity(2);
        fds.push(PollFd::new(stream.socket(), PollFlags::IN));
        if !stdin_eof {
            fds.push(PollFd::new(&stdin, PollFlags::IN));
        }

        match poll(&mut fds, Some(&poll_timeout)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(CliError::Local(format!("poll failed: {err}"))),
        }

        let net_revents = fds[0].revents();
        let stdin_revents = fds.get(1).map_or(PollFlags::empty(), PollFd::revents);

        if net_revents.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            loop {
                match stream.read(&mut net_buf) {
                    Ok(0) => return Ok(()),
                    Ok(n) => {
                        if ws_buf.len().saturating_add(n) > MAX_WS_IN_BUF {
                            return Err(CliError::Protocol(
                                "WebSocket frame buffer exceeded limit".to_owned(),
                            ));
                        }
                        ws_buf.extend_from_slice(&net_buf[..n]);
                        if drain_ws_frames(target, stream, &mut ws_buf, &mut stdout)?
                            == LoopFlow::Closed
                        {
                            return Ok(());
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return Ok(()),
                }
            }
        }

        if !stdin_eof && stdin_revents.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) {
            match rustix::io::read(&stdin, &mut stdin_buf) {
                Ok(0) | Err(rustix::io::Errno::IO) => {
                    stdin_eof = true;
                    if stdin_mode == StdinMode::Tty {
                        let _ = send_masked_frame(target, stream, ws::Opcode::Close, &[]);
                        return Ok(());
                    }
                }
                Ok(n) => {
                    send_masked_frame(target, stream, ws::Opcode::Binary, &stdin_buf[..n])?;
                }
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => {}
                Err(err) => {
                    return Err(CliError::Local(format!("reading terminal input: {err}")));
                }
            }
        }

        if stdin_mode == StdinMode::Tty {
            if let Some(size) = current_winsize() {
                if size != last_size {
                    last_size = size;
                    let payload = serde_json::to_vec(&AttachControl::Resize {
                        cols: size.0,
                        rows: size.1,
                    })
                    .map_err(|err| CliError::Local(format!("encoding resize: {err}")))?;
                    send_masked_frame(target, stream, ws::Opcode::Text, &payload)?;
                }
            }
        }
    }
}

impl Session {
    /// `stratum attach [SESSION]`: authenticates through the gate, ensures the
    /// member's persistent workspace worker is running, and attaches the local
    /// terminal to the member's private `tmux` session inside `/workspace`.
    ///
    /// # Errors
    ///
    /// Key, usage, transport, protocol and server errors (for example
    /// `403 suspended` → exit 34, `409 workspace_unavailable` → exit 39).
    pub fn attach(&self, target: &GateTarget, options: &AttachOptions) -> Result<u8, CliError> {
        if !is_valid_session_name(&options.session) {
            return Err(CliError::Usage(
                "session name must be 1..=32 ASCII letters, digits, '-' or '_'".to_owned(),
            ));
        }
        let key = self.key()?;
        let stdin_mode = if isatty(io::stdin()) {
            StdinMode::Tty
        } else {
            StdinMode::Pipe
        };
        let detected = if stdin_mode == StdinMode::Tty {
            current_winsize().unwrap_or((DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS))
        } else {
            (DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS)
        };
        let (cols, rows) = clamp_term_size(
            options.cols.unwrap_or(detected.0),
            options.rows.unwrap_or(detected.1),
        );

        let gate = GateClient::new(target.clone())?;
        let attach_req = AttachRequest {
            cols,
            rows,
            session: options.session.clone(),
        };
        let body = to_body(&attach_req)?;
        let request = Request::new("POST", ATTACH_PATH, JSON).with_body(&body, JSON);
        let (ticket, _raw): (AttachTicketResponse, serde_json::Value) = gate
            .fetch(&request, Some(&key), MAX_RESPONSE_BYTES)?
            .into_json(Route::Admission)?;
        redact::register_text_secret(&ticket.ticket);

        let stream_auth = gate.sign(&key, &Request::new("GET", STREAM_PATH, "*/*"))?;
        let (mut stream, trailing) = open_stream(target, &stream_auth, &ticket.ticket)?;

        let _raw_guard = if stdin_mode == StdinMode::Tty {
            Some(
                RawTerminalGuard::enter()
                    .map_err(|err| CliError::Local(format!("entering raw terminal mode: {err}")))?,
            )
        } else {
            None
        };

        pump_terminal(target, &mut stream, trailing, (cols, rows), stdin_mode)?;
        Ok(exit::OK)
    }
}
