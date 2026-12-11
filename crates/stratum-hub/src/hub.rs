//! Starting the hub: binding the sockets and running the services.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::config::{Config, ServerKind};
use crate::http::{self, HttpState};
use crate::per_connection::PerConnection;
use crate::proc;
use crate::resident::Resident;
use crate::socket::{Binder, StartError};

/// Longest `shutdown` waits for open sessions to end on their own, beyond
/// each child's own stop grace.
const SESSION_DRAIN: Duration = Duration::from_secs(10);

/// The hub, ready to start.
///
/// # Examples
///
/// ```
/// use stratum_hub::{Config, Hub};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let dir = tempfile::tempdir()?;
/// let config = Config::parse(&format!(
///     "socket_dir = {:?}\n\
///      [[server]]\n\
///      name = \"echo\"\n\
///      kind = \"per_connection\"\n\
///      command = \"/bin/cat\"\n",
///     dir.path().display().to_string(),
/// ))?;
/// let hub = Hub::start(&config)?;
/// assert_eq!(hub.socket_paths().len(), 1);
/// hub.shutdown().await;
/// # Ok(())
/// # }
/// # tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(run())?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Hub;

impl Hub {
    /// Binds every socket in `config` and starts serving.
    ///
    /// Must be called from within a Tokio runtime, which runs the services.
    ///
    /// Returns once the sockets are listening. Resident children start in the
    /// background; a failure to start one shows in `/healthz` and is retried
    /// with back-off on the next request.
    ///
    /// # Errors
    ///
    /// A [`StartError`] if the socket directory is unsafe, a socket cannot be
    /// created or given to `socket_owner`, or another process already serves
    /// a socket's path. Sockets created before the failure are removed.
    pub fn start(config: &Config) -> Result<HubHandle, StartError> {
        if config.socket_owner.is_none() && config.socket_mode & 0o077 != 0 {
            tracing::warn!("no socket_owner: every host account the mode admits can connect");
        }
        // Refused before any socket exists: a server that cannot run as its
        // user must not leave the hub half up.
        for server in &config.servers {
            proc::resolve_identity(server).map_err(|reason| StartError::Identity {
                server: server.name.clone(),
                reason,
            })?;
        }
        let mut binder = Binder::prepare(config)?;
        let mut sockets = Vec::new();
        let state_dir = proc::state_dir(std::env::var("STATE_DIRECTORY").ok().as_deref());
        match bind_all(config, state_dir.as_deref(), &mut binder, &mut sockets) {
            Ok(bound) => {
                let lock = binder.finish();
                Ok(run(config, state_dir.as_deref(), bound, sockets, lock))
            }
            Err(error) => {
                for path in &sockets {
                    let _ = std::fs::remove_file(path);
                }
                binder.finish();
                Err(error)
            }
        }
    }
}

struct Bound {
    resident: Option<tokio::net::UnixListener>,
    per_connection: Vec<(Arc<PerConnection>, tokio::net::UnixListener)>,
}

fn bind_all(
    config: &Config,
    state_dir: Option<&Path>,
    binder: &mut Binder,
    sockets: &mut Vec<PathBuf>,
) -> Result<Bound, StartError> {
    let mut resident = None;
    if config
        .servers
        .iter()
        .any(|s| matches!(s.kind, ServerKind::Resident))
    {
        let path = config.resident_socket();
        resident = Some(binder.bind(&path)?);
        sockets.push(path);
    }
    let mut per_connection = Vec::new();
    for server in &config.servers {
        if matches!(server.kind, ServerKind::PerConnection { .. }) {
            let path = config.socket_dir.join(format!("{}.sock", server.name));
            let listener = binder.bind(&path)?;
            sockets.push(path);
            per_connection.push((
                Arc::new(PerConnection::new(
                    server.clone(),
                    &config.limits,
                    state_dir.map(Path::to_path_buf),
                )),
                listener,
            ));
        }
    }
    Ok(Bound {
        resident,
        per_connection,
    })
}

fn run(
    config: &Config,
    state_dir: Option<&Path>,
    bound: Bound,
    sockets: Vec<PathBuf>,
    lock: crate::socket::InstanceLock,
) -> HubHandle {
    let (stop, shutdown) = watch::channel(false);
    let mut tasks = Vec::new();

    let residents: BTreeMap<String, Arc<Resident>> = config
        .servers
        .iter()
        .filter(|s| matches!(s.kind, ServerKind::Resident))
        .map(|s| {
            (
                s.name.clone(),
                Arc::new(Resident::new(
                    s.clone(),
                    config.limits.clone(),
                    state_dir.map(Path::to_path_buf),
                )),
            )
        })
        .collect();

    let per_connection: Vec<Arc<PerConnection>> = bound
        .per_connection
        .iter()
        .map(|(service, _)| Arc::clone(service))
        .collect();

    if let Some(listener) = bound.resident {
        for resident in residents.values() {
            let resident = Arc::clone(resident);
            tokio::spawn(async move { resident.warm_up().await });
        }
        let state = Arc::new(HttpState {
            residents: residents.clone(),
            per_connection: per_connection.clone(),
            limits: config.limits.clone(),
        });
        tasks.push(tokio::spawn(http::serve(listener, state, shutdown.clone())));
    }
    for (service, listener) in bound.per_connection {
        tasks.push(tokio::spawn(service.serve(listener, shutdown.clone())));
    }
    tracing::info!(
        resident = residents.len(),
        per_connection = per_connection.len(),
        "hub listening"
    );
    HubHandle {
        stop,
        tasks,
        residents: residents.into_values().collect(),
        per_connection,
        sockets,
        grace: config.limits.stop_grace(),
        _lock: lock,
    }
}

/// A running hub. Dropping it without calling [`HubHandle::shutdown`] leaves
/// the sockets in place and the services running until the runtime ends.
#[derive(Debug)]
pub struct HubHandle {
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
    residents: Vec<Arc<Resident>>,
    per_connection: Vec<Arc<PerConnection>>,
    sockets: Vec<PathBuf>,
    grace: Duration,
    // Held for the hub's life; released when the handle is dropped.
    _lock: crate::socket::InstanceLock,
}

impl HubHandle {
    /// The socket files the hub created.
    #[must_use]
    pub fn socket_paths(&self) -> &[PathBuf] {
        &self.sockets
    }

    /// The resident listener's socket, if any resident server is configured.
    #[must_use]
    pub fn resident_socket(&self) -> Option<&Path> {
        self.sockets.iter().map(PathBuf::as_path).find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("stratum-hub-"))
        })
    }

    /// Stops accepting, ends every session, stops every child and its process
    /// group, and removes the sockets.
    ///
    /// A child that ignores its stop is killed after the configured grace; no
    /// process the hub started outlives this call, except a process outside a
    /// child's group that the child itself started (see the crate's security
    /// notes on `docker exec`).
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for task in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        }
        for path in &self.sockets {
            let _ = std::fs::remove_file(path);
        }
        for resident in &self.residents {
            resident.shutdown().await;
        }
        for service in &self.per_connection {
            if !service.wait_idle(SESSION_DRAIN + self.grace * 3).await {
                tracing::warn!("sessions still open at shutdown");
            }
        }
    }
}
