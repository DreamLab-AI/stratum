//! Wire types for a Stratum node's internal sockets, `runner.sock` and
//! `proxy.sock`, and the lease secret.
//!
//! **Unpublished.** This crate is internal to a Stratum node: publishing it
//! would freeze an internal protocol. The tenant-visible types are in
//! `stratum-node-core`.
//!
//! - [`lease`]: [`LeaseId`](lease::LeaseId), the one lease secret type
//!   [`LeaseSecret`](lease::LeaseSecret) (redacted `Debug` and `Display`,
//!   zeroised on drop, compared by hash in constant time), and the
//!   monotonic [`not_after`](lease::not_after) bound of a create.
//! - [`runner`]: the routes and bodies of `runner.sock`, the container
//!   labels and name, and [`RunnerClient`](runner::RunnerClient), a
//!   blocking client for the controller.
//! - [`attest`]: the controller's signed attestation of a provider
//!   dispatch (actor, generation, dispatch, tool, operation), which a
//!   service behind the operator broker checks against the controller's key.
//! - [`egress`]: the egress service's poll, its usage report and the
//!   view it enforces (Step 4f, slice 3).
//! - [`proxy`]: the lease view the proxy polls on `proxy.sock`, the result
//!   report and its idempotency key
//!   [`canonical_body_sha256`](proxy::canonical_body_sha256).
//! - `testing` (feature `testing`): `ScriptedRunner`, a `runner.sock`
//!   server double, and `ScriptedProxy`, a `proxy.sock` poller double, for
//!   the controller's tests.
//!
//! The boundary this crate protects: **the controller never links bollard
//! or the Docker API.** The runner, which does, depends on this crate, not
//! the other way round. Nothing here links tokio, the gate, the signer, the
//! store or `age`, so the job library above it stays small.

pub mod attest;
pub mod egress;
pub mod lease;
pub mod proxy;
pub mod runner;
#[cfg(feature = "testing")]
pub mod testing;

mod http;
mod ids;

pub use ids::{BootId, Epoch, ParseHexIdError, RandomUnavailable};
