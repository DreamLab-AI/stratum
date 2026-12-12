//! TLS 1.3 (`rustls` + `aws-lc-rs`, preferring `X25519MLKEM768`) Nostr relay
//! client and minimal LAN relay server for Stratum Step 4a federation.

pub mod client;
pub mod relay;
pub mod tls;
mod ws_io;

pub use client::{publish_event, subscribe_wraps, PublishOutcome, RelayEndpoint, RelayError};
pub use relay::{RelayHandle, RelayLimits, RelayServer};
pub use tls::{client_config, server_config, HandshakeInfo, TlsError};
