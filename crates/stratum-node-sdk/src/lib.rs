//! The job side of a Stratum lease.
//!
//! **Unpublished.** This crate is internal to a Stratum node.
//!
//! A job runs in a container with no network. This library gives it what
//! the node hands it and the one channel it has:
//!
//! - **The environment** ([`env`](mod@env)). `STRATUM_LEASE_SECRET`,
//!   `STRATUM_LEASE_DEADLINE` (Unix seconds), `STRATUM_POD` (the pod's root
//!   path, never a URL), `STRATUM_INSTALLATION`, `STRATUM_PERIOD`, and for a
//!   scheduled installation `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END`.
//!   The secret is the node's one lease secret type,
//!   [`LeaseSecret`](stratum_work_wire::lease::LeaseSecret), whose `Debug`
//!   and `Display` redact it.
//! - **The lease socket client** ([`client::LeaseClient`]). Blocking
//!   HTTP/1.1 over `/run/stratum/pod.sock` (or the directory a test passes
//!   with `--lease-dir`), presenting the lease secret as
//!   `Authorization: Bearer <64 hex>` on every request, one request per
//!   connection. One request is one signature: a retry is a new request.
//! - **The retry table** ([`client::classify`], [`client::LeaseClient::send`]).
//!   Pressure and outage answers (503 `gate_unavailable`, `busy`,
//!   `lease_starting`, `lease_expired`, `pod_unavailable`,
//!   `pod_auth_refused`; 502; 504; 429) are retried after 2, 4, 8, 16, 30,
//!   30 … seconds, or after `Retry-After` if longer, and no retry starts
//!   later than 60 s before the lease deadline. Refusals (401, a 403 with an
//!   error body such as `lease_revoked`, `app_forbidden`, `outside_grant`)
//!   end the job; an empty 403 is `not_granted` and a 507 is
//!   `insufficient_storage`.
//! - **The result report** ([`client::LeaseClient::report`]).
//!   `POST /_lease/v1/result` with the outcome, the resource, its SHA-256
//!   and its length.
//!
//! It links neither the signer, the store nor `age`, so a job library cannot
//! reach custody code, and it holds no async runtime.
//!
//! # Examples
//!
//! ```no_run
//! use std::path::Path;
//! use stratum_node_sdk::client::{socket_in, LeaseClient, DEFAULT_LEASE_DIR};
//! use stratum_node_sdk::env::JobEnvironment;
//! use stratum_node_sdk::http::{Method, Request};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let env = JobEnvironment::from_process()?;
//! let listing = format!("{}reports-input/", env.pod().as_str());
//! let client = LeaseClient::new(socket_in(Path::new(DEFAULT_LEASE_DIR)), env);
//! let answer = client.send(&Request::new(Method::Get, &listing)?)?;
//! assert_eq!(answer.status(), 200);
//! # Ok(())
//! # }
//! ```

pub mod client;
pub mod clock;
pub mod egress;
pub mod env;
pub mod http;

/// The published types the job side uses (pod paths, identifiers, the
/// manifest and its validator), re-exported so that a job crate needs no
/// second dependency line.
pub use stratum_node_core;
/// The internal wire types the job side uses (the lease secret, the result
/// report and its acknowledgement).
pub use stratum_work_wire;
