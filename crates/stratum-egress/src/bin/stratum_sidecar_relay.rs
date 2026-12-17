//! `stratum-sidecar-relay`: host-side relay from Unix sockets to a fixed set
//! of sidecar endpoints, for `network_mode: none` workspace containers.
//!
//! It binds one socket per sidecar port, `<socket_dir>/<name>-<port>.sock`,
//! and forwards every connection to exactly one configured target. Nothing a
//! workspace sends can choose the destination, so the relay grants reach to
//! the listed sidecars and nothing else. Two kinds of target:
//!
//! - `connect = "host:port"`: a TCP address the host reaches (a published
//!   port, the host's own LAN address).
//! - `container = "<name>"` with `container_port`: the port on the
//!   container's own loopback, reached by connecting from inside that
//!   container's network namespace. The container's PID is looked up through
//!   the Docker API and checked again on every connection, so a restarted
//!   container is followed without restarting the relay. This needs root.
//!
//! The config (`/etc/stratum/sidecars.toml`) holds the node's addresses and
//! is not part of the repository:
//!
//! ```toml
//! socket_dir = "/var/lib/stratum-sidecars"
//! docker_socket = "/var/run/docker.sock"   # for container targets
//! socket_owner = 327675                    # the workspace user as the host sees it
//! socket_mode = "600"
//! idle_timeout_secs = 3600                 # a relayed stream quiet this long is closed
//!
//! [[sidecar]]
//! name = "shared-docs"
//! port = 8097
//! connect = "127.0.0.1:8097"
//!
//! [[sidecar]]
//! name = "shared-catalogue"
//! port = 9720
//! container = "catalogue"
//! container_port = 9720
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::net::{SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stratum_egress::proxy::tunnel;

use anyhow::{bail, Context, Result};
use clap::Parser;
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::Semaphore;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Relayed connections served at once, across every sidecar socket. Each
/// holds two descriptors.
const MAX_CONNECTIONS: usize = 512;
/// Connects into a container's network namespace in flight at once. Each is
/// a blocking-pool task that starts a thread of its own.
const MAX_NETNS_CONNECTS: usize = 64;
/// The lock file in the socket directory: one relay per directory.
const INSTANCE_LOCK: &str = ".sidecar-relay.lock";
/// The default for `idle_timeout_secs`.
const DEFAULT_IDLE_SECS: u64 = 3600;
/// Pause after a failed `accept`, so a descriptor shortage is waited out
/// rather than spun on at full CPU.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
/// Time allowed for the whole Docker inspect call.
const DOCKER_TIMEOUT: Duration = Duration::from_secs(10);
/// Most bytes read from the Docker socket for one inspect answer. The
/// container's JSON is tens of kilobytes.
const DOCKER_ANSWER_CAP: u64 = 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    name = "stratum-sidecar-relay",
    about = "Relay workspace sidecar sockets to fixed sidecar endpoints"
)]
struct Args {
    /// The relay config.
    #[arg(long, default_value = "/etc/stratum/sidecars.toml")]
    config: PathBuf,
    /// Check the config and print the sockets it would bind, then exit.
    #[arg(long)]
    check: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    socket_dir: PathBuf,
    #[serde(default = "default_docker")]
    docker_socket: PathBuf,
    /// The host uid that owns each socket: the workspace worker's user as
    /// the host sees it (the tenant daemon maps 65532 to it). With the mode
    /// below, only that user and root can connect; another account on the
    /// host cannot use the relay to reach a sidecar.
    socket_owner: Option<u32>,
    /// Socket permissions, octal; `600` with `socket_owner`.
    #[serde(default = "default_mode")]
    socket_mode: String,
    /// Seconds a relayed stream may carry no byte in either direction before
    /// it is closed. At least 1; default 3600.
    #[serde(default = "default_idle")]
    idle_timeout_secs: u64,
    #[serde(default)]
    sidecar: Vec<Sidecar>,
}

fn default_mode() -> String {
    "600".to_owned()
}

fn default_idle() -> u64 {
    DEFAULT_IDLE_SECS
}

fn default_docker() -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sidecar {
    name: String,
    port: u16,
    #[serde(default)]
    connect: Option<String>,
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    container_port: Option<u16>,
}

#[derive(Debug, Clone)]
enum Target {
    Tcp(String),
    Netns { container: String, port: u16 },
}

impl Sidecar {
    fn target(&self) -> Result<Target> {
        let valid = !self.name.is_empty()
            && self.name.len() <= 63
            && self
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            bail!(
                "sidecar {:?}: the name must be a single DNS label",
                self.name
            );
        }
        // The resident hub has a separate instance lock in the same directory.
        // Its sockets must never be treated as stale relay listeners.
        if self.name.eq_ignore_ascii_case("stratum-hub") {
            bail!("stratum-hub is reserved for the resident hub");
        }
        if self.port == 0 || self.container_port == Some(0) {
            bail!("sidecar ports must be non-zero");
        }
        match (&self.connect, &self.container, self.container_port) {
            (Some(addr), None, None) => {
                let valid = addr.parse::<SocketAddr>().is_ok_and(|a| a.port() != 0)
                    || addr.rsplit_once(':').is_some_and(|(host, port)| {
                        !host.is_empty()
                            && host
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                            && port.parse::<u16>().is_ok_and(|p| p != 0)
                    });
                if !valid {
                    bail!("expected a TCP host and non-zero port");
                }
                Ok(Target::Tcp(addr.clone()))
            }
            (None, Some(c), Some(p)) => {
                if !c.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                    || !c
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                {
                    bail!("expected a container name or ID");
                }
                Ok(Target::Netns {
                    container: c.clone(),
                    port: p,
                })
            }
            _ => bail!(
                "sidecar {}-{}: give either `connect` or `container` with `container_port`",
                self.name,
                self.port
            ),
        }
    }

    fn socket(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}-{}.sock", self.name, self.port))
    }
}

/// A container's PID and full ID, as last resolved.
#[derive(Debug, Clone)]
struct Resolved {
    pid: u32,
    id: String,
}

#[derive(Debug, Default)]
struct PidCache(Mutex<BTreeMap<String, Resolved>>);

/// What every connection of the process shares.
#[derive(Debug)]
struct Shared {
    cache: PidCache,
    docker: PathBuf,
    /// Bounds concurrent relayed connections.
    connections: Arc<Semaphore>,
    /// Bounds concurrent netns connects.
    netns: Semaphore,
    idle: Duration,
}

/// The container's network namespace was not the one resolved: the PID was
/// recycled, or the container restarted. The cached PID is dropped and the
/// container looked up again.
#[derive(Debug)]
struct StaleNetns;

impl std::fmt::Display for StaleNetns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the process is no longer the container")
    }
}

impl std::error::Error for StaleNetns {}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let text = fs::read_to_string(&args.config)
        .with_context(|| format!("read {}", args.config.display()))?;
    let config: Config =
        toml::from_str(&text).with_context(|| format!("parse {}", args.config.display()))?;
    if config.idle_timeout_secs == 0 {
        bail!("idle_timeout_secs must be at least 1");
    }
    let mode = u32::from_str_radix(config.socket_mode.trim_start_matches("0o"), 8)
        .with_context(|| format!("socket_mode {:?} is not octal", config.socket_mode))?;
    if mode > 0o777 {
        bail!("socket_mode exceeds 0777");
    }
    let mut seen = BTreeSet::new();
    let mut plan = Vec::new();
    for sc in &config.sidecar {
        let target = sc.target()?;
        if !seen.insert((sc.name.to_ascii_lowercase(), sc.port)) {
            bail!("sidecar {}-{} is listed twice", sc.name, sc.port);
        }
        plan.push((sc.clone(), target));
    }
    if args.check {
        for (sc, t) in &plan {
            writeln!(
                std::io::stdout().lock(),
                "{} -> {t:?}",
                sc.socket(&config.socket_dir).display()
            )?;
        }
        return Ok(());
    }
    // Before the first socket is bound: a stop at any later time is held until
    // the wait below, so it never leaves the socket files behind.
    let mut stop = stratum_egress::StopSignals::install()?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(&config.socket_dir)
        .with_context(|| format!("create {}", config.socket_dir.display()))?;
    let meta = config.socket_dir.symlink_metadata()?;
    if !meta.is_dir()
        || (meta.uid() != 0 && meta.uid() != rustix::process::geteuid().as_raw())
        || meta.mode() & 0o022 != 0
    {
        bail!("expected a real socket directory owned by root or the relay user without group or other write access");
    }
    // Before any socket path is touched, one lock for the whole directory:
    // a second relay must not unlink the sockets a running one serves. Held
    // past the removal of the sockets at the end of `main`.
    let _lock = stratum_instance_lock::InstanceLock::acquire_or_exit(
        &config.socket_dir.join(INSTANCE_LOCK),
    )?;
    // Preflight all paths before replacing any previous listener.
    for (sc, _) in &plan {
        let path = sc.socket(&config.socket_dir);
        match path.symlink_metadata() {
            Ok(m) if !m.file_type().is_socket() => {
                bail!("refusing to replace non-socket {}", path.display())
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    if config.socket_owner.is_none() && mode & 0o077 != 0 {
        tracing::warn!("no socket_owner: every host account can connect to the sidecar sockets");
    }
    let shared = Arc::new(Shared {
        cache: PidCache::default(),
        docker: config.docker_socket.clone(),
        connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        netns: Semaphore::new(MAX_NETNS_CONNECTS),
        idle: Duration::from_secs(config.idle_timeout_secs),
    });
    let mut bound = BoundSockets::default();
    let mut tasks = Vec::new();
    for (sc, target) in plan {
        let path = sc.socket(&config.socket_dir);
        if path.symlink_metadata().is_ok() {
            fs::remove_file(&path).with_context(|| format!("remove stale {}", path.display()))?;
        }
        let listener =
            UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
        bound.track(&path)?;
        // Mode first, while this process still owns the socket: after the
        // chown it would need CAP_FOWNER to change it.
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        // Each socket belongs to the workspace user alone (and root).
        if let Some(uid) = config.socket_owner {
            std::os::unix::fs::chown(&path, Some(uid), None)
                .with_context(|| format!("chown {} to {uid}", path.display()))?;
        }
        tracing::info!(socket = %path.display(), ?target, "relay listening");
        let shared = Arc::clone(&shared);
        let label = format!("{}-{}", sc.name, sc.port);
        tasks.push(tokio::spawn(accept_loop(listener, target, label, shared)));
    }
    stop.wait().await;
    Ok(())
}

// Drop before releasing the directory lock, including on partial startup.
// A replacement at the same path belongs to somebody else.
#[derive(Default)]
struct BoundSockets(Vec<(PathBuf, u64, u64)>);
impl BoundSockets {
    fn track(&mut self, path: &Path) -> Result<()> {
        let meta = path.symlink_metadata()?;
        self.0.push((path.to_owned(), meta.dev(), meta.ino()));
        Ok(())
    }
}
impl Drop for BoundSockets {
    fn drop(&mut self) {
        for (path, dev, ino) in &self.0 {
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket() && (m.dev(), m.ino()) == (*dev, *ino))
            {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Accepts on one sidecar socket for ever. An `accept` error is transient
/// (typically descriptor exhaustion): it is logged and the loop pauses, so
/// it does not spin. Over the connection cap the new client is dropped.
async fn accept_loop(listener: UnixListener, target: Target, label: String, shared: Arc<Shared>) {
    loop {
        let client = match listener.accept().await {
            Ok((client, _)) => client,
            Err(err) => {
                tracing::warn!(sidecar = %label, error = %err, "accept failed; retrying");
                tokio::time::sleep(ACCEPT_BACKOFF).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&shared.connections).try_acquire_owned() else {
            tracing::warn!(sidecar = %label, cap = MAX_CONNECTIONS, "relay at its connection cap; client dropped");
            continue;
        };
        let target = target.clone();
        let shared = Arc::clone(&shared);
        let label = label.clone();
        tokio::spawn(async move {
            let _permit = permit;
            match connect(&target, &shared).await {
                Ok(upstream) => tunnel(client, upstream, shared.idle).await,
                Err(e) => {
                    tracing::warn!(sidecar = %label, error = %format!("{e:#}"), "upstream connect failed");
                }
            }
        });
    }
}

async fn connect(target: &Target, shared: &Shared) -> Result<TcpStream> {
    match target {
        Target::Tcp(addr) => {
            let addr = addr.clone();
            let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr.as_str()))
                .await
                .with_context(|| format!("{addr}: timed out"))?
                .with_context(|| addr.clone())?;
            Ok(stream)
        }
        Target::Netns { container, port } => {
            let port = *port;
            // Two goes at most: the second follows a container that
            // restarted or a recycled PID, with a fresh look-up.
            for attempt in 0..2 {
                let resolved = resolve(
                    container,
                    shared,
                    if attempt == 0 {
                        Lookup::Cached
                    } else {
                        Lookup::Fresh
                    },
                )
                .await?;
                let permit = shared.netns.acquire().await.context("netns limit")?;
                let outcome = tokio::task::spawn_blocking(move || {
                    connect_in_netns(Path::new("/proc"), resolved.pid, &resolved.id, port)
                })
                .await
                .context("netns connect task")?;
                drop(permit);
                match outcome {
                    Ok(std_stream) => {
                        std_stream.set_nonblocking(true)?;
                        return Ok(TcpStream::from_std(std_stream)?);
                    }
                    Err(e) if attempt == 0 && e.downcast_ref::<StaleNetns>().is_some() => {
                        tracing::info!(container = %container, "container PID is stale; looking it up again");
                    }
                    Err(e) => return Err(e),
                }
            }
            bail!("container {container}: its PID changed twice while connecting")
        }
    }
}

/// Whether [`resolve`] may use the cached PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lookup {
    Cached,
    Fresh,
}

/// The cached PID if it still belongs to the container; otherwise (or when
/// `lookup` is `Fresh`) asks Docker again.
async fn resolve(container: &str, shared: &Shared, lookup: Lookup) -> Result<Resolved> {
    if lookup == Lookup::Cached {
        let cached = shared
            .cache
            .0
            .lock()
            .expect("pid cache")
            .get(container)
            .cloned();
        if let Some(r) = cached {
            let cgroup = fs::read_to_string(format!("/proc/{}/cgroup", r.pid)).unwrap_or_default();
            if cgroup.contains(&r.id) {
                return Ok(r);
            }
        }
    }
    let found = inspect(container, &shared.docker).await?;
    shared
        .cache
        .0
        .lock()
        .expect("pid cache")
        .insert(container.to_owned(), found.clone());
    Ok(found)
}

/// `GET /containers/<name>/json` over the Docker socket: `State.Pid`, `Id`.
/// The whole call takes at most [`DOCKER_TIMEOUT`] and the answer is read up
/// to [`DOCKER_ANSWER_CAP`] bytes.
async fn inspect(container: &str, docker: &Path) -> Result<Resolved> {
    let valid = container
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        bail!("container name {container:?} is not valid");
    }
    tokio::time::timeout(DOCKER_TIMEOUT, inspect_unbounded(container, docker))
        .await
        .with_context(|| {
            format!("container {container}: the Docker socket did not answer in time")
        })?
}

async fn inspect_unbounded(container: &str, docker: &Path) -> Result<Resolved> {
    let mut s = UnixStream::connect(docker)
        .await
        .with_context(|| format!("connect {}", docker.display()))?;
    let req = format!("GET /containers/{container}/json HTTP/1.0\r\nHost: docker\r\n\r\n");
    s.write_all(req.as_bytes()).await?;
    let mut buf = Vec::new();
    (&mut s)
        .take(DOCKER_ANSWER_CAP + 1)
        .read_to_end(&mut buf)
        .await?;
    if u64::try_from(buf.len()).map_or(true, |n| n > DOCKER_ANSWER_CAP) {
        bail!("container {container}: the Docker answer is over {DOCKER_ANSWER_CAP} bytes");
    }
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .context("malformed Docker answer")?;
    if !head.starts_with("HTTP/1.0 200") && !head.starts_with("HTTP/1.1 200") {
        bail!(
            "container {container}: {}",
            head.lines().next().unwrap_or("")
        );
    }
    let v: serde_json::Value = serde_json::from_str(body).context("Docker answer is not JSON")?;
    let pid = v["State"]["Pid"].as_u64().unwrap_or(0);
    let id = v["Id"].as_str().unwrap_or("").to_owned();
    if pid == 0 || id.is_empty() {
        bail!("container {container} is not running");
    }
    Ok(Resolved {
        pid: u32::try_from(pid).context("pid")?,
        id,
    })
}

/// Opens the network namespace of `pid` and checks, after holding it, that
/// the process is still the container `id`.
///
/// The order is the point: the descriptor is opened first, then the cgroup
/// is read. If the PID was recycled before the open, the cgroup names
/// another container; if it is recycled after, the open descriptor still
/// pins the container's own namespace. Either way `setns` on this
/// descriptor lands in the container or not at all.
fn open_verified_netns(proc_root: &Path, pid: u32, id: &str) -> Result<fs::File> {
    let ns = fs::File::open(proc_root.join(format!("{pid}/ns/net")))
        .with_context(|| format!("open netns of {pid}"))?;
    let cgroup = fs::read_to_string(proc_root.join(format!("{pid}/cgroup"))).unwrap_or_default();
    if !cgroup.contains(id) {
        return Err(StaleNetns.into());
    }
    Ok(ns)
}

/// Connects to `127.0.0.1:port` from inside the network namespace of `pid`,
/// which must still be the container `id` ([`open_verified_netns`]).
/// Runs on a thread of its own: the namespace switch affects only this
/// thread, which ends when the connection is made; the socket keeps the
/// namespace it was created in. A thread that cannot be started is an error,
/// not a panic.
fn connect_in_netns(proc_root: &Path, pid: u32, id: &str, port: u16) -> Result<StdTcpStream> {
    let proc_root = proc_root.to_owned();
    let id = id.to_owned();
    let handle = std::thread::Builder::new()
        .name("netns-connect".into())
        .spawn(move || -> Result<StdTcpStream> {
            let ns = open_verified_netns(&proc_root, pid, &id)?;
            rustix::thread::move_into_link_name_space(
                std::os::fd::AsFd::as_fd(&ns),
                Some(rustix::thread::LinkNameSpaceType::Network),
            )
            .context("setns into the container's network namespace")?;
            let addr: SocketAddr = ("127.0.0.1", port)
                .to_socket_addrs()?
                .next()
                .context("address")?;
            StdTcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
                .with_context(|| format!("127.0.0.1:{port} in the container"))
        })
        .context("start the netns thread")?;
    handle
        .join()
        .map_err(|_| anyhow::anyhow!("netns thread panicked"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(connect: Option<&str>, container: Option<&str>, port: Option<u16>) -> Sidecar {
        Sidecar {
            name: "x".into(),
            port: 1,
            connect: connect.map(Into::into),
            container: container.map(Into::into),
            container_port: port,
        }
    }

    #[test]
    fn a_target_is_one_kind_or_the_other() {
        assert!(matches!(
            sc(Some("127.0.0.1:1"), None, None).target(),
            Ok(Target::Tcp(_))
        ));
        assert!(matches!(
            sc(None, Some("agentbox"), Some(9720)).target(),
            Ok(Target::Netns { .. })
        ));
        assert!(sc(Some("a:1"), Some("b"), Some(2)).target().is_err());
        assert!(sc(None, Some("b"), None).target().is_err());
        assert!(sc(None, None, None).target().is_err());
    }

    #[test]
    fn names_are_single_labels() {
        let mut s = sc(Some("a:1"), None, None);
        s.name = "../x".into();
        assert!(s.target().is_err());
    }

    #[test]
    fn reject_invalid_targets_and_the_resident_hub_namespace() {
        for endpoint in ["127.0.0.1:0", "host:65536", "host", "http://host:80"] {
            assert!(sc(Some(endpoint), None, None).target().is_err());
        }
        let mut s = sc(Some("[::1]:8080"), None, None);
        assert!(s.target().is_ok());
        s.name = "STRATUM-HUB".into();
        assert!(s.target().is_err());
        assert!(sc(None, Some("service"), Some(0)).target().is_err());
        assert!(sc(None, Some("bad/name"), Some(80)).target().is_err());
    }

    fn shared(cap: usize, docker: PathBuf) -> Arc<Shared> {
        Arc::new(Shared {
            cache: PidCache::default(),
            docker,
            connections: Arc::new(Semaphore::new(cap)),
            netns: Semaphore::new(MAX_NETNS_CONNECTS),
            idle: Duration::from_secs(3600),
        })
    }

    /// Over the connection cap a client is dropped, and the loop keeps
    /// accepting: a client that arrives after a slot frees is relayed.
    #[tokio::test]
    async fn the_relay_drops_a_client_over_its_connection_cap_and_keeps_accepting() {
        let dir = tempfile::tempdir().expect("dir");
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = upstream.local_addr().expect("addr");
        let echo = tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = upstream.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut b = [0u8; 4];
                    while let Ok(n) = c.read(&mut b).await {
                        if n == 0 || c.write_all(&b[..n]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let sock = dir.path().join("s.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let state = shared(1, PathBuf::from("/nonexistent"));
        let task = tokio::spawn(accept_loop(
            listener,
            Target::Tcp(addr.to_string()),
            "t-1".into(),
            Arc::clone(&state),
        ));

        let mut first = UnixStream::connect(&sock).await.expect("first");
        first.write_all(b"ping").await.expect("write");
        let mut got = [0u8; 4];
        first.read_exact(&mut got).await.expect("echo");
        assert_eq!(&got, b"ping");

        // The one slot is held: the second client is closed unanswered.
        let mut second = UnixStream::connect(&sock).await.expect("second");
        let mut rest = Vec::new();
        second.read_to_end(&mut rest).await.expect("closed");
        assert_eq!(rest, Vec::<u8>::new());

        // The slot frees; a later client is relayed.
        drop(first);
        let mut third = loop {
            let mut c = UnixStream::connect(&sock).await.expect("third");
            c.write_all(b"pong").await.expect("write");
            let mut b = [0u8; 4];
            match c.read_exact(&mut b).await {
                Ok(_) => {
                    assert_eq!(&b, b"pong");
                    break c;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        let _ = third.shutdown().await;
        task.abort();
        echo.abort();
    }

    /// A Docker socket that accepts and never answers is given up on after
    /// the call's time limit, not waited on for ever.
    #[tokio::test(start_paused = true)]
    async fn inspect_gives_up_on_a_docker_socket_that_never_answers() {
        let dir = tempfile::tempdir().expect("dir");
        let sock = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let holder = tokio::spawn(async move {
            let (_held, _) = listener.accept().await.expect("accept");
            std::future::pending::<()>().await;
        });
        let err = inspect("agentbox", &sock).await.expect_err("times out");
        assert!(
            format!("{err:#}").contains("did not answer in time"),
            "{err:#}"
        );
        holder.abort();
    }

    /// An answer over the byte cap is refused, not buffered.
    #[tokio::test]
    async fn inspect_refuses_an_answer_over_the_byte_cap() {
        let dir = tempfile::tempdir().expect("dir");
        let sock = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&sock).expect("bind");
        let server = tokio::spawn(async move {
            let (mut c, _) = listener.accept().await.expect("accept");
            let mut req = [0u8; 256];
            let _ = c.read(&mut req).await;
            let big = vec![b'a'; 2 * 1024 * 1024];
            let _ = c.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await;
            let _ = c.write_all(&big).await;
        });
        let err = inspect("agentbox", &sock).await.expect_err("too large");
        assert!(format!("{err:#}").contains("over"), "{err:#}");
        server.abort();
    }

    /// A fake `/proc/<pid>` with a given cgroup text.
    fn fake_proc(cgroup: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        let pid = dir.path().join("77");
        fs::create_dir_all(pid.join("ns")).expect("ns");
        fs::write(pid.join("ns/net"), "").expect("net");
        fs::write(pid.join("cgroup"), cgroup).expect("cgroup");
        dir
    }

    /// The namespace descriptor is only handed on when, after it is held,
    /// the process's cgroup names the container; otherwise the connect is
    /// refused as stale before any `setns`.
    #[test]
    fn a_pid_that_is_no_longer_the_container_is_refused_before_setns() {
        let id = "a".repeat(64);
        let other = fake_proc(&format!("0::/docker/{}\n", "b".repeat(64)));
        let err = open_verified_netns(other.path(), 77, &id).expect_err("stale");
        assert!(err.downcast_ref::<StaleNetns>().is_some());
        let err = connect_in_netns(other.path(), 77, &id, 1).expect_err("stale");
        assert!(err.downcast_ref::<StaleNetns>().is_some());

        let same = fake_proc(&format!("0::/docker/{id}\n"));
        open_verified_netns(same.path(), 77, &id).expect("the container's own PID");
    }

    #[test]
    fn idle_timeout_is_3600_seconds_unless_set() {
        let text = "socket_dir = \"/x\"\nidle_timeout_secs = 0\n";
        let config: Config = toml::from_str(text).expect("parses");
        assert_eq!(config.idle_timeout_secs, 0, "main refuses a zero");
        let config: Config = toml::from_str("socket_dir = \"/x\"").expect("parses");
        assert_eq!(config.idle_timeout_secs, DEFAULT_IDLE_SECS);
    }
}
