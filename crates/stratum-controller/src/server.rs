//! Server start-up, shared state and shutdown.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use stratum_node_core::DidNostr;
use stratum_signer::NodeSigner;
use stratum_store::Store;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::backup::BackupStage;
use crate::boot::{self, BootError, OverrideScope, Runtime};
use crate::clock::{Clock, SystemClock};
use crate::listener::{
    Connection, Limited, MAX_CONNECTIONS, REQUEST_BODY_TIMEOUT, REQUEST_HEAD_TIMEOUT,
};

/// Options for [`start`].
#[derive(Debug, Clone)]
pub struct ServeOptions {
    state_dir: PathBuf,
    listen: Option<SocketAddr>,
    override_scope: OverrideScope,
    clock: Arc<dyn Clock>,
    image_digests: Option<BTreeMap<String, String>>,
    backup_fault: Option<BackupStage>,
    head_timeout: Duration,
    body_timeout: Duration,
}

impl ServeOptions {
    /// Serves the state directory `state_dir` with the system clock, the
    /// configured (or default) listen address and no image digests.
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            listen: None,
            override_scope: OverrideScope::LoopbackOnly,
            clock: Arc::new(SystemClock),
            image_digests: None,
            backup_fault: None,
            head_timeout: REQUEST_HEAD_TIMEOUT,
            body_timeout: REQUEST_BODY_TIMEOUT,
        }
    }

    /// Overrides the listen address (for tests and port forwarding). It must
    /// still be a loopback address unless
    /// [`with_bind_private_network`](Self::with_bind_private_network) is set.
    #[must_use]
    pub fn with_listen(mut self, addr: SocketAddr) -> Self {
        self.listen = Some(addr);
        self
    }

    /// Asserts that the network namespace is private, so that the address
    /// given to [`with_listen`](Self::with_listen) may be a non-loopback
    /// address such as `0.0.0.0:7460`. Off by default.
    ///
    /// This exists for containers: a port published by the container runtime
    /// is forwarded to the container's own interface, never to its loopback
    /// address, so a daemon bound to loopback inside the container cannot be
    /// reached. Set it only where the port is not reachable from other
    /// machines, for example a container whose port is published on the
    /// host's loopback address alone (`127.0.0.1:7460:7460`).
    ///
    /// It changes nothing else. The `Host` header must still be a loopback
    /// name or literal, `Origin` must still match it, and the security
    /// headers, body cap and authentication are unchanged. It has no effect
    /// without a [`with_listen`](Self::with_listen) override: the configured
    /// `listen.address` is always required to be loopback. A non-loopback
    /// bind is logged at `warn` level when the server starts.
    #[must_use]
    pub fn with_bind_private_network(mut self) -> Self {
        self.override_scope = OverrideScope::PrivateNetwork;
        self
    }

    /// Replaces the clock.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Sets the image digests `/readyz` reports; `None` reports `null`.
    #[must_use]
    pub fn with_image_digests(mut self, digests: Option<BTreeMap<String, String>>) -> Self {
        self.image_digests = digests;
        self
    }

    /// Makes every backup fail at `stage`. For tests of the interrupted-run
    /// guarantee only.
    #[must_use]
    pub fn with_backup_fault(mut self, stage: BackupStage) -> Self {
        self.backup_fault = Some(stage);
        self
    }

    /// Replaces the deadlines for reading a request head and a request body,
    /// [`REQUEST_HEAD_TIMEOUT`](crate::REQUEST_HEAD_TIMEOUT) and
    /// [`REQUEST_BODY_TIMEOUT`](crate::REQUEST_BODY_TIMEOUT) by default. For
    /// tests of the deadlines, which would otherwise wait ten seconds; the
    /// `stratumd` binary always uses the defaults.
    #[must_use]
    pub fn with_read_timeouts(mut self, head: Duration, body: Duration) -> Self {
        self.head_timeout = head;
        self.body_timeout = body;
        self
    }

    /// Returns the state directory.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }
}

/// The store and runtime state, guarded together so every request sees one
/// consistent view.
#[derive(Debug)]
pub(crate) struct Core {
    pub(crate) store: Store,
    pub(crate) runtime: Runtime,
}

/// State shared by every request handler.
#[derive(Debug)]
pub(crate) struct AppInner {
    core: Mutex<Core>,
    pub(crate) signer: NodeSigner,
    pub(crate) node_did: DidNostr,
    pub(crate) state_dir: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) image_digests: Option<BTreeMap<String, String>>,
    pub(crate) backup_fault: Option<BackupStage>,
    pub(crate) max_body: usize,
    /// Deadline for reading a request body before authentication.
    pub(crate) body_timeout: Duration,
}

/// Cheap handle on [`AppInner`].
#[derive(Debug, Clone)]
pub(crate) struct App(pub(crate) Arc<AppInner>);

impl App {
    /// Locks the core. A panic while holding the lock cannot leave the store
    /// inconsistent (every write is one SQLite transaction), so a poisoned
    /// lock is taken over.
    pub(crate) fn core(&self) -> MutexGuard<'_, Core> {
        self.0.core.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::ops::Deref for App {
    type Target = AppInner;

    fn deref(&self) -> &AppInner {
        &self.0
    }
}

/// Why the server stopped with an error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The HTTP server failed.
    #[error("http server failed")]
    Io(#[source] std::io::Error),
    /// The server task ended abnormally.
    #[error("server task ended abnormally")]
    Task,
}

/// A running server.
#[derive(Debug)]
pub struct ServerHandle {
    addr: SocketAddr,
    node_did: DidNostr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl ServerHandle {
    /// Returns the address the listener is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns this node's DID.
    pub fn node_did(&self) -> DidNostr {
        self.node_did
    }

    /// Stops accepting connections, lets in-flight requests finish and waits
    /// for the server to stop.
    ///
    /// # Errors
    ///
    /// [`ServeError`] when the server had failed.
    pub async fn shutdown(mut self) -> Result<(), ServeError> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.wait().await
    }

    /// Waits for the server to stop on its own.
    ///
    /// # Errors
    ///
    /// [`ServeError`] when the server failed.
    pub async fn wait(self) -> Result<(), ServeError> {
        match self.task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(ServeError::Io(err)),
            Err(_) => Err(ServeError::Task),
        }
    }
}

/// Boots the state directory and starts serving on loopback (or, with
/// [`ServeOptions::with_bind_private_network`], on the given override
/// address).
///
/// The boot sequence runs on a blocking thread; the listener is bound only
/// after it succeeds, so a refused start binds nothing.
///
/// # Errors
///
/// A [`BootError`] naming the step that refused.
pub async fn start(options: ServeOptions) -> Result<ServerHandle, BootError> {
    let now = options.clock.now();
    let state_dir = options.state_dir.clone();
    let listen = options.listen;
    let scope = options.override_scope;
    let booted = tokio::task::spawn_blocking(move || boot::boot(&state_dir, listen, scope, now))
        .await
        .map_err(|_| BootError::Interrupted)??;
    let max_body =
        usize::try_from(booted.runtime.running.config().max_body_bytes()).unwrap_or(usize::MAX);
    let node_did = booted.signer.node_did();
    let listener = tokio::net::TcpListener::bind(booted.listen)
        .await
        .map_err(BootError::Bind)?;
    let addr = listener.local_addr().map_err(BootError::Bind)?;
    if !addr.ip().is_loopback() {
        tracing::warn!(
            %addr,
            "listening on a non-loopback address; the caller has asserted that the network is private and the port is published only on the host's loopback address"
        );
    }
    let app = App(Arc::new(AppInner {
        core: Mutex::new(Core {
            store: booted.store,
            runtime: booted.runtime,
        }),
        signer: booted.signer,
        node_did,
        state_dir: options.state_dir,
        clock: options.clock,
        image_digests: options.image_digests,
        backup_fault: options.backup_fault,
        max_body,
        body_timeout: options.body_timeout,
    }));
    let router = crate::api::router(app).into_make_service_with_connect_info::<Connection>();
    let listener = Limited::new(listener, MAX_CONNECTIONS, options.head_timeout);
    let (tx, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = rx.await;
            })
            .await
    });
    tracing::info!(%addr, node = %node_did, "stratumd listening");
    Ok(ServerHandle {
        addr,
        node_did,
        shutdown: Some(tx),
        task,
    })
}
