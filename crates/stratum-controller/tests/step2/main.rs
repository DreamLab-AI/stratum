//! Step 2 acceptance tests for `stratumd` with pods: a real server on its
//! own runtime, its Unix sockets, a stand-in pod server and a stand-in gate
//! written here, real files and an injected clock. Each test names the
//! expectation it evidences.

#![expect(clippy::too_many_lines, reason = "table-driven tests")]

mod admission;
mod backup;
mod common;
mod directory;
mod readiness;
mod reconcile;
mod restore;
