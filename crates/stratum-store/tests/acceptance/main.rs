//! Acceptance tests for `stratum-store` against real SQLite files.
//!
//! Each module covers part of the Step 1 contract: opening and versioning,
//! the node identity and bootstrap token, challenges, the claim (E1.7,
//! E1.8), config apply (E1.4), the audit chain (E1.14), snapshots (E1.15)
//! and restore support (E1.16).

mod apply;
mod audit;
mod challenge;
mod claim;
mod common;
mod identity;
mod open;
mod review_fixes;
mod snapshot;
