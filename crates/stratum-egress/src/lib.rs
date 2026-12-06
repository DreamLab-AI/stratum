//! Allowlisting HTTP `CONNECT` egress proxy over Unix domain sockets and
//! anti-SSRF IP filtering for Stratum `workspace/1` containers.

pub mod policy;
pub mod proxy;

pub use policy::{default_allowlist, is_public_ip, Allowlist};
pub use proxy::serve_unix;
