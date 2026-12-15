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
        if url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(RelayError::InvalidUrl(
                "relay URL must not contain control or whitespace characters",
            ));
        }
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

pub(crate) async fn connect_ws(
    endpoint: &RelayEndpoint,
    tls_config: Arc<ClientConfig>,
) -> Result<
    (
        WsStream<tokio_rustls::client::TlsStream<TcpStream>>,
        HandshakeInfo,
    ),
    RelayError,
> {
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
                            let message =
                                arr.get(3).and_then(Value::as_str).unwrap_or("").to_owned();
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
    shutdown: watch::Receiver<bool>,
) -> Result<HandshakeInfo, RelayError> {
    let endpoint = RelayEndpoint::parse(relay_url)?;
    let (mut ws, handshake) = timeout(Duration::from_secs(10), connect_ws(&endpoint, tls_config))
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
    run_subscription(&mut ws, &req, tx, shutdown, &SubscriptionLimits::default()).await?;
    Ok(handshake)
}

/// The time bounds of a subscription: a peer relay that stops reading or
/// stops speaking cannot hold it (or the shutdown of the node that owns it).
#[derive(Debug, Clone, Copy)]
struct SubscriptionLimits {
    /// Most time any one write to the relay may take.
    write: Duration,
    /// Most time without a frame from the relay. A relay pings every quarter
    /// of its own idle limit (75 s at its default of 300 s), so a live one
    /// is never silent this long; an error here makes the owner reconnect.
    idle: Duration,
}

impl Default for SubscriptionLimits {
    fn default() -> Self {
        Self {
            write: Duration::from_secs(10),
            idle: Duration::from_secs(360),
        }
    }
}

/// One bounded write; the transport is left part-written on error, so the
/// subscription ends.
async fn write_within<F>(limit: Duration, write: F) -> Result<(), RelayError>
where
    F: std::future::Future<Output = Result<(), WsIoError>>,
{
    timeout(limit, write)
        .await
        .map_err(|_| RelayError::Timeout)?
        .map_err(RelayError::from)
}

/// Sends the `REQ`, then forwards verified gift wraps to `tx` until the
/// relay ends the stream, `shutdown` flips, or the relay stalls: no write
/// takes longer than `limits.write`, no silence lasts longer than
/// `limits.idle`, and a full `tx` does not hold off `shutdown`.
async fn run_subscription<S>(
    ws: &mut WsStream<S>,
    req: &str,
    tx: &mpsc::Sender<SignedEvent>,
    mut shutdown: watch::Receiver<bool>,
    limits: &SubscriptionLimits,
) -> Result<(), RelayError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    write_within(limits.write, ws.send_text(req)).await?;

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    // Best effort: a relay that does not take the close in
                    // a second is dropped instead.
                    let _ = write_within(limits.write.min(Duration::from_secs(1)), ws.send_close()).await;
                    return Ok(());
                }
            }
            frame_res = timeout(limits.idle, ws.recv()) => {
                let Some(frame) = frame_res.map_err(|_| RelayError::Timeout)?? else {
                    return Ok(());
                };
                match frame.opcode {
                    Opcode::Text => {
                        if let Some(ev) = gift_wrap_of(&frame.payload) {
                            tokio::select! {
                                sent = tx.send(ev) => {
                                    if sent.is_err() {
                                        return Ok(());
                                    }
                                }
                                _ = shutdown.changed() => return Ok(()),
                            }
                        }
                    }
                    Opcode::Ping => {
                        write_within(limits.write, ws.send_pong(&frame.payload)).await?;
                    }
                    Opcode::Close => {
                        return Ok(());
                    }
                    Opcode::Binary | Opcode::Pong | _ => {}
                }
            }
        }
    }
}

/// The gift wrap in a relay's `["EVENT", sub, event]` message, if it is one.
fn gift_wrap_of(payload: &[u8]) -> Option<SignedEvent> {
    let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(payload) else {
        return None;
    };
    if arr.first().and_then(Value::as_str) != Some("EVENT") {
        return None;
    }
    let ev = serde_json::from_value::<SignedEvent>(arr.get(2)?.clone()).ok()?;
    (ev.kind() == NIP59_GIFT_WRAP_KIND).then_some(ev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt as _;

    fn quick() -> SubscriptionLimits {
        SubscriptionLimits {
            write: Duration::from_millis(300),
            idle: Duration::from_millis(400),
        }
    }

    /// A relay that floods pings and never reads cannot wedge the
    /// subscription (and so the shutdown of its owner): the pong writes are
    /// bounded, and it ends well inside the test's limit.
    #[tokio::test]
    async fn a_peer_that_floods_pings_and_never_reads_cannot_hang_the_subscription() {
        let (ours, mut peer) = tokio::io::duplex(256);
        let flood =
            tokio::spawn(async move { while peer.write_all(&[0x89, 0x00]).await.is_ok() {} });
        let (tx, _rx) = mpsc::channel(4);
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut ws = WsStream::client_over(ours);
        let run = tokio::spawn(async move {
            run_subscription(&mut ws, r#"["REQ","s",{}]"#, &tx, stop_rx, &quick()).await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop_tx.send(true).unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .expect("the subscription ends with its pong writes blocked")
            .unwrap();
        assert!(ended.is_ok() || matches!(ended, Err(RelayError::Timeout)));
        flood.abort();
    }

    /// A relay that goes silent is given up on at the idle limit (so the
    /// owner reconnects) instead of leaving the subscription dead.
    #[tokio::test]
    async fn a_silent_peer_ends_the_subscription_at_the_idle_limit() {
        let (ours, _peer) = tokio::io::duplex(4096);
        let (tx, _rx) = mpsc::channel(4);
        let (_stop_tx, stop_rx) = watch::channel(false);
        let mut ws = WsStream::client_over(ours);
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            run_subscription(&mut ws, r#"["REQ","s",{}]"#, &tx, stop_rx, &quick()),
        )
        .await
        .expect("ends by itself");
        assert!(matches!(ended, Err(RelayError::Timeout)), "{ended:?}");
    }

    #[test]
    fn relay_endpoint_refuses_ws_and_crlf() {
        assert!(RelayEndpoint::parse("ws://relay.example:8443/").is_err());
        assert!(RelayEndpoint::parse("http://relay.example/").is_err());
        assert!(RelayEndpoint::parse("wss://relay.example/\r\nX-Injected: 1").is_err());
        assert!(RelayEndpoint::parse("wss://relay.example/\n").is_err());
        assert!(RelayEndpoint::parse("wss://relay.example/path with space").is_err());
        let ok = RelayEndpoint::parse("wss://relay.example:8443/relay").expect("valid");
        assert_eq!(ok.host, "relay.example");
        assert_eq!(ok.port, 8443);
        assert_eq!(ok.path, "/relay");
    }
}
