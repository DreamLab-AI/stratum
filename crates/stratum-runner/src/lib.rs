//! The runner: the only process that talks to the tenant container daemon.
//!
//! **Unpublished.** This crate is internal to a Stratum node.
//!
//! The runner serves `runner.sock` (HTTP/1.1 with JSON bodies; the routes
//! and bodies are in `stratum_work_wire::runner`) to the controller, and
//! acts on the tenant daemon through its Docker API socket. It never relays
//! a Docker API call: every container it creates is built from the fixed
//! job profile in its own code (user `65532:65532`, read-only root, every
//! capability dropped, `no-new-privileges`, network `none`, a size-limited
//! `noexec` tmpfs at `/tmp`, the lease directory bind-mounted read-only at
//! `/run/stratum` through `HostConfig.Mounts`, logging off, no restart
//! policy), and it acts only on containers that carry its own node DID in
//! the `org.stratum.node` label.
//!
//! After each start it reads the container's `cpu.max`, `memory.max`,
//! `memory.swap.max` and `pids.max` from the read-only cgroup slice mount
//! and kills the container if any differs from what was asked
//! (`limits_verified: false`). It refuses a create received after the
//! controller's monotonic `not_after`, and serialises the work of each
//! owner.
//!
//! The Docker API client is `bollard`, built for Unix sockets only, with no
//! TLS stack. This crate is the only one in the workspace that links it.

//!
//! # Modules
//!
//! - [`backend`]: the [`backend::RuntimeBackend`] trait, the runtime
//!   boundary (E3b.34), and the types that cross it.
//! - [`docker`]: [`docker::DockerBackend`] on bollard, with the exact list
//!   of Docker Engine API calls it makes.
//! - [`profile`]: the fixed profile, [`profile::build_spec`],
//!   [`profile::expected`] and [`profile::normalise`] (E3b.13).
//! - [`projects`]: host project directories bound into one member's
//!   workspace worker, from the operator's project mounts file (D17).
//! - [`cdi`]: the opt-in workspace GPU setting: Container Device
//!   Interface names, checked before they reach a create.
//! - [`cgroup`]: [`cgroup::CgroupReader`], [`cgroup::FsCgroupReader`] and
//!   the comparison of the four limit files (E3b.15).
//! - [`validate`]: parsing and validating a create (E3b.14).
//! - [`service`]: [`service::Runner`], the behaviour behind each route,
//!   the start checks, per-owner ordering and `not_after`.
//! - [`server`]: the `runner.sock` routes and the socket binding.
//! - [`slots`]: workspace slots (Step 3b-3): the slot flags
//!   ([`slots::SlotsConfig`]), the filesystem facts the runner checks
//!   before every use of a slot ([`slots::SlotFacts`]) and the probe that
//!   reads them ([`slots::SlotProbe`]).
//! - [`wipe`]: `wipe-slot` and `check-slot`, the code that runs inside a
//!   one-off container on one slot and on that slot's member directories
//!   ([`wipe::wipe_main`], [`wipe::check_main`], [`wipe::MemberDir`]), and
//!   the report file it leaves ([`wipe::Report`]).
//! - [`cli`]: the command line shared by `stratum-runner` and the
//!   test-only `stratum-runner-fake-slots`.
//! - `fake` (tests and the `fake` feature only): an in-process daemon and
//!   its cgroup files.
//!
//! # A lease secret
//!
//! The create request carries the job's lease secret in its environment.
//! It passes into the container's `Env` and nowhere else: refusals carry
//! fixed text only, [`backend::SpecEnv`]'s `Debug` prints names only, a
//! [`profile::NormalisedProfile`] has no environment member, and the
//! runner installs no `log` logger, so bollard's body logging goes
//! nowhere.

pub mod backend;
pub mod cdi;
pub mod cgroup;
pub mod cli;
pub mod docker;
pub mod egress_dir;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod profile;
pub mod projects;
pub mod refusal;
pub mod server;
pub mod service;
pub mod slots;
pub mod start_gate;
pub mod time;
pub mod validate;
pub mod wipe;
pub mod workspaces;

#[cfg(test)]
mod tests;
