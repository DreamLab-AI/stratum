//! Minimal in-memory TLS 1.3 Nostr relay for LAN-only federation (Step 4a).

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::ServerConfig;
use serde_json::Value;
use stratum_node_core::ws::Opcode;
use stratum_node_core::SignedEvent;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch, Notify, RwLock, Semaphore};
use tokio::time::{interval_at, timeout, Instant};
use tokio_rustls::TlsAcceptor;

use crate::tls::HandshakeInfo;
use crate::ws_io::WsStream;

/// Maximum events retained in memory for replay on `REQ`.
const MAX_STORED_EVENTS: usize = 4096;

/// Pause after a failed `accept`, so a descriptor shortage is waited out
/// rather than spun on.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Most time one write to a client may take. A client that stops reading
/// holds a write only this long.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// What bounds one relay's use of the host.
///
/// The defaults suit a LAN relay serving a handful of nodes; they are far
/// above anything a well-behaved peer needs, so they change nothing for one.
#[derive(Debug, Clone, Copy)]
pub struct RelayLimits {
    /// Connections served at once, from the TCP accept to the close. The
    /// next one is closed unanswered. Default 256.
    pub max_connections: usize,
    /// Time allowed for the TLS handshake and the WebSocket upgrade
    /// together. Default 10 s.
    pub handshake_timeout: Duration,
    /// A connection from which no frame (a pong counts) has arrived for
    /// this long is closed. The relay pings at a quarter of it, so a quiet
    /// but live subscriber is not closed. Default 300 s.
    pub idle_timeout: Duration,
    /// `REQ` subscriptions one connection may hold; one over is answered
    /// `CLOSED`. Default 16.
    pub max_subscriptions: usize,
    /// Events queued for one connection that is not reading before the
    /// connection is closed. Default 256.
    pub queue_depth: usize,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            max_connections: 256,
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            max_subscriptions: 16,
            queue_depth: 256,
        }
    }
}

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
    tx: mpsc::Sender<(String, SignedEvent)>,
    /// Told when `tx` is full, so the connection is closed rather than
    /// queueing for a client that is not reading.
    overflow: Arc<Notify>,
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
                match sub.tx.try_send((sub_id.clone(), ev.clone())) {
                    Ok(()) => true,
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        sub.overflow.notify_one();
                        false
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => false,
                }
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
        Self::start_with_limits(listen_addr, tls_config, RelayLimits::default()).await
    }

    /// As [`start`](Self::start), with the given [`RelayLimits`].
    ///
    /// # Errors
    ///
    /// Returns `std::io::Error` if binding the TCP listener fails.
    pub async fn start_with_limits(
        listen_addr: SocketAddr,
        tls_config: Arc<ServerConfig>,
        limits: RelayLimits,
    ) -> Result<RelayHandle, std::io::Error> {
        let permits = Arc::new(Semaphore::new(limits.max_connections));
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
                        let (tcp, peer_addr) = match accepted {
                            Ok(pair) => pair,
                            Err(err) => {
                                tracing::warn!(error = %err, "relay accept failed; retrying");
                                tokio::time::sleep(ACCEPT_BACKOFF).await;
                                continue;
                            }
                        };
                        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                            tracing::warn!(%peer_addr, cap = limits.max_connections, "relay at its connection cap; client dropped");
                            continue;
                        };
                        let acceptor = acceptor.clone();
                        let state = Arc::clone(&state);
                        let conn_shutdown = shutdown_rx.clone();
                        tokio::spawn(async move {
                            if let Err(err) = handle_connection(tcp, peer_addr, acceptor, state, conn_shutdown, limits).await {
                                tracing::debug!(%peer_addr, error = %err, "relay client closed");
                            }
                            drop(permit);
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

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// One write to the client, bounded by [`WRITE_TIMEOUT`].
async fn send_text<S>(ws: &mut WsStream<S>, text: &str) -> Result<(), BoxError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    timeout(WRITE_TIMEOUT, ws.send_text(text))
        .await
        .map_err(|_| BoxError::from("write to the client timed out"))??;
    Ok(())
}

async fn handle_connection(
    tcp: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    state: Arc<RwLock<RelayState>>,
    mut shutdown: watch::Receiver<bool>,
    limits: RelayLimits,
) -> Result<(), BoxError> {
    // The TLS accept and the upgrade are one deadline: a client that opens a
    // connection and says nothing cannot hold it.
    let mut ws = timeout(limits.handshake_timeout, async {
        let tls = acceptor.accept(tcp).await?;
        let info = HandshakeInfo::from_server(tls.get_ref().1);
        tracing::info!(
            %peer_addr,
            protocol = %info.protocol,
            kx_group = %info.kx_group,
            "relay client TLS handshake complete"
        );
        Ok::<_, BoxError>(WsStream::server_handshake(tls).await?)
    })
    .await
    .map_err(|_| BoxError::from("handshake timed out"))??;

    let conn_id = {
        let mut guard = state.write().await;
        let id = guard.next_conn_id;
        guard.next_conn_id += 1;
        id
    };

    let (out_tx, mut out_rx) = mpsc::channel::<(String, SignedEvent)>(limits.queue_depth.max(1));
    let overflow = Arc::new(Notify::new());
    let ping_every = (limits.idle_timeout / 4).max(Duration::from_millis(1));
    let mut pings = interval_at(Instant::now() + ping_every, ping_every);
    let mut last_frame = Instant::now();

    let result: Result<(), BoxError> = loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    let _ = ws.send_close().await;
                    break Ok(());
                }
            }
            () = overflow.notified() => {
                break Err("the client is not reading its events".into());
            }
            _ = pings.tick() => {
                if last_frame.elapsed() >= limits.idle_timeout {
                    break Err("idle".into());
                }
                if let Err(err) = timeout(WRITE_TIMEOUT, ws.send_ping()).await
                    .map_err(|_| BoxError::from("write to the client timed out"))
                    .and_then(|r| r.map_err(BoxError::from))
                {
                    break Err(err);
                }
            }
            maybe_out = out_rx.recv() => {
                if let Some((sub_id, ev)) = maybe_out {
                    let msg = serde_json::to_string(&serde_json::json!(["EVENT", sub_id, ev]))?;
                    if let Err(err) = send_text(&mut ws, &msg).await {
                        break Err(err);
                    }
                }
            }
            frame_res = ws.recv() => {
                let frame = match frame_res {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break Ok(()),
                    Err(err) => break Err(err.into()),
                };
                last_frame = Instant::now();
                match frame.opcode {
                    Opcode::Text => {
                        if let Err(err) = handle_client_text(
                            &mut ws, &state, conn_id, &out_tx, &overflow, &limits, &frame.payload,
                        ).await {
                            break Err(err);
                        }
                    }
                    Opcode::Ping => {
                        if let Err(err) = ws.send_pong(&frame.payload).await {
                            break Err(err.into());
                        }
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
    out_tx: &mpsc::Sender<(String, SignedEvent)>,
    overflow: &Arc<Notify>,
    limits: &RelayLimits,
    payload: &[u8],
) -> Result<(), BoxError>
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
                        send_text(ws, &ok).await?;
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
                        send_text(ws, &ok).await?;
                    }
                }
            }
        }
        Some("REQ") => {
            let Some(sub_id) = arr.get(1).and_then(Value::as_str) else {
                return Ok(());
            };
            let filters: Vec<Filter> = arr.iter().skip(2).map(Filter::from_value).collect();
            {
                let guard = state.read().await;
                let held = guard.subs.keys().filter(|(cid, _)| *cid == conn_id).count();
                let replaces = guard.subs.contains_key(&(conn_id, sub_id.to_owned()));
                if held >= limits.max_subscriptions && !replaces {
                    drop(guard);
                    let closed = serde_json::to_string(&serde_json::json!([
                        "CLOSED",
                        sub_id,
                        "error: too many subscriptions on this connection"
                    ]))?;
                    send_text(ws, &closed).await?;
                    return Ok(());
                }
            }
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
                        overflow: Arc::clone(overflow),
                    },
                );
                existing
            };
            for ev in matching {
                let msg = serde_json::to_string(&serde_json::json!(["EVENT", sub_id, ev]))?;
                send_text(ws, &msg).await?;
            }
            let eose = serde_json::to_string(&serde_json::json!(["EOSE", sub_id]))?;
            send_text(ws, &eose).await?;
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

    fn signed_wrap(recipient: &stratum_node_core::DidNostr, n: u8) -> SignedEvent {
        let key = NostrSecretKey::from_hex(&"55".repeat(32)).unwrap();
        let unsigned = UnsignedEvent::new(NIP59_GIFT_WRAP_KIND, UnixTime::from_secs(1_700_000_000))
            .with_tag(["p", &recipient.to_hex()])
            .with_content(format!("wrap-{n}"));
        key.sign_event(&unsigned, &[n; 32]).expect("sign")
    }

    struct Rig {
        _dir: tempfile::TempDir,
        ca_pem: std::path::PathBuf,
        handle: RelayHandle,
    }

    async fn rig(limits: RelayLimits) -> Rig {
        let dir = tempfile::tempdir().expect("tempdir");
        let (ca_pem, srv_pem, srv_key) = make_test_certs(dir.path());
        let srv_cfg = server_config(&srv_pem, &srv_key).expect("server tls");
        let handle =
            RelayServer::start_with_limits("127.0.0.1:0".parse().unwrap(), srv_cfg, limits)
                .await
                .expect("start relay");
        Rig {
            _dir: dir,
            ca_pem,
            handle,
        }
    }

    impl Rig {
        fn url(&self) -> String {
            format!("wss://127.0.0.1:{}", self.handle.local_addr().port())
        }

        async fn client(&self) -> WsStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
            let cfg = client_config(&self.ca_pem).expect("client tls");
            let endpoint = crate::client::RelayEndpoint::parse(&self.url()).expect("url");
            crate::client::connect_ws(&endpoint, cfg)
                .await
                .expect("connect")
                .0
        }
    }

    /// A connection that opens TCP and never speaks is closed by the
    /// handshake deadline, not held for ever.
    #[tokio::test]
    async fn a_client_that_never_handshakes_is_closed_after_the_handshake_timeout() {
        use tokio::io::AsyncReadExt as _;
        let rig = rig(RelayLimits {
            handshake_timeout: Duration::from_millis(300),
            ..RelayLimits::default()
        })
        .await;
        let mut tcp = tokio::net::TcpStream::connect(rig.handle.local_addr())
            .await
            .expect("tcp");
        let mut sink = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut sink))
            .await
            .expect("the relay closes the silent connection");
        assert!(read.is_ok() || sink.is_empty());
        rig.handle.shutdown().await;
    }

    /// Over the connection cap a new connection is closed unanswered; once
    /// the held ones are gone the relay serves again.
    #[tokio::test]
    async fn a_connection_over_the_cap_is_closed_and_the_relay_serves_again_after() {
        use tokio::io::AsyncReadExt as _;
        let rig = rig(RelayLimits {
            max_connections: 2,
            handshake_timeout: Duration::from_secs(30),
            ..RelayLimits::default()
        })
        .await;
        let held: Vec<_> = futures_connect(rig.handle.local_addr(), 2).await;
        let mut third = tokio::net::TcpStream::connect(rig.handle.local_addr())
            .await
            .expect("third");
        let mut sink = Vec::new();
        // The close is immediate; the wide bound only absorbs a loaded runner.
        let closed =
            tokio::time::timeout(Duration::from_secs(10), third.read_to_end(&mut sink)).await;
        assert!(closed.is_ok(), "the third connection is closed");
        // The two held connections end when their clients do; a real client
        // then gets through (retried while the relay notices the closes).
        drop(held);
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let mut accepted = false;
        for _ in 0..50 {
            let cfg = client_config(&rig.ca_pem).expect("client tls");
            if let Ok(outcome) = publish_event(
                &rig.url(),
                cfg,
                &signed_wrap(&recipient, 1),
                Duration::from_secs(5),
            )
            .await
            {
                accepted = outcome.accepted;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            accepted,
            "the relay serves again once the held ones are gone"
        );
        rig.handle.shutdown().await;
    }

    async fn futures_connect(addr: SocketAddr, n: usize) -> Vec<tokio::net::TcpStream> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(tokio::net::TcpStream::connect(addr).await.expect("tcp"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        out
    }

    /// The 17th `REQ` on one connection is answered `CLOSED`; re-using an
    /// open subscription id is not a new subscription.
    #[tokio::test]
    async fn a_connection_over_its_subscription_cap_is_answered_closed() {
        let rig = rig(RelayLimits {
            max_subscriptions: 2,
            ..RelayLimits::default()
        })
        .await;
        let mut ws = rig.client().await;
        for id in ["a", "b", "a"] {
            ws.send_text(&format!(r#"["REQ","{id}",{{"kinds":[1059]}}]"#))
                .await
                .expect("req");
            let frame = ws.recv().await.expect("recv").expect("frame");
            assert_eq!(
                String::from_utf8(frame.payload).unwrap(),
                format!(r#"["EOSE","{id}"]"#)
            );
        }
        ws.send_text(r#"["REQ","c",{"kinds":[1059]}]"#)
            .await
            .expect("req");
        let frame = ws.recv().await.expect("recv").expect("frame");
        let text = String::from_utf8(frame.payload).unwrap();
        assert!(text.starts_with(r#"["CLOSED","c","error:"#), "{text}");
        rig.handle.shutdown().await;
    }

    /// A subscriber whose queue is full is dropped and its connection told
    /// to close, instead of the queue growing.
    #[tokio::test]
    async fn a_full_subscriber_queue_closes_the_subscriber_instead_of_growing() {
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let (tx, mut rx) = mpsc::channel(1);
        let overflow = Arc::new(Notify::new());
        let mut state = RelayState::new();
        state.subs.insert(
            (1, "s".to_owned()),
            Subscription {
                filters: vec![Filter {
                    kinds: None,
                    p_tags: None,
                }],
                tx,
                overflow: Arc::clone(&overflow),
            },
        );
        state.store_and_fanout(&signed_wrap(&recipient, 1));
        assert_eq!(state.subs.len(), 1, "one event fits the queue");
        state.store_and_fanout(&signed_wrap(&recipient, 2));
        assert!(
            state.subs.is_empty(),
            "the second finds it full and drops it"
        );
        tokio::time::timeout(Duration::from_secs(1), overflow.notified())
            .await
            .expect("the connection is told");
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err(), "nothing beyond the queue was kept");
    }

    /// A client that answers the relay's pings stays connected past the idle
    /// limit; one that does not is closed.
    #[tokio::test]
    async fn an_idle_connection_is_closed_and_one_that_answers_pings_is_not() {
        let rig = rig(RelayLimits {
            idle_timeout: Duration::from_millis(600),
            ..RelayLimits::default()
        })
        .await;

        let mut lively = rig.client().await;
        let mut silent = rig.client().await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1800);
        let mut silent_closed = false;
        let mut lively_closed = false;
        while tokio::time::Instant::now() < deadline {
            tokio::select! {
                frame = lively.recv() => match frame {
                    Ok(Some(f)) if f.opcode == Opcode::Ping => {
                        lively.send_pong(&f.payload).await.expect("pong");
                    }
                    Ok(Some(_)) => {}
                    _ => { lively_closed = true; break; }
                },
                frame = silent.recv(), if !silent_closed => match frame {
                    Ok(Some(_)) => {}
                    _ => { silent_closed = true; }
                },
                () = tokio::time::sleep_until(deadline) => {}
            }
        }
        assert!(silent_closed, "a client that never answers is closed");
        assert!(!lively_closed, "a client that answers pings is kept");
        rig.handle.shutdown().await;
    }

    /// An `EVENT` whose signature does not match is answered
    /// `["OK", id, false, "invalid: ..."]` and is not stored or delivered.
    #[tokio::test]
    async fn an_event_with_a_bad_signature_is_refused_and_not_stored() {
        let rig = rig(RelayLimits::default()).await;
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let mut value = serde_json::to_value(signed_wrap(&recipient, 3)).expect("json");
        value["content"] = Value::String("tampered".to_owned());
        let id = value["id"].as_str().unwrap().to_owned();

        let mut ws = rig.client().await;
        ws.send_text(&serde_json::json!(["EVENT", value]).to_string())
            .await
            .expect("send");
        let frame = ws.recv().await.expect("recv").expect("frame");
        let answer: Value = serde_json::from_slice(&frame.payload).expect("json");
        assert_eq!(answer[0], "OK");
        assert_eq!(answer[1], id.as_str());
        assert_eq!(answer[2], false);
        assert!(
            answer[3].as_str().unwrap().starts_with("invalid:"),
            "{answer}"
        );

        // Nothing was stored: a REQ replays no event, only EOSE.
        ws.send_text(r#"["REQ","r",{"kinds":[1059]}]"#)
            .await
            .expect("req");
        let frame = ws.recv().await.expect("recv").expect("frame");
        assert_eq!(String::from_utf8(frame.payload).unwrap(), r#"["EOSE","r"]"#);
        rig.handle.shutdown().await;
    }

    /// A client limited to TLS 1.2 is refused: the relay speaks 1.3 only.
    /// The client is `openssl s_client`, because this workspace's `rustls`
    /// has no TLS 1.2 to build one with.
    #[tokio::test]
    async fn a_tls_1_2_client_is_refused() {
        let rig = rig(RelayLimits::default()).await;
        let port = rig.handle.local_addr().port();
        let s_client = |version: &'static str| {
            let ca = rig.ca_pem.clone();
            tokio::task::spawn_blocking(move || {
                let out = std::process::Command::new("openssl")
                    .args(["s_client", version, "-connect"])
                    .arg(format!("127.0.0.1:{port}"))
                    .arg("-CAfile")
                    .arg(ca)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .expect("openssl s_client");
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )
            })
        };
        // The control: the same client over TLS 1.3 completes.
        let control = s_client("-tls1_3").await.expect("join");
        assert!(control.contains("TLSv1.3"), "control failed: {control}");
        let old = s_client("-tls1_2").await.expect("join");
        assert!(
            old.contains("Cipher is (NONE)") || old.contains("protocol version"),
            "TLS 1.2 must not complete: {old}"
        );
        rig.handle.shutdown().await;
    }

    /// A client that trusts a different CA refuses the relay's certificate.
    #[tokio::test]
    async fn a_client_with_the_wrong_ca_refuses_the_relay_certificate() {
        let rig = rig(RelayLimits::default()).await;
        let other = tempfile::tempdir().expect("tempdir");
        let (other_ca, _, _) = make_test_certs(other.path());
        let cfg = client_config(&other_ca).expect("client tls");
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let outcome = publish_event(
            &rig.url(),
            cfg,
            &signed_wrap(&recipient, 4),
            Duration::from_secs(5),
        )
        .await;
        assert!(outcome.is_err(), "an untrusted certificate is refused");
        rig.handle.shutdown().await;
    }
}
