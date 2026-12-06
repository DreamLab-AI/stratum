//! TLS 1.3 Nostr relay client (`EVENT`/`OK` publish and `REQ` gift-wrap
//! subscription).

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use serde_json::Value;
use stratum_node_core::ws::Opcode;
use stratum_node_core::{SignedEvent, NIP59_GIFT_WRAP_KIND};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::tls::HandshakeInfo;
use crate::ws_io::{WsIoError, WsStream};

/// Parsed `wss://` relay endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayEndpoint {
    /// Hostname or IP literal (without brackets).
    pub host: String,
    /// TCP port (default 443).
    pub port: u16,
    /// Request path (default `"/"`).
    pub path: String,
    /// `Host` HTTP header value.
    pub host_header: String,
}

impl RelayEndpoint {
    /// Parses a `wss://host[:port][/path]` URL.
    ///
    /// # Errors
    ///
    /// Returns [`RelayError::InvalidUrl`] when the scheme is not `wss://` or
    /// the host/port cannot be parsed.
    pub fn parse(url: &str) -> Result<Self, RelayError> {
        let Some(rest) = url.strip_prefix("wss://") else {
            return Err(RelayError::InvalidUrl("relay URL must start with wss://"));
        };
        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(RelayError::InvalidUrl("relay URL has empty host"));
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let Some(end) = bracketed.find(']') else {
                return Err(RelayError::InvalidUrl("unterminated IPv6 literal"));
            };
            let ip = &bracketed[..end];
            let tail = &bracketed[end + 1..];
            let port = if tail.is_empty() {
                443
            } else if let Some(p) = tail.strip_prefix(':') {
                p.parse::<u16>()
                    .map_err(|_| RelayError::InvalidUrl("invalid port"))?
            } else {
                return Err(RelayError::InvalidUrl("unexpected authority suffix"));
            };
            (ip.to_owned(), port)
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            let port = p
                .parse::<u16>()
                .map_err(|_| RelayError::InvalidUrl("invalid port"))?;
            (h.to_owned(), port)
        } else {
            (authority.to_owned(), 443)
        };
        if host.is_empty() {
            return Err(RelayError::InvalidUrl("empty host"));
        }
        Ok(Self {
            host,
            port,
            path: path.to_owned(),
            host_header: authority.to_owned(),
        })
    }

    fn server_name(&self) -> Result<ServerName<'static>, RelayError> {
        if let Ok(ip) = self.host.parse::<IpAddr>() {
            Ok(ServerName::IpAddress(ip.into()))
        } else {
            ServerName::try_from(self.host.clone())
                .map_err(|_| RelayError::InvalidUrl("invalid TLS server name"))
        }
    }

    fn socket_addr(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Outcome of publishing one Nostr event and receiving NIP-20 `OK`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishOutcome {
    /// Whether the relay returned `OK true`.
    pub accepted: bool,
    /// Relay's human-readable NIP-20 message.
    pub message: String,
    /// Negotiated TLS handshake details (protocol + key exchange group).
    pub handshake: HandshakeInfo,
}

/// Errors talking to a federation relay.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RelayError {
    /// Invalid `wss://` relay URL.
    #[error("invalid relay URL: {0}")]
    InvalidUrl(&'static str),
    /// TCP or TLS connection error.
    #[error("relay transport error: {0}")]
    Io(#[from] std::io::Error),
    /// WebSocket handshake or framing error.
    #[error("relay WebSocket error: {0}")]
    Ws(String),
    /// Operation timed out waiting for the relay.
    #[error("relay operation timed out")]
    Timeout,
    /// Relay closed the connection before answering `OK`.
    #[error("relay closed connection before OK")]
    Closed,
    /// Serialization error.
    #[error("JSON encoding error: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<WsIoError> for RelayError {
    fn from(err: WsIoError) -> Self {
        Self::Ws(err.to_string())
    }
}

async fn connect_ws(
    endpoint: &RelayEndpoint,
    tls_config: Arc<ClientConfig>,
) -> Result<(WsStream<tokio_rustls::client::TlsStream<TcpStream>>, HandshakeInfo), RelayError> {
    let tcp = TcpStream::connect(endpoint.socket_addr()).await?;
    let connector = TlsConnector::from(tls_config);
    let server_name = endpoint.server_name()?;
    let tls = connector.connect(server_name, tcp).await?;
    let handshake = HandshakeInfo::from_client(tls.get_ref().1);
    let ws = WsStream::client_handshake(tls, &endpoint.host_header, &endpoint.path).await?;
    Ok((ws, handshake))
}

/// Publishes one signed Nostr event (e.g. a NIP-59 kind `1059` gift wrap) over
/// TLS 1.3 and waits for the relay's NIP-20 `["OK", event_id, accepted, msg]`.
///
/// # Errors
///
/// Returns [`RelayError`] if connecting, handshaking, sending, or waiting for
/// `OK` fails or times out.
pub async fn publish_event(
    relay_url: &str,
    tls_config: Arc<ClientConfig>,
    event: &SignedEvent,
    io_timeout: Duration,
) -> Result<PublishOutcome, RelayError> {
    let endpoint = RelayEndpoint::parse(relay_url)?;
    let expected_id = event.id().to_hex();
    let payload = serde_json::to_string(&serde_json::json!(["EVENT", event]))?;

    timeout(io_timeout, async move {
        let (mut ws, handshake) = connect_ws(&endpoint, tls_config).await?;
        ws.send_text(&payload).await?;
        loop {
            let Some(frame) = ws.recv().await? else {
                return Err(RelayError::Closed);
            };
            match frame.opcode {
                Opcode::Text => {
                    if let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&frame.payload) {
                        if arr.first().and_then(Value::as_str) == Some("OK")
                            && arr.get(1).and_then(Value::as_str) == Some(expected_id.as_str())
                        {
                            let accepted = arr.get(2).and_then(Value::as_bool).unwrap_or(false);
                            let message = arr
                                .get(3)
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let _ = ws.send_close().await;
                            return Ok(PublishOutcome {
                                accepted,
                                message,
                                handshake,
                            });
                        }
                    }
                }
                Opcode::Ping => {
                    ws.send_pong(&frame.payload).await?;
                }
                Opcode::Close => {
                    return Err(RelayError::Closed);
                }
                Opcode::Binary | Opcode::Pong | _ => {}
            }
        }
    })
    .await
    .map_err(|_| RelayError::Timeout)?
}

/// Subscribes to NIP-59 gift wraps (`kind = 1059`, `#p = [recipient_hex]`) on
/// `relay_url` over TLS 1.3 and forwards every verified [`SignedEvent`] to `tx`
/// until the relay disconnects or `shutdown` flips to `true`.
///
/// # Errors
///
/// Returns [`RelayError`] on connection, TLS, or WebSocket failure.
pub async fn subscribe_wraps(
    relay_url: &str,
    tls_config: Arc<ClientConfig>,
    recipient_hex: &str,
    tx: &mpsc::Sender<SignedEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<HandshakeInfo, RelayError> {
    let endpoint = RelayEndpoint::parse(relay_url)?;
    let (mut ws, handshake) =
        timeout(Duration::from_secs(10), connect_ws(&endpoint, tls_config))
            .await
            .map_err(|_| RelayError::Timeout)??;
    tracing::info!(
        relay = %relay_url,
        protocol = %handshake.protocol,
        kx_group = %handshake.kx_group,
        "federation relay subscription connected"
    );

    let req = serde_json::to_string(&serde_json::json!([
        "REQ",
        "stratum-in",
        {
            "kinds": [NIP59_GIFT_WRAP_KIND],
            "#p": [recipient_hex]
        }
    ]))?;
    ws.send_text(&req).await?;

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    let _ = ws.send_close().await;
                    return Ok(handshake);
                }
            }
            frame_res = ws.recv() => {
                let Some(frame) = frame_res? else {
                    return Ok(handshake);
                };
                match frame.opcode {
                    Opcode::Text => {
                        if let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&frame.payload) {
                            if arr.first().and_then(Value::as_str) == Some("EVENT") {
                                if let Some(ev_val) = arr.get(2) {
                                    if let Ok(ev) = serde_json::from_value::<SignedEvent>(ev_val.clone()) {
                                        if ev.kind() == NIP59_GIFT_WRAP_KIND && tx.send(ev).await.is_err() {
                                            return Ok(handshake);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Opcode::Ping => {
                        ws.send_pong(&frame.payload).await?;
                    }
                    Opcode::Close => {
                        return Ok(handshake);
                    }
                    Opcode::Binary | Opcode::Pong | _ => {}
                }
            }
        }
    }
}
