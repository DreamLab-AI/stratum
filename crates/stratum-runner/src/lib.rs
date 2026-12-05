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
