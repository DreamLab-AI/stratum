//! A host daemon that holds a node's model API keys and gives each member a
//! Unix socket with authorised routes and budgets.
//!
//! A Stratum workspace is a container with `network_mode: none`. Its
//! harnesses reach a model either under the member's own subscription login,
//! through the egress allowlist, or through this gateway. The gateway runs on
//! the host, reads each route's key from a root-owned file, and listens on
//! one socket per member, `<socket_dir>/<member>/gateway.sock`; the runner
//! mounts a member's directory into that member's workspace alone.
//!
//! # What a request goes through
//!
//! 1. **Who.** The member is the socket the request arrived on. Nothing in
//!    the request is read for identity.
//! 2. **Which route.** The request's `model` must be offered by a route of
//!    the endpoint's API that the operator granted this member. Anything
//!    else is `404 model_not_found`; no request is ever passed through to a
//!    destination the configuration does not name. A tool request names its
//!    route in the path instead, and a miss is `404 route_not_found`.
//! 3. **Consent.** A `remote` route needs a record in the consent file that
//!    names this member, the route, its data class and its upstream host.
//!    A tool call is then held to its tool's class: see [`TOOL_CLASSES`] and
//!    [`ToolDecisions`].
//! 4. **Budget.** Every budget of the member that covers the route is
//!    checked, and the request's worst case reserved, in one step.
//! 5. **Upstream.** The gateway connects to the route's host (TLS 1.3 by
//!    `rustls` for `https`), sends the body with the route's key, and
//!    forwards the answer, streamed or whole.
//! 6. **Metering.** The usage the upstream reports replaces the
//!    reservation; without a report the request is charged an estimate.
//!
//! # Endpoints
//!
//! `POST /v1/chat/completions` (`OpenAI` style), `POST /v1/messages` and
//! `POST /v1/messages/count_tokens` (Anthropic style), `GET /v1/models`,
//! `GET /stratum/usage`, `GET /healthz`, `GET /readyz`, and
//! `POST /mcp/<route>`, which carries one JSON-RPC message of the Model
//! Context Protocol to a route of the `mcp` API (a tool server). A tool call
//! is counted as one request in the ledger; see the crate's page in the
//! repository documentation.
//!
//! # Trust
//!
//! The workspace is untrusted. It holds no key, and a key appears in no
//! log, error or answer: an upstream's `401` or `403` is replaced, and an
//! answer that contains the route's key is withheld. Request and response
//! bodies are never logged or stored; the database holds counters only.
//! Body sizes, times, connections and requests in flight are all bounded;
//! see [`Limits`].
//!
//! # Configuration
//!
//! ```toml
//! socket_dir = "/var/lib/stratum-gateway"      # at most 29 bytes
//! socket_owner = 327675                         # uid allowed to connect
//! state_dir = "/var/lib/stratum-gateway-state"
//! consent_file = "/etc/stratum/gateway-consent.toml"
//!
//! [[route]]
//! name = "house"
//! base_url = "http://127.0.0.1:8085/v1"
//! api = "openai"
//! locality = "local"
//! data_class = "internal"
//! models = ["house-model"]
//!
//! [[route]]
//! name = "provider"
//! base_url = "https://api.example.com"
//! api = "anthropic"
//! locality = "remote"
//! data_class = "internal"
//! key_file = "/etc/stratum/gateway/provider.key"   # 0600
//! input_price = 3000000      # millionths of your unit per million tokens
//! output_price = 15000000
//! models = [{ name = "big", upstream = "vendor-big-2026" }]
//!
//! [[member]]
//! id = "<64 hex>"
//! routes = ["house", "provider"]
//!
//! [[member.budget]]
//! name = "daily"
//! period = "day"
//! tokens = 2000000
//! ```
//!
//! # Examples
//!
//! ```
//! use stratum_gateway::{Config, Locality};
//!
//! # fn main() -> Result<(), stratum_gateway::ConfigError> {
//! let member = "ab".repeat(32);
//! let config = Config::parse(&format!(
//!     r#"
//!     socket_dir = "/var/lib/stratum-gateway"
//!     state_dir = "/var/lib/stratum-gateway-state"
//!
//!     [[route]]
//!     name = "house"
//!     base_url = "http://127.0.0.1:8085/v1"
//!     api = "openai"
//!     locality = "local"
//!     data_class = "internal"
//!     models = ["house-model"]
//!
//!     [[member]]
//!     id = "{member}"
//!     routes = ["house"]
//!     "#
//! ))?;
//! assert_eq!(config.routes()[0].locality(), Locality::Local);
//! assert!(config
//!     .socket_path(&config.members()[0])
//!     .ends_with(format!("{member}/gateway.sock")));
//!
//! // A remote route may not be plain HTTP.
//! assert!(Config::parse(
//!     r#"
//!     socket_dir = "/var/lib/stratum-gateway"
//!     state_dir = "/var/lib/stratum-gateway-state"
//!
//!     [[route]]
//!     name = "provider"
//!     base_url = "http://api.example.com/v1"
//!     api = "openai"
//!     locality = "remote"
//!     data_class = "internal"
//!     models = ["m"]
//!     "#
//! )
//! .is_err());
//! # Ok(())
//! # }
//! ```

mod config;
mod consent;
mod decision;
mod gateway;
mod ledger;
mod lock;
mod meter;
mod server;
mod socket;
mod tool_class;
mod upstream;

pub use config::{
    Api, Config, ConfigError, DecisionMode, Limits, Locality, Member, Period, Route, ToolDecisions,
};
pub use gateway::{describe, Gateway, StartError};
pub use ledger::{Clock, LedgerError};
pub use lock::LockError;
pub use socket::SocketError;
pub use tool_class::{tool_class, ToolClass, TOOL_CLASSES};
pub use upstream::TlsError;
