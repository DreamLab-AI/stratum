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
//!
//! [[sidecar]]
//! name = "systemone"
//! port = 8097
//! connect = "127.0.0.1:8097"
//!
//! [[sidecar]]
//! name = "agentbox-hub"
//! port = 9720
//! container = "agentbox"
//! container_port = 9720
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write as _;
use std::net::{SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixListener, UnixStream};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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
    #[serde(default)]
    sidecar: Vec<Sidecar>,
}

fn default_mode() -> String {
    "600".to_owned()
}

fn default_docker() -> PathBuf {
    PathBuf::from("/var/run/docker.sock")
}

#[derive(Debug, Clone, Deserialize)]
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
        match (&self.connect, &self.container, self.container_port) {
            (Some(addr), None, None) => Ok(Target::Tcp(addr.clone())),
            (None, Some(c), Some(p)) => Ok(Target::Netns {
                container: c.clone(),
                port: p,
            }),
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
    let mut seen = BTreeSet::new();
    let mut plan = Vec::new();
    for sc in &config.sidecar {
        let target = sc.target()?;
        if !seen.insert((sc.name.clone(), sc.port)) {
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
    fs::create_dir_all(&config.socket_dir)
        .with_context(|| format!("create {}", config.socket_dir.display()))?;
    fs::set_permissions(&config.socket_dir, fs::Permissions::from_mode(0o755))?;
    let mode = u32::from_str_radix(config.socket_mode.trim_start_matches("0o"), 8)
        .with_context(|| format!("socket_mode {:?} is not octal", config.socket_mode))?;
    if config.socket_owner.is_none() && mode & 0o077 != 0 {
        tracing::warn!("no socket_owner: every host account can connect to the sidecar sockets");
    }
    let cache = Arc::new(PidCache::default());
    let docker = Arc::new(config.docker_socket.clone());
    let mut tasks = Vec::new();
    for (sc, target) in plan {
        let path = sc.socket(&config.socket_dir);
        if path.symlink_metadata().is_ok() {
            fs::remove_file(&path).with_context(|| format!("remove stale {}", path.display()))?;
        }
        let listener =
            UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
        // Each socket belongs to the workspace user alone (and root).
        if let Some(uid) = config.socket_owner {
            std::os::unix::fs::chown(&path, Some(uid), None)
                .with_context(|| format!("chown {} to {uid}", path.display()))?;
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        tracing::info!(socket = %path.display(), ?target, "relay listening");
        let cache = Arc::clone(&cache);
        let docker = Arc::clone(&docker);
        tasks.push(tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else { continue };
                let target = target.clone();
                let cache = Arc::clone(&cache);
                let docker = Arc::clone(&docker);
                let label = format!("{}-{}", sc.name, sc.port);
                tokio::spawn(async move {
                    match connect(&target, &cache, &docker).await {
                        Ok(upstream) => relay(client, upstream).await,
                        Err(e) => tracing::warn!(sidecar = %label, error = %format!("{e:#}"), "upstream connect failed"),
                    }
                });
            }
        }));
    }
    stop.wait().await;
    for sc in &config.sidecar {
        let _ = fs::remove_file(sc.socket(&config.socket_dir));
    }
    Ok(())
}

async fn relay(mut client: UnixStream, mut upstream: TcpStream) {
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

async fn connect(target: &Target, cache: &PidCache, docker: &Path) -> Result<TcpStream> {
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
            let resolved = resolve(container, cache, docker).await?;
            let port = *port;
            let std_stream =
                tokio::task::spawn_blocking(move || connect_in_netns(resolved.pid, port))
                    .await
                    .context("netns connect task")??;
            std_stream.set_nonblocking(true)?;
            Ok(TcpStream::from_std(std_stream)?)
        }
    }
}

/// The cached PID if it still belongs to the container; otherwise asks
/// Docker again.
async fn resolve(container: &str, cache: &PidCache, docker: &Path) -> Result<Resolved> {
    let cached = cache.0.lock().expect("pid cache").get(container).cloned();
    if let Some(r) = cached {
        let cgroup = fs::read_to_string(format!("/proc/{}/cgroup", r.pid)).unwrap_or_default();
        if cgroup.contains(&r.id) {
            return Ok(r);
        }
    }
    let fresh = inspect(container, docker).await?;
    cache
        .0
        .lock()
        .expect("pid cache")
        .insert(container.to_owned(), fresh.clone());
    Ok(fresh)
}

/// `GET /containers/<name>/json` over the Docker socket: `State.Pid`, `Id`.
async fn inspect(container: &str, docker: &Path) -> Result<Resolved> {
    let valid = container
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        bail!("container name {container:?} is not valid");
    }
    let mut s = UnixStream::connect(docker)
        .await
        .with_context(|| format!("connect {}", docker.display()))?;
    let req = format!("GET /containers/{container}/json HTTP/1.0\r\nHost: docker\r\n\r\n");
    s.write_all(req.as_bytes()).await?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await?;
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

/// Connects to `127.0.0.1:port` from inside the network namespace of `pid`.
/// Runs on a thread of its own: the namespace switch affects only this
/// thread, which ends when the connection is made; the socket keeps the
/// namespace it was created in.
fn connect_in_netns(pid: u32, port: u16) -> Result<StdTcpStream> {
    let handle = std::thread::spawn(move || -> Result<StdTcpStream> {
        let ns = fs::File::open(format!("/proc/{pid}/ns/net"))
            .with_context(|| format!("open netns of {pid}"))?;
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
    });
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
}
