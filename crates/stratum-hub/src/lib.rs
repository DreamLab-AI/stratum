//! A host daemon that serves stdio MCP servers to workspace containers over
//! Unix sockets, so the workspace holds no credentials and needs no network.
//!
//! A Stratum workspace is a container with `network_mode: none`. It reaches
//! host services only through sockets in a directory bind-mounted into it.
//! The hub runs on the host, holds each MCP server's credentials in a
//! root-owned file, and exposes the servers on those sockets. Two kinds, both
//! declared in one host-only TOML file:
//!
//! - **`resident`**: one long-lived stdio child per server, shared by every
//!   client and served as MCP streamable HTTP at `POST /<name>/mcp` on one
//!   listener, `<socket_dir>/stratum-hub-<port>.sock`. The in-workspace bridge
//!   turns a socket named `<name>-<port>.sock` into `<name>:<port>`, so the
//!   server is `http://stratum-hub:9720/<name>/mcp`. Resident servers must be
//!   **stateless**: every client talks to the same process. The hub answers
//!   `initialize` itself, so a client's handshake never reaches the child, and
//!   it forwards no client notifications, since `notifications/cancelled`
//!   would otherwise reach other clients' requests. Only an allowlist of
//!   request methods (`tools/*`, `resources/list|read|templates/list`,
//!   `prompts/*`, `completion/complete`, `ping`) reaches the child; any other
//!   method is `-32601`.
//! - **`per_connection`**: one socket per server, `<socket_dir>/<name>.sock`.
//!   Each connection starts the command and pipes the socket to its stdin and
//!   stdout until either side closes, then stops the child. For stateful
//!   servers, one process per session.
//!
//! # Trust
//!
//! The workspace is untrusted. Nothing it sends selects a command, argument,
//! environment value, working directory or target: a request path chooses a
//! configured name, and an unknown name is `404`. Children start with a
//! cleared environment holding only `PATH`, `HOME` and `LANG`, the server's
//! `env` table and its `env_file`, and run as the server's own `user` and
//! `group` when it names them. A server left as root with the Docker socket
//! reachable is host root, so name an unprivileged `user` for every server.
//! Request bodies, response bodies, a client's method names and environment
//! values are never logged, and a child's standard error is counted, not copied,
//! unless the server sets `stderr = "journal"`. Body size, request time, line length,
//! requests in flight and sessions are all bounded; see [`Limits`].
//!
//! Each child runs in a process group of its own, and the whole group is
//! killed when the child is stopped. A process that a child starts *outside*
//! its group, such as the far side of `docker exec -i`, is reached only by the
//! end of its input, which the hub always sends first.
//!
//! # Configuration
//!
//! ```toml
//! socket_dir = "/var/lib/stratum-sidecars"
//! socket_owner = 327675      # uid allowed to connect; unset keeps the daemon's own
//! socket_mode = "600"
//! port = 9720
//!
//! [limits]
//! request_timeout_secs = 120
//!
//! [[server]]
//! name = "web-researcher"
//! kind = "resident"
//! command = "/usr/local/bin/web-researcher-mcp"
//! env_file = "/etc/stratum/hub/web-researcher.env"   # 0600, KEY=value
//! env = { LOG_LEVEL = "warn" }
//! user = "stratum-mcp"          # an unprivileged user; a server left as root can read the host
//!
//! [[server]]
//! name = "catalogue-session"
//! kind = "per_connection"
//! command = "/usr/local/bin/catalogue-mcp"
//! max_connections = 16
//! user = "stratum-mcp"
//! ```
//!
//! # Credential-shaped arguments
//!
//! On a node that admits more than one member, `stratum-hub --check
//! --max-tenants N` refuses a node-scoped server that holds an `env_file`,
//! any `env` value or a credential-shaped argument. The argument test is a
//! **heuristic that reduces accidents, not a guarantee**. It recognises a
//! credential option name (`--token`, `--authToken`, `--client-secret`;
//! `--token-limit`, `--auth-mode` and `--no-auth` are plain), `NAME=value`
//! with a credential name (`-e API_KEY=abc`), `Authorization:` and `Bearer `
//! header values, URL user information (any on `https`, a password elsewhere) and credential query
//! parameters (`?token=`, `&api_key=`), known secret prefixes (`ghp_`,
//! `sk-`, ...), and `-u user:secret`. It cannot see a secret passed as a
//! bare positional argument, as `-p hunter2`, or as an unlabelled base64 or
//! hex string. The real control is `scope = "member"`, with the hub's socket
//! directory mounted into one member's workspace only, or moving the
//! credential into a per-installation application. Every other argument on a
//! node-scoped server draws a warning, not a refusal.
//!
//! # Examples
//!
//! ```
//! use stratum_hub::{Config, ServerKind};
//!
//! # fn main() -> Result<(), stratum_hub::ConfigError> {
//! let config = Config::parse(
//!     r#"
//!     socket_dir = "/var/lib/stratum-sidecars"
//!
//!     [[server]]
//!     name = "catalogue-session"
//!     kind = "per_connection"
//!     command = "/usr/local/bin/catalogue-mcp"
//!     max_connections = 4
//!     "#,
//! )?;
//! assert_eq!(config.servers()[0].name(), "catalogue-session");
//! assert_eq!(
//!     config.servers()[0].kind(),
//!     ServerKind::PerConnection { max_connections: 4 }
//! );
//! // A name the bridge would mistake for `<name>-<port>` is refused.
//! assert!(Config::parse(
//!     r#"
//!     socket_dir = "/var/lib/stratum-sidecars"
//!     [[server]]
//!     name = "memory-8080"
//!     kind = "per_connection"
//!     command = "/usr/local/bin/catalogue-mcp"
//!     "#,
//! )
//! .is_err());
//! # Ok(())
//! # }
//! ```

mod config;
mod http;
mod hub;
mod per_connection;
mod proc;
mod resident;
mod rpc;
mod socket;

pub use config::{Config, ConfigError, Limits, Scope, Server, ServerKind, DEFAULT_PORT};
pub use hub::{Hub, HubHandle};
pub use socket::StartError;
