//! The controller's view of the pod server: its one admin route, its
//! `NodeInfo` for health (E2.19), and the free space of its data volume
//! (E2.20).
//!
//! The controller calls exactly two pod routes over plain HTTP to
//! `--pod-upstream`: `POST /_admin/provision/<lowercase pk>` with the
//! `x-pod-admin-key` header, and `GET /.well-known/nodeinfo/2.1`. Each call
//! is made once: no retry inside a call, no redirect, no proxy and no
//! pooled connection that could be silently re-sent.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use stratum_node_core::DidNostr;

use crate::control::AdminKey;

/// The pod server version the node is pinned to; any other version reported
/// by `NodeInfo` makes the node `degraded`.
pub const PINNED_POD_VERSION: &str = "0.5.0-alpha.28";

/// Deadline for one provisioning call.
const PROVISION_TIMEOUT: Duration = Duration::from_secs(10);

/// Deadline for one `NodeInfo` read.
const NODEINFO_TIMEOUT: Duration = Duration::from_secs(2);

/// Largest pod response body read.
const MAX_POD_RESPONSE: u64 = 64 * 1024;

/// The header carrying the pod admin key.
const ADMIN_KEY_HEADER: &str = "x-pod-admin-key";

/// Why one pod call failed. The admin key never appears in it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub(crate) enum PodError {
    /// The pod server could not be reached or the exchange broke off.
    #[error("pod server unreachable")]
    Unreachable,
    /// The pod server answered with a status other than 200.
    #[error("pod server answered {0}")]
    Status(u16),
    /// The pod server's body was not the expected JSON.
    #[error("pod server answered with an unexpected body")]
    Body,
    /// The pod server created a pod at a different URL from the one the
    /// node promised.
    #[error("pod server returned an unexpected pod url")]
    WrongUrl,
}

/// What `NodeInfo` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeInfo {
    pub(crate) version: Option<String>,
    pub(crate) open_registrations: Option<bool>,
}

#[derive(Deserialize)]
struct NodeInfoWire {
    #[serde(rename = "openRegistrations")]
    open_registrations: Option<bool>,
    software: Option<SoftwareWire>,
}

#[derive(Deserialize)]
struct SoftwareWire {
    version: Option<String>,
}

#[derive(Deserialize)]
struct ProvisionWire {
    #[serde(rename = "podUrl")]
    pod_url: String,
}

/// A client for the pod server's two routes.
pub(crate) struct PodClient {
    base: String,
    key: AdminKey,
    agent: ureq::Agent,
}

impl fmt::Debug for PodClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PodClient")
            .field("base", &self.base)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// The pod URL the node promises a member: `<origin>/pods/<pk>/`.
pub(crate) fn pod_url(origin: &str, did: &DidNostr) -> String {
    format!("{origin}/pods/{}/", did.to_hex())
}

impl PodClient {
    /// A client for `http://<upstream>`.
    pub(crate) fn new(upstream: &str, key: AdminKey) -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .https_only(false)
            .accept_encoding(ureq::config::AutoHeaderValue::None)
            .max_idle_connections(0)
            .build();
        Self {
            base: format!("http://{upstream}"),
            key,
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// Calls `POST /_admin/provision/<lowercase pk>` once and checks the
    /// returned `podUrl` is exactly the promised URL.
    pub(crate) fn provision(&self, did: &DidNostr, expected_url: &str) -> Result<(), PodError> {
        let url = format!("{}/_admin/provision/{}", self.base, did.to_hex());
        let response = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(PROVISION_TIMEOUT))
            .build()
            .header(ADMIN_KEY_HEADER, self.key.expose())
            .send_empty()
            .map_err(|_| PodError::Unreachable)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(PodError::Status(status));
        }
        let body: ProvisionWire = read_json(response)?;
        if body.pod_url != expected_url {
            return Err(PodError::WrongUrl);
        }
        Ok(())
    }

    /// Reads `GET /.well-known/nodeinfo/2.1` once.
    pub(crate) fn nodeinfo(&self) -> Result<NodeInfo, PodError> {
        let url = format!("{}/.well-known/nodeinfo/2.1", self.base);
        let response = self
            .agent
            .get(&url)
            .config()
            .timeout_global(Some(NODEINFO_TIMEOUT))
            .build()
            .call()
            .map_err(|_| PodError::Unreachable)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(PodError::Status(status));
        }
        let wire: NodeInfoWire = read_json(response)?;
        Ok(NodeInfo {
            version: wire.software.and_then(|s| s.version),
            open_registrations: wire.open_registrations,
        })
    }
}

fn read_json<T: serde::de::DeserializeOwned>(
    response: ureq::http::Response<ureq::Body>,
) -> Result<T, PodError> {
    let mut body = response.into_body();
    let bytes = body
        .with_config()
        .limit(MAX_POD_RESPONSE)
        .read_to_vec()
        .map_err(|_| PodError::Body)?;
    serde_json::from_slice(&bytes).map_err(|_| PodError::Body)
}

/// A source of the free space on the pod data volume.
///
/// The server reads it periodically and publishes `low_space` in the
/// directory when it falls below `limits.min_pod_free_bytes`. Tests inject
/// [`ManualFreeSpace`].
pub trait FreeSpace: Send + Sync + fmt::Debug {
    /// Returns the bytes available to an unprivileged writer on the
    /// filesystem holding `dir`.
    ///
    /// # Errors
    ///
    /// An I/O error when the filesystem cannot be queried.
    fn free_bytes(&self, dir: &Path) -> io::Result<u64>;
}

/// The filesystem's own figure, from `statvfs(2)`: available blocks times
/// the fragment size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatvfsFreeSpace;

impl FreeSpace for StatvfsFreeSpace {
    fn free_bytes(&self, dir: &Path) -> io::Result<u64> {
        let stat = rustix::fs::statvfs(dir)?;
        Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
}

/// A free-space reading set by hand; clones share one value.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use stratum_controller::{FreeSpace, ManualFreeSpace};
///
/// let space = ManualFreeSpace::new(10);
/// space.set(5);
/// assert_eq!(space.free_bytes(Path::new("/")).unwrap_or(0), 5);
/// ```
#[derive(Debug, Clone)]
pub struct ManualFreeSpace(Arc<AtomicU64>);

impl ManualFreeSpace {
    /// A reading of `bytes`.
    pub fn new(bytes: u64) -> Self {
        Self(Arc::new(AtomicU64::new(bytes)))
    }

    /// Changes the reading.
    pub fn set(&self, bytes: u64) {
        self.0.store(bytes, Ordering::SeqCst);
    }
}

impl FreeSpace for ManualFreeSpace {
    fn free_bytes(&self, _dir: &Path) -> io::Result<u64> {
        Ok(self.0.load(Ordering::SeqCst))
    }
}
