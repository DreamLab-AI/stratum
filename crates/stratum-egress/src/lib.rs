//! Allowlisting HTTP `CONNECT` egress proxy over Unix domain sockets and
//! anti-SSRF IP filtering for Stratum `workspace/1` containers.

pub mod jobs;
pub mod policy;
pub mod proxy;
pub mod stop;

pub use policy::{default_allowlist, is_public_ip, Allowlist};
pub use proxy::{descriptor_shortfall, serve_listener, serve_unix, Limits, MAX_CONNECTIONS};
pub use stop::StopSignals;

// `jobs` is the job egress service (Step 4f, slice 3); `proxy` and `policy`
// are the workspace egress proxy of Step 4c, unchanged.
