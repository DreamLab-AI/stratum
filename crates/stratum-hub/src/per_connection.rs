//! A per-connection server: one child process per accepted connection.
//!
//! The server has a socket of its own. Each connection spawns the configured
//! command and pipes the socket to the child's stdin and stdout until either
//! side closes; then the child, and everything it started, is stopped. This
//! serves stateful stdio MCP servers, which must not share a process between
//! sessions.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::config::{Limits, Server, ServerKind};
use crate::proc::{self, Spawned};

/// A configured per-connection server and its counters.
#[derive(Debug)]
pub(crate) struct PerConnection {
    server: Server,
    max: usize,
    grace: Duration,
    slots: Arc<Semaphore>,
    refused: AtomicU64,
    served: AtomicU64,
}

impl PerConnection {
    pub(crate) fn new(server: Server, limits: &Limits) -> Self {
        let max = match server.kind {
            ServerKind::PerConnection { max_connections } => max_connections,
            ServerKind::Resident => 1,
        };
        Self {
            server,
            max,
            grace: limits.stop_grace(),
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
            stdout,
        } = match proc::spawn(&self.server) {
            Ok(spawned) => spawned,
            Err(error) => {
                tracing::warn!(server = %self.server.name, %error, "session not started");
                return;
            }
        };
        tracing::info!(server = %self.server.name, pid, "session started");
        let (mut from_client, mut to_client) = stream.into_split();
        let mut stdin = stdin;
        let mut stdout = stdout;
        {
            let up = tokio::io::copy(&mut from_client, &mut stdin);
            let down = tokio::io::copy(&mut stdout, &mut to_client);
            tokio::pin!(up, down);
            tokio::select! {
                _ = &mut up => {}
                _ = &mut down => {}
                _ = child.wait() => {
                    // Let what the child wrote last reach the client.
                    let _ = tokio::time::timeout(self.grace, &mut down).await;
                }
                _ = shutdown.changed() => {}
            }
        }
        let _ = to_client.shutdown().await;
        // End of input is the polite request, and the only one that reaches a
        // process outside the child's group.
        drop(stdin);
        proc::stop(&mut child, pid, self.grace).await;
        tracing::info!(
            server = %self.server.name,
            pid,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "session ended"
        );
    }
}
