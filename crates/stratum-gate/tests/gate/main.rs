//! Integration tests for `stratum-gate` against stand-ins: a recording
//! upstream in place of the pod server and a stand-in controller serving
//! `gate.sock` and `tenant.sock`. The real pod server is exercised by the
//! separate `real_pod` target.

mod admission;
mod app_keys;
mod browser_origins;
mod budget;
mod common;
mod decisions;
mod directory;
mod forwarding;
mod grammar;
mod limits;
mod log;
mod member_listener;
mod profile;
mod proxy_listener;
mod steward;
mod suspension;
mod tenant;
mod web;
