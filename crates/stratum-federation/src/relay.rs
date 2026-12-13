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

/// Most events of stored history one replay step takes from the store. A
/// replay is sent in steps of at most this many, each step taking the lock
/// afresh, so a client that is not reading pins at most one step of shared
/// event pointers and one serialised frame, never the whole history.
const REPLAY_BATCH: usize = 32;

/// Most time the relay waits on a best-effort `CLOSE` to a client before it
/// drops the transport instead.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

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
    /// Most time any one frame write to a client may take (an event, a ping,
    /// a pong). A client that stops reading holds a write only this long and
    /// is then dropped. Default 10 s.
    pub write_timeout: Duration,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            max_connections: 256,
            handshake_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            max_subscriptions: 16,
            queue_depth: 256,
            write_timeout: Duration::from_secs(10),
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
    tx: mpsc::Sender<(String, Arc<SignedEvent>)>,
    /// Told when `tx` is full, so the connection is closed rather than
    /// queueing for a client that is not reading.
    overflow: Arc<Notify>,
}

struct RelayState {
    /// Stored history, oldest first. Events are shared, never copied per
    /// subscriber or per replay.
    events: VecDeque<Arc<SignedEvent>>,
    /// Sequence number of `events[0]`; the next stored event gets
    /// `first_seq + events.len()`. A replay cursor is a sequence number, so
    /// it stays meaningful while the oldest events are evicted.
    first_seq: u64,
    seen_ids: HashSet<String>,
    next_conn_id: u64,
    subs: HashMap<(u64, String), Subscription>,
}

impl RelayState {
    fn new() -> Self {
        Self {
            events: VecDeque::new(),
            first_seq: 0,
            seen_ids: HashSet::new(),
            next_conn_id: 1,
            subs: HashMap::new(),
        }
    }

    /// Sequence number the next stored event will take.
    fn end_seq(&self) -> u64 {
        self.first_seq + u64::try_from(self.events.len()).unwrap_or(u64::MAX)
    }

    /// The next step of a history replay: up to [`REPLAY_BATCH`] stored
    /// events matching `filters` from sequence `cursor` (events already
    /// evicted are skipped) to before `end`, and the cursor to resume from.
    /// The events are shared with the store, not copied.
    fn replay_batch(
        &self,
        filters: &[Filter],
        cursor: u64,
        end: u64,
    ) -> (Vec<Arc<SignedEvent>>, u64) {
        let mut cursor = cursor.max(self.first_seq);
        let mut batch = Vec::new();
        while cursor < end && batch.len() < REPLAY_BATCH {
            let Some(ev) = usize::try_from(cursor - self.first_seq)
                .ok()
                .and_then(|i| self.events.get(i))
            else {
                break;
            };
            cursor += 1;
            if filters.is_empty() || filters.iter().any(|f| f.matches(ev)) {
                batch.push(Arc::clone(ev));
            }
        }
        (batch, cursor)
    }

    fn store_and_fanout(&mut self, ev: &SignedEvent) {
        let shared = Arc::new(ev.clone());
        let id = ev.id().to_hex();
        if !self.seen_ids.contains(&id) {
            if self.events.len() >= MAX_STORED_EVENTS {
                if let Some(old) = self.events.pop_front() {
                    self.first_seq += 1;
                    self.seen_ids.remove(&old.id().to_hex());
                }
            }
            self.seen_ids.insert(id);
            self.events.push_back(Arc::clone(&shared));
        }
        self.subs.retain(|(_, sub_id), sub| {
            if sub.filters.iter().any(|f| f.matches(ev)) {
                match sub.tx.try_send((sub_id.clone(), Arc::clone(&shared))) {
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

/// Runs one frame write within `limit`. The write is cancelled when the
/// limit passes, so the transport is left part-written: the caller must end
/// the connection on any error.
async fn bounded<F>(limit: Duration, write: F) -> Result<(), BoxError>
where
    F: std::future::Future<Output = Result<(), crate::ws_io::WsIoError>>,
{
    timeout(limit, write)
        .await
        .map_err(|_| BoxError::from("write to the client timed out"))??;
    Ok(())
}

/// One text frame to the client, within `limit`.
async fn send_text<S>(ws: &mut WsStream<S>, limit: Duration, text: &str) -> Result<(), BoxError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    bounded(limit, ws.send_text(text)).await
}

/// One pong to the client, within `limit`.
async fn send_pong<S>(ws: &mut WsStream<S>, limit: Duration, payload: &[u8]) -> Result<(), BoxError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    bounded(limit, ws.send_pong(payload)).await
}

/// Best-effort `CLOSE`: given up after [`CLOSE_TIMEOUT`] (or the write limit
/// if shorter), after which the caller drops the transport.
async fn send_close<S>(ws: &mut WsStream<S>, limit: Duration)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let _ = bounded(limit.min(CLOSE_TIMEOUT), ws.send_close()).await;
}

/// The `["EVENT", sub, event]` message, serialised straight from the shared
/// event.
fn event_message(sub_id: &str, ev: &SignedEvent) -> Result<String, serde_json::Error> {
    serde_json::to_string(&("EVENT", sub_id, ev))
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

    let (out_tx, mut out_rx) =
        mpsc::channel::<(String, Arc<SignedEvent>)>(limits.queue_depth.max(1));
    let overflow = Arc::new(Notify::new());
    let ping_every = (limits.idle_timeout / 4).max(Duration::from_millis(1));
    let mut pings = interval_at(Instant::now() + ping_every, ping_every);
    let mut last_frame = Instant::now();

    let result: Result<(), BoxError> = loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    send_close(&mut ws, limits.write_timeout).await;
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
                if let Err(err) = bounded(limits.write_timeout, ws.send_ping()).await {
                    break Err(err);
                }
            }
            maybe_out = out_rx.recv() => {
                if let Some((sub_id, ev)) = maybe_out {
                    let msg = event_message(&sub_id, &ev)?;
                    if let Err(err) = send_text(&mut ws, limits.write_timeout, &msg).await {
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
                            &mut ws,
                            &ConnCtx { state: &state, conn_id, out_tx: &out_tx, overflow: &overflow, limits: &limits, shutdown: shutdown.clone() },
                            &frame.payload,
                        ).await {
                            break Err(err);
                        }
                    }
                    Opcode::Ping => {
                        if let Err(err) = send_pong(&mut ws, limits.write_timeout, &frame.payload).await {
                            break Err(err);
                        }
                    }
                    Opcode::Close => {
                        send_close(&mut ws, limits.write_timeout).await;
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

/// What one client message needs from its connection.
struct ConnCtx<'a> {
    state: &'a Arc<RwLock<RelayState>>,
    conn_id: u64,
    out_tx: &'a mpsc::Sender<(String, Arc<SignedEvent>)>,
    overflow: &'a Arc<Notify>,
    limits: &'a RelayLimits,
    /// The relay's shutdown signal, so a long reply can stop for it.
    shutdown: watch::Receiver<bool>,
}

async fn handle_client_text<S>(
    ws: &mut WsStream<S>,
    ctx: &ConnCtx<'_>,
    payload: &[u8],
) -> Result<(), BoxError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let ConnCtx {
        state,
        conn_id,
        limits,
        ..
    } = ctx;
    let conn_id = *conn_id;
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
                        send_text(ws, limits.write_timeout, &ok).await?;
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
                        send_text(ws, limits.write_timeout, &ok).await?;
                    }
                }
            }
        }
        Some("REQ") => handle_req(ws, ctx, &arr).await?,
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

/// A `REQ`: registers the subscription, replays stored history in bounded
/// steps, then sends `EOSE`.
async fn handle_req<S>(
    ws: &mut WsStream<S>,
    ctx: &ConnCtx<'_>,
    arr: &[Value],
) -> Result<(), BoxError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let ConnCtx {
        state,
        conn_id,
        out_tx,
        overflow,
        limits,
        ..
    } = ctx;
    let conn_id = *conn_id;
    let mut shutdown = ctx.shutdown.clone();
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
            send_text(ws, limits.write_timeout, &closed).await?;
            return Ok(());
        }
    }
    // Register and fix the end of the history to replay in one step,
    // so an event is either replayed or delivered live, never both.
    let (replay_filters, mut cursor, end) = {
        let mut guard = state.write().await;
        let end = guard.end_seq();
        let first = guard.first_seq;
        let replay_filters = filters.clone();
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
                tx: (*out_tx).clone(),
                overflow: Arc::clone(overflow),
            },
        );
        (replay_filters, first, end)
    };
    // History goes out in bounded steps, each taking the lock afresh
    // and sharing the stored events, so a client that is not reading
    // pins one step, not the store.
    //
    // The whole replay has the idle limit as its deadline and stops for
    // shutdown: a client that reads just fast enough for each write to pass
    // cannot hold its connection permit through a long history. Events
    // evicted from the store while the replay is paused are skipped (the
    // cursor moves to the oldest still stored), so a replay sends the events
    // still present when it reaches them.
    let replay = async {
        loop {
            let (batch, next) = state
                .read()
                .await
                .replay_batch(&replay_filters, cursor, end);
            cursor = next;
            for ev in &batch {
                let msg = event_message(sub_id, ev)?;
                send_text(ws, limits.write_timeout, &msg).await?;
            }
            if cursor >= end {
                break;
            }
        }
        let eose = serde_json::to_string(&serde_json::json!(["EOSE", sub_id]))?;
        send_text(ws, limits.write_timeout, &eose).await
    };
    tokio::select! {
        done = timeout(limits.idle_timeout, replay) => done
            .map_err(|_| BoxError::from("replay to the client took longer than the idle limit"))?,
        _ = shutdown.changed() => Err(BoxError::from("relay shutting down")),
    }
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

    /// A replay takes the store in steps of at most `REPLAY_BATCH` events
    /// that are the stored ones themselves, not copies, so a client that is
    /// not reading cannot pin the history.
    #[test]
    fn a_replay_step_is_bounded_and_shares_the_stored_events() {
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let mut state = RelayState::new();
        let total = REPLAY_BATCH * 3 + 5;
        for n in 0..total {
            state.store_and_fanout(&signed_wrap(&recipient, u8::try_from(n).unwrap()));
        }
        let end = state.end_seq();
        let mut cursor = 0;
        let mut seen = Vec::new();
        loop {
            let (batch, next) = state.replay_batch(&[], cursor, end);
            assert!(batch.len() <= REPLAY_BATCH, "a step is bounded");
            for ev in &batch {
                let stored = state
                    .events
                    .iter()
                    .find(|s| s.id() == ev.id())
                    .expect("stored");
                assert!(Arc::ptr_eq(stored, ev), "the stored event is shared");
                seen.push(ev.id().to_hex());
            }
            cursor = next;
            if cursor >= end {
                break;
            }
        }
        let stored: Vec<String> = state.events.iter().map(|e| e.id().to_hex()).collect();
        assert_eq!(
            seen, stored,
            "every stored event is replayed once, in order"
        );
    }

    /// A client that floods pings and never reads the pongs blocks the
    /// relay's pong writes; the write limit frees the connection permit
    /// instead of holding it until the (much longer) idle limit.
    #[tokio::test]
    async fn a_client_that_floods_pings_and_never_reads_loses_its_connection() {
        let rig = rig(RelayLimits {
            max_connections: 1,
            write_timeout: Duration::from_millis(400),
            ..RelayLimits::default()
        })
        .await;
        let mut flooder = rig.client().await;
        let flood = tokio::spawn(async move {
            let payload = [0u8; 125];
            // Ends when the relay drops the connection; never reads.
            while flooder.send_ping_with(&payload).await.is_ok() {}
        });
        // The only permit is the flooder's: a second client gets in only once
        // the relay has dropped it. The idle limit (300 s) is not what frees it.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut served = false;
        while tokio::time::Instant::now() < deadline {
            let cfg = client_config(&rig.ca_pem).expect("client tls");
            let endpoint = crate::client::RelayEndpoint::parse(&rig.url()).expect("url");
            if let Ok(Ok((mut ws, _))) = tokio::time::timeout(
                Duration::from_secs(2),
                crate::client::connect_ws(&endpoint, cfg),
            )
            .await
            {
                if ws
                    .send_text(r#"["REQ","x",{"kinds":[1059]}]"#)
                    .await
                    .is_ok()
                {
                    if let Ok(Ok(Some(f))) =
                        tokio::time::timeout(Duration::from_secs(2), ws.recv()).await
                    {
                        served = String::from_utf8_lossy(&f.payload).contains("EOSE");
                    }
                }
                if served {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(served, "the permit came back after the write limit");
        flood.abort();
        rig.handle.shutdown().await;
    }

    /// A `CLOSE` to a peer that never reads is given up at its limit, so
    /// cleanup can always drop the transport.
    #[tokio::test]
    async fn a_close_to_a_peer_that_never_reads_is_given_up() {
        let (relay_side, _peer_side) = tokio::io::duplex(1);
        let mut ws = WsStream::server_over(relay_side);
        tokio::time::timeout(
            Duration::from_secs(5),
            send_close(&mut ws, Duration::from_secs(60)),
        )
        .await
        .expect("the close is bounded by CLOSE_TIMEOUT, not the write limit");
    }

    fn replay_fixture(total: usize) -> (RelayState, Vec<String>) {
        let recipient = NostrSecretKey::from_hex(&"44".repeat(32)).unwrap().public();
        let mut state = RelayState::new();
        for n in 0..total {
            state.store_and_fanout(&signed_wrap(&recipient, u8::try_from(n).unwrap()));
        }
        let ids = state.events.iter().map(|e| e.id().to_hex()).collect();
        (state, ids)
    }

    /// A paused replay whose oldest events were evicted resumes at the oldest
    /// still stored and sends exactly those, in order.
    #[test]
    fn a_replay_resumed_after_eviction_skips_what_is_gone_and_only_that() {
        let (mut state, _) = replay_fixture(REPLAY_BATCH * 2 + 5);
        let end = state.end_seq();
        let (first_batch, cursor) = state.replay_batch(&[], 0, end);
        assert_eq!(first_batch.len(), REPLAY_BATCH);
        assert_eq!(cursor, u64::try_from(REPLAY_BATCH).unwrap());
        // Evict the oldest events past the cursor while the replay waits.
        let evicted = REPLAY_BATCH + 10;
        for _ in 0..evicted {
            state.events.pop_front();
        }
        state.first_seq += u64::try_from(evicted).unwrap();
        let survivors: Vec<String> = state.events.iter().map(|e| e.id().to_hex()).collect();
        let mut got = Vec::new();
        let mut at = cursor;
        loop {
            let (batch, next) = state.replay_batch(&[], at, end);
            got.extend(batch.iter().map(|e| e.id().to_hex()));
            at = next;
            if at >= end {
                break;
            }
        }
        assert_eq!(got, survivors, "exactly the events still stored, in order");
    }

    /// One duplex-backed `REQ` against a store of `total` events, with the
    /// reader taking a few bytes at a time.
    async fn trickle_req(
        limits: RelayLimits,
        total: usize,
        stop: Option<watch::Sender<bool>>,
        stop_rx: watch::Receiver<bool>,
        stop_after: Duration,
    ) -> (Result<(), BoxError>, Duration) {
        use tokio::io::AsyncReadExt as _;
        let (state, _) = replay_fixture(total);
        let state = Arc::new(RwLock::new(state));
        let (relay_side, mut reader) = tokio::io::duplex(64);
        let mut ws = WsStream::server_over(relay_side);
        let (out_tx, _out_rx) = mpsc::channel(8);
        let overflow = Arc::new(Notify::new());
        let drain = tokio::spawn(async move {
            let mut byte = [0u8; 8];
            // Slow but steady: every write is taken well inside the write
            // limit, so only the replay's own deadline can end it.
            while reader.read(&mut byte).await.is_ok_and(|n| n > 0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        if let Some(stop) = stop {
            tokio::spawn(async move {
                tokio::time::sleep(stop_after).await;
                let _ = stop.send(true);
            });
        }
        let ctx = ConnCtx {
            state: &state,
            conn_id: 1,
            out_tx: &out_tx,
            overflow: &overflow,
            limits: &limits,
            shutdown: stop_rx,
        };
        let started = tokio::time::Instant::now();
        let result = handle_req(
            &mut ws,
            &ctx,
            &[serde_json::json!("REQ"), serde_json::json!("h")],
        )
        .await;
        drain.abort();
        (result, started.elapsed())
    }

    /// A reader that takes each write inside the write limit but reads too
    /// slowly to finish the history is given up on at the idle limit, so it
    /// cannot hold its connection permit through a long replay.
    #[tokio::test]
    async fn a_trickle_reader_is_cut_off_at_the_idle_limit() {
        let limits = RelayLimits {
            idle_timeout: Duration::from_millis(500),
            write_timeout: Duration::from_secs(30),
            ..RelayLimits::default()
        };
        let (_stop, stop_rx) = watch::channel(false);
        let (result, took) = trickle_req(limits, 200, None, stop_rx, Duration::ZERO).await;
        assert!(result.is_err(), "the replay did not finish");
        assert!(
            took < Duration::from_secs(5),
            "ended at the idle limit: {took:?}"
        );
    }

    /// A replay stops for the relay's shutdown instead of finishing.
    #[tokio::test]
    async fn a_replay_stops_for_shutdown() {
        let limits = RelayLimits {
            idle_timeout: Duration::from_secs(600),
            write_timeout: Duration::from_secs(30),
            ..RelayLimits::default()
        };
        let (stop, stop_rx) = watch::channel(false);
        let (result, took) =
            trickle_req(limits, 200, Some(stop), stop_rx, Duration::from_millis(300)).await;
        assert!(result.is_err(), "the replay did not finish");
        assert!(
            took < Duration::from_secs(5),
            "ended for shutdown: {took:?}"
        );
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
