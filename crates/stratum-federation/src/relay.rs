//! Minimal in-memory TLS 1.3 Nostr relay for LAN-only federation (Step 4a).

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;

use rustls::ServerConfig;
use serde_json::Value;
use stratum_node_core::ws::Opcode;
use stratum_node_core::SignedEvent;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch, RwLock};
use tokio_rustls::TlsAcceptor;

use crate::tls::HandshakeInfo;
use crate::ws_io::WsStream;

/// Maximum events retained in memory for replay on `REQ`.
const MAX_STORED_EVENTS: usize = 4096;

#[derive(Debug, Clone)]
struct Filter {
    kinds: Option<Vec<u16>>,
    p_tags: Option<Vec<String>>,
}

impl Filter {
    fn from_value(v: &Value) -> Self {
        let kinds = v.get("kinds").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(|n| n.as_u64().and_then(|u| u16::try_from(u).ok()))
                .collect()
        });
        let p_tags = v.get("#p").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        });
        Self { kinds, p_tags }
    }

    fn matches(&self, ev: &SignedEvent) -> bool {
        if let Some(ref kinds) = self.kinds {
            if !kinds.contains(&ev.kind()) {
                return false;
            }
        }
        if let Some(ref p_tags) = self.p_tags {
            let matched = ev.tags().iter().any(|tag| {
                tag.first().map(String::as_str) == Some("p")
                    && tag
                        .get(1)
                        .is_some_and(|val| p_tags.iter().any(|p| p == val))
            });
            if !matched {
                return false;
            }
        }
        true
    }
}

struct Subscription {
    filters: Vec<Filter>,
    tx: mpsc::UnboundedSender<(String, SignedEvent)>,
}

struct RelayState {
    events: VecDeque<SignedEvent>,
    seen_ids: HashSet<String>,
    next_conn_id: u64,
    subs: HashMap<(u64, String), Subscription>,
}

impl RelayState {
    fn new() -> Self {
        Self {
            events: VecDeque::new(),
            seen_ids: HashSet::new(),
            next_conn_id: 1,
            subs: HashMap::new(),
        }
    }

    fn store_and_fanout(&mut self, ev: &SignedEvent) {
        let id = ev.id().to_hex();
        if !self.seen_ids.contains(&id) {
            if self.events.len() >= MAX_STORED_EVENTS {
                if let Some(old) = self.events.pop_front() {
                    self.seen_ids.remove(&old.id().to_hex());
                }
            }
            self.seen_ids.insert(id);
            self.events.push_back(ev.clone());
        }
        self.subs.retain(|(_, sub_id), sub| {
            if sub.filters.iter().any(|f| f.matches(ev)) {
                sub.tx.send((sub_id.clone(), ev.clone())).is_ok()
            } else {
                !sub.tx.is_closed()
            }
        });
    }
}

/// Handle to a running [`RelayServer`]. Dropping or calling [`shutdown`](Self::shutdown)
/// stops the listener cleanly.
#[derive(Debug)]
pub struct RelayHandle {
    addr: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RelayHandle {
    /// Returns the local address the relay is listening on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signals the relay to stop and waits for the accept loop to finish.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }
}

/// Minimal TLS 1.3 Nostr relay server supporting `EVENT`/`OK`, `REQ`/`EOSE`,
/// and `CLOSE`.
#[derive(Debug)]
pub struct RelayServer;

impl RelayServer {
    /// Starts the TLS 1.3 Nostr relay on `listen_addr`.
    ///
    /// # Errors
    ///
    /// Returns `std::io::Error` if binding the TCP listener fails.
    pub async fn start(
        listen_addr: SocketAddr,
        tls_config: Arc<ServerConfig>,
    ) -> Result<RelayHandle, std::io::Error> {
        let listener = TcpListener::bind(listen_addr).await?;
        let addr = listener.local_addr()?;
        let acceptor = TlsAcceptor::from(tls_config);
        let state = Arc::new(RwLock::new(RelayState::new()));
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(async move {
            tracing::info!(%addr, "stratum-relay listening (TLS 1.3)");
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((tcp, peer_addr)) = accepted else {
                            continue;
                        };
                        let acceptor = acceptor.clone();
                        let state = Arc::clone(&state);
                        let conn_shutdown = shutdown_rx.clone();
                        tokio::spawn(async move {
                            if let Err(err) = handle_connection(tcp, peer_addr, acceptor, state, conn_shutdown).await {
                                tracing::debug!(%peer_addr, error = %err, "relay client closed");
                            }
                        });
                    }
                }
            }
        });

        Ok(RelayHandle {
            addr,
            shutdown: shutdown_tx,
            task,
        })
    }
}

async fn handle_connection(
    tcp: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    state: Arc<RwLock<RelayState>>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let tls = acceptor.accept(tcp).await?;
    let info = HandshakeInfo::from_server(tls.get_ref().1);
    tracing::info!(
        %peer_addr,
        protocol = %info.protocol,
        kx_group = %info.kx_group,
        "relay client TLS handshake complete"
    );
    let mut ws = WsStream::server_handshake(tls).await?;

    let conn_id = {
        let mut guard = state.write().await;
        let id = guard.next_conn_id;
        guard.next_conn_id += 1;
        id
    };

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(String, SignedEvent)>();

    let result: Result<(), Box<dyn std::error::Error + Send + Sync>> = loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    let _ = ws.send_close().await;
                    break Ok(());
                }
            }
            maybe_out = out_rx.recv() => {
                if let Some((sub_id, ev)) = maybe_out {
                    let msg = serde_json::to_string(&serde_json::json!(["EVENT", sub_id, ev]))?;
                    ws.send_text(&msg).await?;
                }
            }
            frame_res = ws.recv() => {
                let Some(frame) = frame_res? else {
                    break Ok(());
                };
                match frame.opcode {
                    Opcode::Text => {
                        handle_client_text(&mut ws, &state, conn_id, &out_tx, &frame.payload).await?;
                    }
                    Opcode::Ping => {
                        ws.send_pong(&frame.payload).await?;
                    }
                    Opcode::Close => {
                        let _ = ws.send_close().await;
                        break Ok(());
                    }
                    Opcode::Binary | Opcode::Pong | _ => {}
                }
            }
        }
    };

    {
        let mut guard = state.write().await;
        guard.subs.retain(|(cid, _), _| *cid != conn_id);
    }
    result
}

async fn handle_client_text<S>(
    ws: &mut WsStream<S>,
    state: &Arc<RwLock<RelayState>>,
    conn_id: u64,
    out_tx: &mpsc::UnboundedSender<(String, SignedEvent)>,
    payload: &[u8],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(payload) else {
        return Ok(());
    };
    match arr.first().and_then(Value::as_str) {
        Some("EVENT") => {
            if let Some(ev_val) = arr.get(1) {
                match serde_json::from_value::<SignedEvent>(ev_val.clone()) {
                    Ok(ev) => {
                        let id = ev.id().to_hex();
                        state.write().await.store_and_fanout(&ev);
                        let ok = serde_json::to_string(&serde_json::json!(["OK", id, true, ""]))?;
                        ws.send_text(&ok).await?;
                    }
                    Err(err) => {
                        let id = ev_val
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let ok = serde_json::to_string(&serde_json::json!([
                            "OK",
                            id,
                            false,
                            format!("invalid: {err}")
                        ]))?;
                        ws.send_text(&ok).await?;
                    }
                }
            }
        }
        Some("REQ") => {
            let Some(sub_id) = arr.get(1).and_then(Value::as_str) else {
                return Ok(());
            };
            let filters: Vec<Filter> = arr.iter().skip(2).map(Filter::from_value).collect();
            let matching: Vec<SignedEvent> = {
                let mut guard = state.write().await;
                let existing: Vec<SignedEvent> = guard
                    .events
                    .iter()
                    .filter(|ev| filters.is_empty() || filters.iter().any(|f| f.matches(ev)))
                    .cloned()
                    .collect();
                guard.subs.insert(
                    (conn_id, sub_id.to_owned()),
                    Subscription {
                        filters: if filters.is_empty() {
                            vec![Filter {
                                kinds: None,
                                p_tags: None,
                            }]
                        } else {
                            filters
                        },
                        tx: out_tx.clone(),
                    },
                );
                existing
            };
            for ev in matching {
                let msg = serde_json::to_string(&serde_json::json!(["EVENT", sub_id, ev]))?;
                ws.send_text(&msg).await?;
            }
            let eose = serde_json::to_string(&serde_json::json!(["EOSE", sub_id]))?;
            ws.send_text(&eose).await?;
        }
        Some("CLOSE") => {
            if let Some(sub_id) = arr.get(1).and_then(Value::as_str) {
                state
                    .write()
                    .await
                    .subs
                    .remove(&(conn_id, sub_id.to_owned()));
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use stratum_node_core::{NostrSecretKey, UnixTime, UnsignedEvent, NIP59_GIFT_WRAP_KIND};

    use super::*;
    use crate::client::{publish_event, subscribe_wraps};
    use crate::tls::{client_config, server_config};

    fn make_test_certs(
        dir: &std::path::Path,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let ca_key = dir.join("ca.key");
        let ca_pem = dir.join("ca.pem");
        let srv_key = dir.join("srv.key");
        let srv_csr = dir.join("srv.csr");
        let srv_pem = dir.join("srv.pem");
        let ext = dir.join("ext.cnf");
        std::fs::write(&ext, "subjectAltName=IP:127.0.0.1\n").expect("ext");
        let run = |args: &[&str]| {
            let status = Command::new("openssl")
                .args(args)
                .status()
                .expect("openssl");
            assert!(status.success(), "openssl {args:?} failed");
        };
        run(&[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=stratum-test-ca",
            "-keyout",
            ca_key.to_str().unwrap(),
            "-out",
            ca_pem.to_str().unwrap(),
        ]);
        run(&[
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-subj",
            "/CN=127.0.0.1",
            "-keyout",
            srv_key.to_str().unwrap(),
            "-out",
            srv_csr.to_str().unwrap(),
        ]);
        run(&[
            "x509",
            "-req",
            "-in",
            srv_csr.to_str().unwrap(),
            "-CA",
            ca_pem.to_str().unwrap(),
            "-CAkey",
            ca_key.to_str().unwrap(),
            "-CAcreateserial",
            "-extfile",
            ext.to_str().unwrap(),
            "-days",
            "1",
            "-out",
            srv_pem.to_str().unwrap(),
        ]);
        (ca_pem, srv_pem, srv_key)
    }

    #[tokio::test]
    async fn tls13_pq_relay_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (ca_pem, srv_pem, srv_key) = make_test_certs(dir.path());

        let srv_cfg = server_config(&srv_pem, &srv_key).expect("server tls");
        let cli_cfg = client_config(&ca_pem).expect("client tls");

        let handle = RelayServer::start("127.0.0.1:0".parse().unwrap(), srv_cfg)
            .await
            .expect("start relay");
        let url = format!("wss://127.0.0.1:{}", handle.local_addr().port());

        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let ephemeral = NostrSecretKey::from_hex(&"55".repeat(32)).unwrap();
        let unsigned = UnsignedEvent::new(NIP59_GIFT_WRAP_KIND, UnixTime::from_secs(1_700_000_000))
            .with_tag(["p", &recipient.to_hex()])
            .with_content("ciphertext-placeholder");
        let ev = ephemeral.sign_event(&unsigned, &[7u8; 32]).expect("sign");

        let outcome = publish_event(&url, Arc::clone(&cli_cfg), &ev, Duration::from_secs(5))
            .await
            .expect("publish");
        assert!(outcome.accepted, "relay returned OK true");
        assert_eq!(outcome.handshake.protocol, "TLSv1_3", "TLS 1.3 negotiated");
        assert_eq!(
            outcome.handshake.kx_group, "X25519MLKEM768",
            "hybrid PQ key exchange negotiated"
        );

        let (tx, mut rx) = mpsc::channel(8);
        let (stop_tx, stop_rx) = watch::channel(false);
        let sub_url = url.clone();
        let sub_hex = recipient.to_hex();
        let sub_task = tokio::spawn(async move {
            subscribe_wraps(&sub_url, cli_cfg, &sub_hex, &tx, stop_rx).await
        });

        let received = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timeout")
            .expect("event");
        assert_eq!(received.id(), ev.id(), "received exact event");

        let _ = stop_tx.send(true);
        let sub_info = sub_task.await.expect("join").expect("sub ok");
        assert_eq!(sub_info.kx_group, "X25519MLKEM768", "sub used PQ KX");
        handle.shutdown().await;
    }
}
