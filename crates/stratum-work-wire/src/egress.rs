//! The egress service's side of the wire (Step 4f, slice 3): what it polls
//! the controller for on `egress.sock`, what it reports back, and the
//! names of the sockets a job reaches it by.
//!
//! The view carries no lease secret and no secret value, and nothing a
//! job could use to sign: the egress service is the one process facing the
//! outside, so it is given only what it enforces. The controller builds the
//! view from rows it holds (see `stratum-store`'s `egress`); the service
//! enforces it and holds no policy of its own.
//!
//! # One poll, both ways
//!
//! The service sends `POST /internal/v1/egress` once a second with its boot
//! identifier, the leases whose socket it holds and its cumulative usage,
//! and is answered with the leases it must serve. A lease the answer does
//! not list is one the service stops serving at once: it closes that
//! lease's tunnels and removes its socket.

use serde::{Deserialize, Serialize};
use stratum_node_core::{Cidr, EgressDestination, LanDestination};

use crate::ids::BootId;
use crate::lease::LeaseId;

/// The controller's socket the egress service polls, in its own directory.
pub const EGRESS_SOCKET_PATH: &str = "/run/egress/egress.sock";

/// The socket's file name.
pub const EGRESS_SOCKET_NAME: &str = "egress.sock";

/// The poll route on `egress.sock`.
pub const EGRESS_POLL_PATH: &str = "/internal/v1/egress";

/// The name of the socket the service makes in each lease's directory of
/// the egress bridge.
pub const LEASE_EGRESS_SOCKET_NAME: &str = "egress.sock";

/// Where a job finds the socket: the egress bridge's lease directory is
/// mounted read-only at `/run/stratum-egress`.
pub const JOB_EGRESS_SOCKET_PATH: &str = "/run/stratum-egress/egress.sock";

/// Where the job's mount is made in its container.
pub const JOB_EGRESS_DIR: &str = "/run/stratum-egress";

/// How often the service polls, in seconds.
pub const POLL_SECS: u64 = 1;

/// How long the service may go without an answer before it refuses every
/// `CONNECT`: 300 s.
pub const VIEW_FRESH_SECS: u64 = 300;

/// How long after its last poll the controller counts the service as
/// holding the leases it reported: 10 s.
pub const HOLD_FRESH_SECS: u64 = 10;

/// The most tunnels one lease may have open at once.
pub const MAX_TUNNELS_PER_LEASE: u32 = 4;

/// The most `CONNECT` requests one lease may make in any 60 seconds.
pub const MAX_CONNECTS_PER_MINUTE: u32 = 30;

/// The idle limit of a tunnel, in seconds.
pub const IDLE_SECS: u64 = 60;

/// The most tunnels the whole node may have open at once.
pub const MAX_TUNNELS_PER_NODE: u32 = 32;

/// The most usage rows one poll may carry.
pub const MAX_USAGE_ROWS: usize = 512;

/// The most leases one poll may report holding.
pub const MAX_HELD: usize = 4096;

/// The body of the largest poll the controller reads, in bytes.
pub const MAX_POLL_BYTES: usize = 1024 * 1024;

/// One cumulative figure: tunnels and bytes to one destination for one
/// lease, or a refusal and how many times.
///
/// An empty `reason` is bytes carried; a reason is a refusal, with
/// `tunnels` counting the refusals and the byte counters zero. `host` is
/// `-` and `port` 1 for refusals past the service's own bound on distinct
/// ones.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReport {
    /// The lease.
    pub lease: LeaseId,
    /// The destination host as the job asked for it (lower case).
    pub host: String,
    /// The destination port.
    pub port: u16,
    /// Empty, or the reason for a refusal (`not_listed`, `address_class`,
    /// `byte_cap`, …).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// Tunnels opened, or refusals counted.
    pub tunnels: u64,
    /// Bytes from the job to the destination.
    pub bytes_up: u64,
    /// Bytes from the destination to the job.
    pub bytes_down: u64,
}

/// The body of `POST /internal/v1/egress`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::egress::EgressPoll;
/// use stratum_work_wire::BootId;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let poll = EgressPoll { boot: BootId::from_bytes([7; 16]), held: vec![], usage: vec![] };
/// let text = serde_json::to_string(&poll)?;
/// assert_eq!(serde_json::from_str::<EgressPoll>(&text)?, poll);
/// assert!(serde_json::from_str::<EgressPoll>(r#"{"boot":"x","held":[],"usage":[]}"#).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressPoll {
    /// The service's boot identifier: the newest wins.
    pub boot: BootId,
    /// The leases whose socket the service holds now.
    pub held: Vec<LeaseId>,
    /// Its cumulative figures, for every lease it has served since it
    /// started and until the controller has had the lease's end.
    pub usage: Vec<UsageReport>,
}

/// One lease the service must serve, with everything it enforces for it.
///
/// There is no lease secret here, and no other lease's data.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressLeaseView {
    /// The lease; it names the socket's directory.
    pub lease: LeaseId,
    /// Seconds until the lease's deadline, as the controller reads its own
    /// clock: the service counts them on its own, so no clock is shared.
    pub expires_in_secs: u64,
    /// The external destinations the lease may reach, exactly.
    pub destinations: Vec<EgressDestination>,
    /// The LAN destinations the lease may reach, exactly: a name that must
    /// resolve only inside [`EgressView::lan_cidrs`], or an IP literal that
    /// must lie inside them. The service holds these to its own table of
    /// addresses no class may reach as well, whatever this view says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_destinations: Vec<LanDestination>,
    /// The most bytes, both ways and every tunnel together, the lease may
    /// carry in all, counted from its first tunnel. At 0 no tunnel passes.
    pub max_bytes: u64,
    /// The bytes, both ways, the controller has already counted for this
    /// lease from the service's earlier reports. A service that restarted
    /// starts its own counter at this figure (if it is higher), so the cap
    /// holds across a restart.
    #[serde(default)]
    pub carried: u64,
}

/// The answer to `POST /internal/v1/egress`.
///
/// # Examples
///
/// ```
/// use stratum_work_wire::egress::EgressView;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: EgressView = serde_json::from_str(r#"{"fresh_secs":300,"leases":[]}"#)?;
/// assert!(view.leases.is_empty());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressView {
    /// How long the answer may be relied on: [`VIEW_FRESH_SECS`].
    pub fresh_secs: u64,
    /// The networks the LAN class may reach (`egress.lan_cidrs`), empty
    /// when the node has the class off. The service drops any entry that
    /// does not pass its own rules (inside private space, clear of the
    /// table of addresses no class may reach).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_cidrs: Vec<Cidr>,
    /// The leases to serve; every other lease is closed.
    pub leases: Vec<EgressLeaseView>,
}
