//! Step 2 acceptance tests for `stratumd` with pods: a real server on its
//! own runtime, its Unix sockets, a stand-in pod server and a stand-in gate
//! written here, real files and an injected clock. Each test names the
//! expectation it evidences.
//!
//! The Step 3a tests share this harness and live in the `e3a_*` modules:
//! lifecycle and enforcement, quota, archive, purge and restore.

#![expect(clippy::too_many_lines, reason = "table-driven tests")]

mod admission;
mod backup;
mod common;
mod directory;
mod e3a;
mod e3a_archive;
mod e3a_lifecycle;
mod e3a_purge;
mod e3a_quota;
mod e3a_restore;
mod e3b1_signer;
mod readiness;
mod reconcile;
mod relay;
mod restore;
mod review_3b1;
mod steward;
