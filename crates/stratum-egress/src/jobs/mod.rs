//! The job egress service (Step 4f, slices 3 and 4): per-lease sockets that tunnel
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
//! 6. Only now is a name resolved, once, and **every** address classified
//!    by the class the destination was listed in. An **external**
//!    destination needs every address public
//!    ([`is_public_ip`](crate::is_public_ip)): one that is not (loopback,
//!    private, link-local including the metadata range, multicast,
//!    unspecified, CGNAT, documentation, ULA, v4-mapped private) refuses the
//!    whole answer. A **LAN** destination needs every address inside the
//!    node's `egress.lan_cidrs` and clear of this service's own table of
//!    addresses no class may reach (loopback, link-local and the metadata
//!    addresses, multicast, the reserved block, and every IPv4-mapped,
//!    compatible, NAT64, 6to4 or Teredo form, **never unwrapped**), of the
//!    network and broadcast address of an IPv4 range, and of every network
//!    this service is itself attached to (its bridge, whose gateway is the
//!    host). A LAN destination that is an IP literal is not resolved: it is
//!    judged as written. The table is this service's own and does not come
//!    from the view, so a controller that lists `169.254.169.254` still
//!    cannot reach it. Where the service has not read its own networks, the
//!    LAN class reaches nothing.
//! 7. The connection is made to an address that was classified, never to
//!    the name. For an **external** destination the first bytes the job
//!    sends must then be a TLS `ClientHello` whose server name is the
//!    destination's host; until they are, nothing is sent on (see
//!    the `hello` module).
//! 8. Bytes are counted in both directions against the lease's cap, with an
//!    idle limit and the lease's deadline, and a tunnel is closed when its
//!    lease leaves the view or narrows past its destination.
//!
//! TLS is never terminated. No byte is read except to be counted, and, for
//! an external destination, the first few, to read the server name.
//!
//! # The test seam
//!
//! The resolver and the connector are traits ([`Resolver`], [`Connector`]).
//! The binary links only [`SystemResolver`] and [`TcpConnector`]. The tests
//! use fakes of their own, in the test code, because `is_public_ip` refuses
//! loopback and a test could not otherwise tunnel to a listener on the same
//! machine. There is no flag, environment variable or Cargo feature that
//! turns the classification off.

mod hello;
mod own;
mod poller;
mod registry;
mod sockets;
mod tunnel;

pub use own::{parse_ipv6_route_table, parse_route_table, read_own_networks};
pub use poller::{poll_once, run_poller, PollOutcome, PollerConfig};
pub use registry::{Egress, Limits, Refusal, REASON_OTHER};
pub use sockets::{bind_lease, lease_dirs, remove_lease, Sockets};
pub use stratum_node_core::{parse_host_addresses, HOST_ADDRESSES_ENV};
pub use tunnel::{absolute_name, Connector, Resolver, SystemResolver, TcpConnector};
