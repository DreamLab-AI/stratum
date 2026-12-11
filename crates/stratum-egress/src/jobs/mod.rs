//! The job egress service (Step 4f, slice 3): per-lease sockets that tunnel
//! `CONNECT` to the exact destinations the controller lists for each lease,
//! and nowhere else.
//!
//! This is the one process of a Stratum node with a route to the outside,
//! so it is built to hold as little as possible: no key, no lease secret,
//! no secret value, and no policy of its own. What a lease may reach comes
//! from the controller's view (see `stratum_work_wire::egress`), which the
//! controller builds from the manifest, the administrator's approval, the
//! node's switch and the member's consent. Every limit here is enforced at
//! this process, never by the job.
//!
//! # The order of a tunnel
//!
//! 1. The method must be `CONNECT` (else 405) and the target `host:port`
//!    (else 400).
//! 2. The lease must be in the view, the view fresh (answered within
//!    300 s), the lease before its deadline.
//! 3. The lease's rate limit (30 `CONNECT` in any 60 s) is charged. Every
//!    attempt counts, refused ones too.
//! 4. **The allowlist, before anything is resolved.** The host and port
//!    must equal an entry of the lease's list exactly (host
//!    case-insensitively). No wildcard matches, and an IP literal never
//!    does. For a destination not listed the resolver is never called, so
//!    a job cannot use a name as a channel out.
//! 5. The lease's byte cap, its tunnel limit and the node's tunnel limit.
//! 6. Only now is the name resolved, once, and **every** address classified
//!    ([`is_public_ip`](crate::is_public_ip)). One address that is not
//!    public (loopback, private, link-local including the metadata range,
//!    multicast, unspecified, CGNAT, documentation, ULA, v4-mapped private)
//!    refuses the whole answer. This differs from the workspace proxy,
//!    which drops private addresses and goes on with the rest: a name that
//!    answers with a private address is an attack or a mistake, and the job
//!    is told so.
//! 7. The connection is made to an address that was classified, never to
//!    the name.
//! 8. Bytes are counted in both directions against the lease's cap, with an
//!    idle limit and the lease's deadline, and a tunnel is closed when its
//!    lease leaves the view or narrows past its destination.
//!
//! TLS is never terminated and no byte is read except to be counted.
//!
//! # The test seam
//!
//! The resolver and the connector are traits ([`Resolver`], [`Connector`]).
//! The binary links only [`SystemResolver`] and [`TcpConnector`]. The tests
//! use fakes of their own, in the test code, because `is_public_ip` refuses
//! loopback and a test could not otherwise tunnel to a listener on the same
//! machine. There is no flag, environment variable or Cargo feature that
//! turns the classification off.

mod poller;
mod registry;
mod sockets;
mod tunnel;

pub use poller::{poll_once, run_poller, PollOutcome, PollerConfig};
pub use registry::{Egress, Limits, Refusal, REASON_OTHER};
pub use sockets::{bind_lease, lease_dirs, remove_lease, Sockets};
pub use tunnel::{absolute_name, Connector, Resolver, SystemResolver, TcpConnector};
