//! A per-connection server: one child process per accepted connection.
//!
//! The server has a socket of its own. Each connection spawns the configured
//! command and pipes the socket to the child's stdin and stdout until either
//! side closes; then the child, and everything it started, is stopped. This
//! serves stateful stdio MCP servers, which must not share a process between
//! sessions.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::config::{Limits, Server, ServerKind};
use crate::proc::{self, Spawned};

/// How long, after a client stops sending, the hub keeps delivering what the
/// child still writes before it stops the child.
const HALF_CLOSE_DRAIN: Duration = Duration::from_secs(10);
/// Bytes moved between the socket and the child at a time.
const PUMP_BUFFER: usize = 16 * 1024;

/// When bytes last moved in either direction of a session.
#[derive(Debug)]
struct Activity {
    begun: Instant,
    last_ms: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Self {
            begun: Instant::now(),
            last_ms: AtomicU64::new(0),
        }
    }

    fn touch(&self) {
        let ms = u64::try_from(self.begun.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_ms.store(ms, Ordering::Relaxed);
    }

    fn last(&self) -> Duration {
        Duration::from_millis(self.last_ms.load(Ordering::Relaxed))
    }

    /// Finishes once nothing has moved for `idle`; never, without a limit.
    async fn expired(&self, idle: Option<Duration>) {
        let Some(idle) = idle else {
            return std::future::pending().await;
        };
        loop {
            let seen = self.last();
            let due = tokio::time::Instant::from_std(self.begun + seen + idle);
            tokio::time::sleep_until(due).await;
            if self.last() == seen {
                return;
            }
        }
    }
}

/// Copies `reader` to `writer` until either ends, noting each movement.
async fn pump<R, W>(reader: &mut R, writer: &mut W, activity: &Activity)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; PUMP_BUFFER];
    loop {
        let n = match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        activity.touch();
        if writer.write_all(&buffer[..n]).await.is_err() || writer.flush().await.is_err() {
            return;
        }
        activity.touch();
    }
}

/// A configured per-connection server and its counters.
#[derive(Debug)]
pub(crate) struct PerConnection {
    server: Server,
    max: usize,
    grace: Duration,
    state_dir: Option<PathBuf>,
    slots: Arc<Semaphore>,
    refused: AtomicU64,
    served: AtomicU64,
}

impl PerConnection {
    pub(crate) fn new(server: Server, limits: &Limits, state_dir: Option<PathBuf>) -> Self {
        let max = match server.kind {
            ServerKind::PerConnection { max_connections } => max_connections,
            ServerKind::Resident => 1,
        };
        Self {
            server,
            max,
            grace: limits.stop_grace(),
            state_dir,
            slots: Arc::new(Semaphore::new(max)),
            refused: AtomicU64::new(0),
            served: AtomicU64::new(0),
        }
    }

    fn active(&self) -> usize {
        self.max.saturating_sub(self.slots.available_permits())
    }

    /// The server's state for `/healthz`.
    pub(crate) fn health_json(&self) -> Value {
        json!({
            "name": self.server.name,
            "kind": "per_connection",
            "active": self.active(),
            "max_connections": self.max,
            "served": self.served.load(Ordering::Relaxed),
            "refused": self.refused.load(Ordering::Relaxed),
        })
    }

    /// Waits until no session is left, or `limit` passes. True if none is.
    pub(crate) async fn wait_idle(&self, limit: Duration) -> bool {
        let all = u32::try_from(self.max).unwrap_or(u32::MAX);
        tokio::time::timeout(limit, self.slots.acquire_many(all))
            .await
            .is_ok()
    }

    /// Accepts connections until `shutdown` changes. A connection over the
    /// cap is closed at once, before anything is started for it.
    pub(crate) async fn serve(
        self: Arc<Self>,
        listener: UnixListener,
        shutdown: watch::Receiver<bool>,
    ) {
        let mut stop = shutdown.clone();
        loop {
            let stream = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(error) => {
                        tracing::warn!(server = %self.server.name, kind = ?error.kind(), "accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
                _ = stop.changed() => return,
            };
            if let Ok(permit) = Arc::clone(&self.slots).try_acquire_owned() {
                self.served.fetch_add(1, Ordering::Relaxed);
                let this = Arc::clone(&self);
                let shutdown = shutdown.clone();
                tokio::spawn(async move { this.session(stream, permit, shutdown).await });
            } else {
                self.refused.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(server = %self.server.name, max = self.max, "connection refused: at the cap");
                drop(stream);
            }
        }
    }

    async fn session(
        &self,
        stream: UnixStream,
        _permit: OwnedSemaphorePermit,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let started = Instant::now();
        let Spawned {
            mut child,
            pid,
            stdin,
            mut stdout,
            stderr_task,
        } = match proc::spawn(&self.server, self.state_dir.as_deref()) {
            Ok(spawned) => spawned,
            Err(error) => {
                tracing::warn!(server = %self.server.name, %error, "session not started");
                return;
            }
        };
        tracing::info!(server = %self.server.name, pid, "session started");
        let (mut from_client, mut to_client) = stream.into_split();
        let activity = Activity::new();
        {
            // The child's stdin lives inside `up`, so it closes the moment the
            // client stops sending, whether by half-close or by leaving.
            let up = async {
                let mut stdin = stdin;
                pump(&mut from_client, &mut stdin, &activity).await;
            };
            let down = pump(&mut stdout, &mut to_client, &activity);
            tokio::pin!(up, down);
            tokio::select! {
                () = &mut up => {
                    // End of input has reached the child. A client that
                    // half-closed (`socat`, `nc -N`) still waits for the
                    // answer, so keep delivering until the child ends.
                    let _ = tokio::time::timeout(HALF_CLOSE_DRAIN, &mut down).await;
                }
                () = &mut down => {}
                _ = child.wait() => {
                    // Let what the child wrote last reach the client.
                    let _ = tokio::time::timeout(self.grace, &mut down).await;
                }
                () = activity.expired(self.server.idle_timeout) => {
                    tracing::info!(server = %self.server.name, pid, "idle session closed");
                }
                _ = shutdown.changed() => {}
            }
        }
        let _ = to_client.shutdown().await;
        // The child's stdin is already closed: end of input is the polite
        // request, and the only one that reaches a process outside the
        // child's group.
        proc::stop(&mut child, pid, self.grace).await;
        let _ = tokio::time::timeout(self.grace, stderr_task).await;
        tracing::info!(
            server = %self.server.name,
            pid,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "session ended"
        );
    }
}
