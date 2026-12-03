//! Acceptance tests for `stratumd` against a real server on `127.0.0.1:0`,
//! real files in temporary directories and an injected clock. Each test
//! names the Step 1 expectation it evidences.

#![expect(clippy::too_many_lines, reason = "table-driven tests")]

mod audit;
mod auth;
mod backup;
mod bootstrap;
mod cli;
mod common;
mod config;
mod identity;
mod limits;
mod policy;
mod projection;
mod readiness;
mod restore;
mod secrets;
mod setup_page;
