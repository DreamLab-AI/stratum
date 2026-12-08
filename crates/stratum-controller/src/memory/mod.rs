//! Memory access from a federated node (Step 4e): the controller's side.
//!
//! The granting node's controller is the single enforcement point. A
//! member's grant is a row in the store made by their own signed request
//! (`api/memory.rs`); a federated request is checked against it
//! ([`answer`]) and read through the member's read-only grant socket
//! ([`sidecar`]), which cannot write, cannot read an unnamed namespace
//! and bounds its own output. On the asking node, [`remote`] matches an
//! inbound answer to the member's pending request.
//!
//! Without `--memory-grant-dir` the node has no grant sockets: grant
//! creation is refused and every federated request that reaches the read
//! answers `unavailable`.

pub(crate) mod answer;
pub(crate) mod rate;
pub(crate) mod remote;
pub(crate) mod sidecar;
pub(crate) mod tally;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use stratum_node_core::{DidNostr, EventId};

pub use sidecar::{
    MAX_GRANT_DIR_BYTES, MAX_MEMORY_READS, MAX_READS_PER_GRANTOR, MEMORY_READ_TIMEOUT,
};

use rate::{RateLimit, GRANT_LIMIT, MEMBER_LIMIT, PEER_LIMIT};
use sidecar::GrantSidecar;
use tally::RefusalTally;

/// How often the memory records are pruned: every minute, so an answer
/// unread on the asking node is deleted within a minute of its ten
/// minutes ending.
pub(crate) const MEMORY_PRUNE_INTERVAL: Duration = Duration::from_secs(60);

/// The node's memory grant machinery, held by the application state.
#[derive(Debug)]
pub(crate) struct Memory {
    /// The grant sockets, when `--memory-grant-dir` was given.
    pub(crate) sidecar: Option<GrantSidecar>,
    /// Requests a minute per peer (step 5); over it, dropped unanswered.
    pub(crate) peer_rate: RateLimit<DidNostr>,
    /// Reads a minute per grant (step 13); over it, `busy`.
    pub(crate) grant_rate: RateLimit<EventId>,
    /// Requests dropped by the peer rate since start, for the log.
    pub(crate) dropped: AtomicU64,
    /// Requests a minute each member may ask this node to carry.
    pub(crate) member_rate: RateLimit<DidNostr>,
    /// Inbound answers that named no pending request, since start.
    pub(crate) answers_dropped: AtomicU64,
    /// How often the memory records are pruned.
    pub(crate) prune_interval: Duration,
    /// Refusals before any grant is identified, counted per peer and
    /// recorded at most once a minute.
    pub(crate) refusals: RefusalTally,
}

impl Memory {
    /// Grant sockets under `grant_dir`, if given, each read bounded by
    /// `read_timeout`, and the memory records pruned every
    /// `prune_interval`.
    pub(crate) fn new(
        grant_dir: Option<PathBuf>,
        read_timeout: Duration,
        prune_interval: Duration,
    ) -> Self {
        Self {
            sidecar: grant_dir.map(|dir| GrantSidecar::new(dir, read_timeout)),
            peer_rate: RateLimit::new(PEER_LIMIT),
            grant_rate: RateLimit::new(GRANT_LIMIT),
            dropped: AtomicU64::new(0),
            member_rate: RateLimit::new(MEMBER_LIMIT),
            answers_dropped: AtomicU64::new(0),
            prune_interval,
            refusals: RefusalTally::default(),
        }
    }

    /// The directory of the grant sockets, when memory grants are enabled
    /// on this node.
    pub(crate) fn grant_dir(&self) -> Option<&Path> {
        self.sidecar.as_ref().map(GrantSidecar::dir)
    }
}
