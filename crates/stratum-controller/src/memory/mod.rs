//! Memory access from a federated node (Step 4e): the controller's side.
//!
//! The granting node's controller is the single enforcement point. A
//! member's grant is a row in the store made by their own signed request
//! (`api/memory.rs`).
//!
//! Without `--memory-grant-dir` the node has no grant sockets, and grant
//! creation is refused.

use std::path::{Path, PathBuf};

/// The node's memory grant machinery, held by the application state.
#[derive(Debug)]
pub(crate) struct Memory {
    /// The directory of the members' grant sockets, when
    /// `--memory-grant-dir` was given.
    grant_dir: Option<PathBuf>,
}

impl Memory {
    /// Grant sockets under `grant_dir`, if given.
    pub(crate) fn new(grant_dir: Option<PathBuf>) -> Self {
        Self { grant_dir }
    }

    /// The directory of the grant sockets, when memory grants are enabled
    /// on this node.
    pub(crate) fn grant_dir(&self) -> Option<&Path> {
        self.grant_dir.as_deref()
    }
}
