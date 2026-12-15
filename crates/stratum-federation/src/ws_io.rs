//! Minimal async RFC 6455 WebSocket framing over TLS streams, reusing
//! `stratum_node_core::ws`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use stratum_node_core::ws::{
    accept_key, decode_frame, encode_frame, is_valid_client_key, Frame, FrameError, Opcode, Role,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_HEADER_BYTES: usize = 8192;

#[derive(Debug, thiserror::Error)]
pub(crate) enum WsIoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("WebSocket handshake failed: {0}")]
    Handshake(String),
    #[error("WebSocket frame error: {0}")]
    Frame(#[from] FrameError),
    #[error("random source failed")]
    Random,
}

pub(crate) struct WsStream<S> {
    stream: S,
    role: Role,
    buf: Vec<u8>,
}

impl<S> WsStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    pub(crate) async fn client_handshake(
        mut stream: S,
        host_header: &str,
        path: &str,
    ) -> Result<Self, WsIoError> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| WsIoError::Random)?;
        let key = STANDARD.encode(nonce);
        let expected_accept = accept_key(&key);

        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;

        let (head, leftover) = read_http_head(&mut stream).await?;
        let head_str = std::str::from_utf8(&head)
            .map_err(|_| WsIoError::Handshake("non-UTF-8 response header".to_owned()))?;
        let mut lines = head_str.split("\r\n");
        let status = lines.next().unwrap_or("");
        if !status.starts_with("HTTP/1.1 101") {
            return Err(WsIoError::Handshake(format!(
                "expected HTTP 101, got {status}"
            )));
        }
        let mut got_accept = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("sec-websocket-accept") {
                    got_accept = Some(value.trim());
                }
            }
        }
        if got_accept != Some(expected_accept.as_str()) {
            return Err(WsIoError::Handshake(
                "missing or invalid Sec-WebSocket-Accept".to_owned(),
            ));
        }

        Ok(Self {
            stream,
            role: Role::Client,
            buf: leftover,
        })
    }

    pub(crate) async fn server_handshake(mut stream: S) -> Result<Self, WsIoError> {
        let (head, leftover) = read_http_head(&mut stream).await?;
        let head_str = std::str::from_utf8(&head)
            .map_err(|_| WsIoError::Handshake("non-UTF-8 request header".to_owned()))?;
        let mut lines = head_str.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        if !req_line.starts_with("GET ") {
            return Err(WsIoError::Handshake("expected GET upgrade".to_owned()));
        }
        let mut ws_key = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("sec-websocket-key") {
                    ws_key = Some(value.trim());
                }
            }
        }
        let Some(key) = ws_key else {
            return Err(WsIoError::Handshake("missing Sec-WebSocket-Key".to_owned()));
        };
        if !is_valid_client_key(key) {
            return Err(WsIoError::Handshake("invalid Sec-WebSocket-Key".to_owned()));
        }
        let accept = accept_key(key);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).await?;
        stream.flush().await?;

        Ok(Self {
            stream,
            role: Role::Server,
            buf: leftover,
        })
    }

    pub(crate) async fn send_text(&mut self, text: &str) -> Result<(), WsIoError> {
        self.send_frame(Opcode::Text, text.as_bytes()).await
    }

    pub(crate) async fn send_ping(&mut self) -> Result<(), WsIoError> {
        self.send_frame(Opcode::Ping, &[]).await
    }

    #[cfg(test)]
    pub(crate) fn server_over(stream: S) -> Self {
        Self {
            stream,
            role: Role::Server,
            buf: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn client_over(stream: S) -> Self {
        Self {
            stream,
            role: Role::Client,
            buf: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn send_ping_with(&mut self, payload: &[u8]) -> Result<(), WsIoError> {
        self.send_frame(Opcode::Ping, payload).await
    }

    pub(crate) async fn send_pong(&mut self, payload: &[u8]) -> Result<(), WsIoError> {
        self.send_frame(Opcode::Pong, payload).await
    }

    pub(crate) async fn send_close(&mut self) -> Result<(), WsIoError> {
        self.send_frame(Opcode::Close, &[]).await
    }

    async fn send_frame(&mut self, opcode: Opcode, payload: &[u8]) -> Result<(), WsIoError> {
        let mask = match self.role {
            Role::Client => {
                let mut key = [0u8; 4];
                getrandom::fill(&mut key).map_err(|_| WsIoError::Random)?;
                Some(key)
            }
            Role::Server | _ => None,
        };
        let encoded = encode_frame(opcode, payload, mask);
        self.stream.write_all(&encoded).await?;
        self.stream.flush().await?;
        Ok(())
    }

    pub(crate) async fn recv(&mut self) -> Result<Option<Frame>, WsIoError> {
        loop {
            if let Some((frame, consumed)) = decode_frame(&self.buf, self.role)? {
                self.buf.drain(..consumed);
                return Ok(Some(frame));
            }
            let mut chunk = [0u8; 4096];
            let n = self.stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

async fn read_http_head<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<(Vec<u8>, Vec<u8>), WsIoError> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = buf[..pos].to_vec();
            let leftover = buf[pos + 4..].to_vec();
            return Ok((head, leftover));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(WsIoError::Handshake("HTTP header too large".to_owned()));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(WsIoError::Handshake(
                "unexpected EOF during handshake".to_owned(),
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt as _;

    use super::{WsIoError, WsStream};

    #[tokio::test]
    async fn server_refuses_unmasked_client_frame() {
        let (server_io, mut client_io) = tokio::io::duplex(256);
        let mut server = WsStream::server_over(server_io);
        // FIN=1, opcode=Text(1), MASK=0 (forbidden from client), len=2, "hi"
        client_io
            .write_all(&[0x81, 0x02, b'h', b'i'])
            .await
            .expect("write");
        let err = server.recv().await.expect_err("unmasked frame refused");
        assert!(matches!(err, WsIoError::Frame(_)), "{err:?}");
    }

    #[tokio::test]
    async fn server_refuses_oversized_frame() {
        let (server_io, mut client_io) = tokio::io::duplex(256);
        let mut server = WsStream::server_over(server_io);
        // FIN=1, opcode=Text(1), MASK=1, 64-bit length = 64 MiB (above relay limit)
        let oversized: u64 = 64 * 1024 * 1024;
        let mut header = vec![0x81, 0x80 | 127];
        header.extend_from_slice(&oversized.to_be_bytes());
        header.extend_from_slice(&[0u8; 4]);
        client_io.write_all(&header).await.expect("write");
        // Bounded: were the limit removed, `recv` would wait for 64 MiB that
        // never comes, and the test would hang instead of failing.
        let answer = tokio::time::timeout(std::time::Duration::from_secs(10), server.recv())
            .await
            .expect("the oversized frame is refused at its header, not waited for");
        let err = answer.expect_err("oversized frame refused");
        assert!(matches!(err, WsIoError::Frame(_)), "{err:?}");
    }
}
