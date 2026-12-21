//! The hub's host-only configuration: parsing and validation.
//!
//! The file is TOML and every table refuses keys it does not know, so a typo
//! is an error rather than a silently ignored setting. [`Config::parse`]
//! validates everything that can be checked without starting a process: names,
//! commands, the `env_file` permissions and the `socket_dir`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

/// The port label of the resident listener: its socket is
/// `<socket_dir>/stratum-hub-<port>.sock`, which the workspace bridge exposes
/// as `http://stratum-hub:<port>/<name>/mcp`.
pub const DEFAULT_PORT: u16 = 9720;

/// Longest path `bind(2)` accepts for a Unix socket, without the final NUL.
const MAX_SOCKET_PATH: usize = 107;

/// Most bytes of an `env_file` the hub will read. The file is operator
/// written; the bound only stops a mistaken path to a huge file.
const MAX_ENV_FILE_BYTES: u64 = 1024 * 1024;

/// An error found while loading or validating the configuration.
///
/// Messages name the setting at fault and never include an environment value.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// The configuration file could not be read.
    #[error("cannot read {path}: {source}")]
    Read {
        /// The file that was opened.
        path: PathBuf,
        /// The operating system's reason.
        source: io::Error,
    },
    /// The file is not valid TOML for this schema.
    #[error("invalid configuration: {0}")]
    Parse(String),
    /// A setting is present but refused.
    #[error("invalid configuration: {0}")]
    Invalid(String),
    /// A node-shared server holds a credential file on a node that may admit
    /// more than one tenant, which decision D22 forbids. Returned only by
    /// [`Config::check_tenancy`].
    #[error("refused by D22: {0}")]
    SharedCredentials(String),
}

fn widen(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn invalid(message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(message.into())
}

/// Bounds on what a workspace, or a child, can make the hub spend.
///
/// Every field has a default; the `[limits]` table overrides any of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct Limits {
    /// Largest accepted request body in bytes (default 1 MiB). A larger
    /// `Content-Length` is refused with 413 before any of it is read.
    pub max_body_bytes: usize,
    /// Longest line read from a resident child, in bytes (default 8 MiB). A
    /// longer line makes the hub kill and restart that child.
    pub max_line_bytes: usize,
    /// Seconds one HTTP request may take in all, including waiting for the
    /// child (default 120).
    pub request_timeout_secs: u64,
    /// Seconds a resident child has to answer the hub's `initialize`
    /// (default 60).
    pub init_timeout_secs: u64,
    /// Seconds to receive a request head (default 10).
    pub header_timeout_secs: u64,
    /// Seconds to receive a request body once its head is in (default 30).
    pub body_timeout_secs: u64,
    /// Requests in flight per resident server (default 16); beyond it the
    /// answer is 503 at once.
    pub max_in_flight: usize,
    /// HTTP connections served at once on the resident listener (default 64).
    pub max_http_connections: usize,
    /// Seconds a child gets, after its stdin closes and again after
    /// `SIGTERM`, before the next, harder stop (default 2).
    pub stop_grace_secs: u64,
    /// Seconds a resident child must stay up before a later exit counts as a
    /// one-off (default 30). A child that dies sooner than this after its
    /// start is restarted only after the back-off for consecutive failures,
    /// which a stable run resets.
    pub restart_stable_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_body_bytes: 1024 * 1024,
            max_line_bytes: 8 * 1024 * 1024,
            request_timeout_secs: 120,
            init_timeout_secs: 60,
            header_timeout_secs: 10,
            body_timeout_secs: 30,
            max_in_flight: 16,
            max_http_connections: 64,
            stop_grace_secs: 2,
            restart_stable_secs: 30,
        }
    }
}

impl Limits {
    fn validate(&self) -> Result<(), ConfigError> {
        let positive = [
            ("max_body_bytes", widen(self.max_body_bytes)),
            ("max_line_bytes", widen(self.max_line_bytes)),
            ("request_timeout_secs", self.request_timeout_secs),
            ("init_timeout_secs", self.init_timeout_secs),
            ("header_timeout_secs", self.header_timeout_secs),
            ("body_timeout_secs", self.body_timeout_secs),
            ("max_in_flight", widen(self.max_in_flight)),
            ("max_http_connections", widen(self.max_http_connections)),
            ("stop_grace_secs", self.stop_grace_secs),
            ("restart_stable_secs", self.restart_stable_secs),
        ];
        for (name, value) in positive {
            if value == 0 {
                return Err(invalid(format!("limits.{name} must be at least 1")));
            }
        }
        Ok(())
    }

    pub(crate) fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }

    pub(crate) fn init_timeout(&self) -> Duration {
        Duration::from_secs(self.init_timeout_secs)
    }

    pub(crate) fn header_timeout(&self) -> Duration {
        Duration::from_secs(self.header_timeout_secs)
    }

    pub(crate) fn body_timeout(&self) -> Duration {
        Duration::from_secs(self.body_timeout_secs)
    }

    pub(crate) fn stop_grace(&self) -> Duration {
        Duration::from_secs(self.stop_grace_secs)
    }

    pub(crate) fn restart_stable(&self) -> Duration {
        Duration::from_secs(self.restart_stable_secs)
    }
}

/// How a configured server is served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServerKind {
    /// One long-lived child shared by all clients, served over HTTP on the
    /// resident listener. For stateless servers only.
    Resident,
    /// One child per accepted connection on the server's own socket. For
    /// stateful servers.
    PerConnection {
        /// Most sessions at once; a connection over the cap is closed.
        max_connections: usize,
    },
}

/// A user or group a server runs as: a number, or a name the hub looks up in
/// `/etc/passwd` or `/etc/group` when it starts the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IdSpec {
    /// A numeric uid or gid.
    Id(u32),
    /// A name to resolve.
    Name(String),
}

/// What the hub does with a child's standard error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StderrMode {
    /// Read and discard it, logging only how many lines and bytes there were.
    Count,
    /// Copy each line into the hub's own log. A server's stderr often holds
    /// request content or credentials, so this is opt-in.
    Journal,
}

/// Whom a server's tools and credentials serve: the `scope` key of a
/// `[[server]]` table (decision D22, ruled on 20 December 2026).
///
/// The hub cannot see which workspaces mount its socket directory, so the
/// scope is the operator's declaration, and [`Config::check_tenancy`] holds
/// the node to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Scope {
    /// `scope = "node"`: shared by every member whose workspace mounts the
    /// hub's socket directory. This is also how a server with no `scope` key
    /// is read, because it is the reading that refuses more.
    Node,
    /// `scope = "member"`: the hub's socket directory is mounted into one
    /// member's workspace only, so its servers and credentials serve that
    /// member alone (a private hub, as in the pod applications guide).
    Member,
}

impl Scope {
    /// The value as written in `hub.toml`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Member => "member",
        }
    }
}

/// One validated server entry.
///
/// `Debug` shows environment values as `***` and prints no argument (only
/// how many there are), so a server can be logged without leaking what the
/// operator put in `env` or on the command line.
#[derive(Clone, PartialEq, Eq)]
pub struct Server {
    pub(crate) name: String,
    pub(crate) kind: ServerKind,
    pub(crate) command: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) env_file: Option<PathBuf>,
    pub(crate) working_dir: Option<PathBuf>,
    pub(crate) user: Option<IdSpec>,
    pub(crate) group: Option<IdSpec>,
    pub(crate) stderr: StderrMode,
    pub(crate) idle_timeout: Option<Duration>,
    pub(crate) scope: Scope,
    pub(crate) scope_declared: bool,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: BTreeMap<&str, &str> = self.env.keys().map(|k| (k.as_str(), "***")).collect();
        f.debug_struct("Server")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("command", &self.command)
            .field("args", &format_args!("[{} redacted]", self.args.len()))
            .field("env", &env)
            .field("env_file", &self.env_file)
            .field("working_dir", &self.working_dir)
            .field("user", &self.user)
            .field("group", &self.group)
            .field("stderr", &self.stderr)
            .field("idle_timeout", &self.idle_timeout)
            .field("scope", &self.scope)
            .field("scope_declared", &self.scope_declared)
            .finish()
    }
}

impl Server {
    /// The server's name: the URL segment, or the socket's file stem.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How the server is served.
    #[must_use]
    pub fn kind(&self) -> ServerKind {
        self.kind
    }

    /// Whom the server serves: the declared `scope`, or [`Scope::Node`] when
    /// the entry declares none.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Whether the entry has a `scope` key. When it has none,
    /// [`scope`](Self::scope) is [`Scope::Node`] by default.
    #[must_use]
    pub fn scope_declared(&self) -> bool {
        self.scope_declared
    }

    /// Whether the server is given a credential file (`env_file`).
    #[must_use]
    pub fn holds_credential_file(&self) -> bool {
        self.env_file.is_some()
    }

    /// Whether any argument looks like a credential
    /// (`credential_shaped_argument`).
    #[must_use]
    pub fn holds_credential_arguments(&self) -> bool {
        self.args.iter().any(|arg| credential_shaped_argument(arg))
    }

    /// Whether the server may hold credentials, for D22: it is given an
    /// `env_file`, a non-empty `env` table, or a credential-shaped argument.
    /// The hub cannot know which variables are secret, so every `env` key
    /// counts, `LOG_LEVEL` as much as `API_KEY`. Arguments are different:
    /// plain ones (`-y`, a package name, a path, `--port 8080`) are far more
    /// common than secret ones, so they are not refused wholesale; see
    /// `credential_shaped_argument` for what is, and
    /// [`Config::tenancy_warnings`] for the warning every other argument
    /// earns.
    #[must_use]
    pub fn holds_credentials(&self) -> bool {
        self.holds_credential_file() || !self.env.is_empty() || self.holds_credential_arguments()
    }

    /// Where the server's possible credentials come from, for a message:
    /// any of `env_file`, `env` and `args`. Never a key, a value or an
    /// argument.
    fn credential_sources(&self) -> String {
        let mut from = Vec::new();
        if self.env_file.is_some() {
            from.push("env_file");
        }
        if !self.env.is_empty() {
            from.push("env");
        }
        if self.holds_credential_arguments() {
            from.push("args");
        }
        match from.as_slice() {
            [] => String::new(),
            [only] => (*only).to_owned(),
            [head @ .., last] => format!("{} and {last}", head.join(", ")),
        }
    }
}

/// Option-name words that mark an argument as carrying a credential. An
/// option name is lower-cased, split on `-` and `_`, and each segment is
/// compared whole against this list, so `--auth-token`, `--API_KEY` and
/// `--client-secret` match while `--author`, `--tokenizer` and `--authority`
/// do not. Plurals are listed where they still name a credential; `tokens` is
/// deliberately absent, so `--max-tokens` (a common model-server argument, a
/// count) is not refused and only earns the plain-argument warning.
const CREDENTIAL_WORDS: &[&str] = &[
    "token",
    "secret",
    "secrets",
    "password",
    "passwords",
    "passwd",
    "apikey",
    "apikeys",
    "auth",
    "authorization",
    "credential",
    "credentials",
    "bearer",
    "secretkey",
    "accesskey",
    "privatekey",
];

/// Two consecutive segments that together name a credential (`api-key`,
/// `private_key`, `access-key`).
const CREDENTIAL_PAIRS: &[(&str, &str)] = &[("api", "key"), ("private", "key"), ("access", "key")];

/// Well-known secret prefixes. Matched case-insensitively at the start of an
/// argument, or of the value after `=` in `--name=value`.
const SECRET_PREFIXES: &[&str] = &[
    "bearer ",
    "sk-",
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "glpat-",
    "akia",
];

/// Whether `arg`, an element of a server's `args`, looks like a credential. D22 note
/// of 21 December 2026: not every non-empty `args` is credential-bearing
/// (that would refuse ordinary node-scoped servers), so only these shapes
/// count, all matched case-insensitively:
///
/// 1. an option (`-` or `--` prefix) whose name, before any `=`, has a whole
///    segment from `CREDENTIAL_WORDS` or two consecutive segments from
///    `CREDENTIAL_PAIRS`, in either the `--name=value` or the
///    `--name value` form; the option counts on its own, so a flagged option
///    with no value after it still does (conservatively);
/// 2. an element containing a URL with user information (`://user:pass@` or
///    `://token@`, the `@` coming before the first `/`, `?` or `#`);
/// 3. an element, or the value after `=` in an option, that starts with
///    `Bearer ` or with `sk-`, `ghp_`, `gho_`, `ghs_`, `github_pat_`,
///    `xoxb-`, `xoxp-`, `glpat-` or `AKIA`.
///
/// Rule 1 flags the option itself, so it also covers the element that
/// follows a flagged option.
/// Anything else (`-y`, a package name, a path, `--port`, `8080`) is plain.
#[must_use]
pub(crate) fn credential_shaped_argument(arg: &str) -> bool {
    let value_of_option = arg.split_once('=').map(|(_, value)| value);
    if arg.starts_with('-') {
        let name = arg.trim_start_matches('-');
        let name = name.split_once('=').map_or(name, |(name, _)| name);
        if credential_option_name(name) {
            return true;
        }
    }
    let lower = arg.to_ascii_lowercase();
    if has_url_userinfo(&lower) {
        return true;
    }
    let starts_with_secret = |text: &str| {
        let text = text.to_ascii_lowercase();
        SECRET_PREFIXES
            .iter()
            .any(|prefix| text.starts_with(prefix))
    };
    starts_with_secret(arg)
        || (arg.starts_with('-') && value_of_option.is_some_and(starts_with_secret))
}

fn credential_option_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let segments: Vec<&str> = name.split(['-', '_']).filter(|s| !s.is_empty()).collect();
    let word = |segment: &str| CREDENTIAL_WORDS.contains(&segment);
    segments.iter().any(|s| word(s))
        || segments.windows(2).any(|pair| {
            CREDENTIAL_PAIRS.iter().any(|(a, b)| {
                pair[0] == *a && (pair[1] == *b || pair[1].strip_suffix('s') == Some(*b))
            })
        })
}

/// Whether `text` holds `scheme://userinfo@host`.
fn has_url_userinfo(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        rest = &rest[at + 3..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') {
            return true;
        }
    }
    false
}

/// A validated hub configuration.
///
/// Built only by [`Config::parse`] or [`Config::load`], so holding one means
/// the checks in the module documentation have passed. Its `Debug` output
/// shows environment values as `***` (see [`Server`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub(crate) socket_dir: PathBuf,
    pub(crate) socket_owner: Option<u32>,
    pub(crate) socket_mode: u32,
    pub(crate) port: u16,
    pub(crate) limits: Limits,
    pub(crate) servers: Vec<Server>,
}

// No `Debug` on the raw tables: they hold `env` values as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    socket_dir: PathBuf,
    socket_owner: Option<u32>,
    #[serde(default = "default_mode")]
    socket_mode: String,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    server: Vec<RawServer>,
}

fn default_mode() -> String {
    "600".to_owned()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawKind {
    Resident,
    PerConnection,
}

/// A number, or text that is a name or a number.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawId {
    Num(u32),
    Text(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    name: String,
    kind: RawKind,
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    env_file: Option<PathBuf>,
    working_dir: Option<PathBuf>,
    max_connections: Option<usize>,
    user: Option<RawId>,
    group: Option<RawId>,
    #[serde(default = "default_stderr")]
    stderr: StderrMode,
    idle_timeout_secs: Option<u64>,
    scope: Option<Scope>,
}

fn default_stderr() -> StderrMode {
    StderrMode::Count
}

/// The default `max_connections` of a `per_connection` server.
const DEFAULT_MAX_CONNECTIONS: usize = 8;

impl Config {
    /// Reads and validates the configuration at `path`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] if the file cannot be read, otherwise the errors
    /// of [`Config::parse`].
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text)
    }

    /// Validates configuration text.
    ///
    /// Besides the schema it checks, for the files it names, that they exist
    /// and have safe permissions: a `socket_dir` that exists must be a real
    /// directory, not a symlink, and each `env_file` must be a regular file
    /// readable by its owner alone.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Parse`] for text that is not valid TOML for the schema
    /// or has an unknown key; [`ConfigError::Invalid`] for a bad name, a
    /// missing or relative `command`, a relative or unsafe path, a duplicate
    /// name, a `socket_mode` that is not octal, an `env_file` that is not a
    /// private regular file, or a zero limit.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig =
            toml::from_str(text).map_err(|e| ConfigError::Parse(e.message().to_owned()))?;
        raw.limits.validate()?;
        let socket_mode = parse_mode(&raw.socket_mode)?;
        if !raw.socket_dir.is_absolute() {
            return Err(invalid("socket_dir must be an absolute path"));
        }
        check_socket_dir_not_symlink(&raw.socket_dir)?;

        let mut names = BTreeSet::new();
        let mut servers = Vec::with_capacity(raw.server.len());
        for entry in raw.server {
            let server = validate_server(entry)?;
            if !names.insert(server.name.clone()) {
                return Err(invalid(format!("server {:?} is listed twice", server.name)));
            }
            servers.push(server);
        }
        let config = Self {
            socket_dir: raw.socket_dir,
            socket_owner: raw.socket_owner,
            socket_mode,
            port: raw.port,
            limits: raw.limits,
            servers,
        };
        for path in config.socket_paths() {
            if path.as_os_str().len() > MAX_SOCKET_PATH {
                return Err(invalid(format!(
                    "{} is longer than a Unix socket path may be ({MAX_SOCKET_PATH} bytes)",
                    path.display()
                )));
            }
        }
        Ok(config)
    }

    /// The directory that holds the hub's sockets.
    #[must_use]
    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    /// The configured servers, in file order.
    #[must_use]
    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    /// Applies D22 for a node whose `membership.max_tenants` (in
    /// `stratum.toml`) is `max_tenants`: while the node may admit more than
    /// one tenant, no server of [`Scope::Node`] may hold credentials, that
    /// is an `env_file`, any `env` value or a credential-shaped argument
    /// ([`Server::holds_credentials`]).
    ///
    /// A server with no `scope` key counts as [`Scope::Node`]. The hub has no
    /// access to the node configuration, so the caller supplies the value;
    /// `stratum-host.sh check` passes it as `--max-tenants`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::SharedCredentials`], naming every such server, the
    /// setting and the ways out. The message never includes a credential.
    pub fn check_tenancy(&self, max_tenants: u32) -> Result<(), ConfigError> {
        if max_tenants <= 1 {
            return Ok(());
        }
        let shared: Vec<String> = self
            .servers
            .iter()
            .filter(|s| s.scope == Scope::Node && s.holds_credentials())
            .map(|s| {
                let from = s.credential_sources();
                if s.scope_declared {
                    format!("{} (scope = \"node\"; {from})", s.name)
                } else {
                    format!(
                        "{} (declares no scope, so it is read as scope = \"node\"; {from})",
                        s.name
                    )
                }
            })
            .collect();
        if shared.is_empty() {
            return Ok(());
        }
        Err(ConfigError::SharedCredentials(format!(
            "node-shared hub server {} holds credentials (an env_file, env values or credential-shaped \
             arguments; every env value counts because the hub cannot tell which are secret), and a node may not \
             admit a second member while one does, but membership.max_tenants in stratum.toml \
             is {max_tenants}. Set membership.max_tenants = 1; or move the credential into a \
             per-installation application (stratum app secret set) and remove the env_file, env and \
             credential arguments; or, only if this hub's socket directory is mounted into one member's \
             workspace, declare scope = \"member\" for the server",
            shared.join(", ")
        )))
    }

    /// One line for each node-scoped server that has arguments none of
    /// which is credential-shaped, when `max_tenants` is above 1: its
    /// arguments are visible to every member (in the process list and in
    /// this file), so the operator should confirm none is secret. A server
    /// that is refused by [`check_tenancy`](Self::check_tenancy) is not
    /// listed. Never prints an argument. `stratum-hub --check` prints these
    /// to standard error.
    #[must_use]
    pub fn tenancy_warnings(&self, max_tenants: u32) -> Vec<String> {
        if max_tenants <= 1 {
            return Vec::new();
        }
        self.servers
            .iter()
            .filter(|s| s.scope == Scope::Node && !s.args.is_empty() && !s.holds_credentials())
            .map(|s| {
                format!(
                    "server {} is node-scoped with {} argument(s); args are visible to every \
                     member of a node with membership.max_tenants {max_tenants}. Check that none \
                     is a secret, or declare scope = \"member\"",
                    s.name,
                    s.args.len()
                )
            })
            .collect()
    }

    /// One line for each server that holds credentials (an `env_file`, `env` or `args`) and declares no
    /// `scope`, telling the operator it is read as `scope = "node"` and to
    /// declare it. `stratum-hub --check` prints these to standard error.
    #[must_use]
    pub fn scope_warnings(&self) -> Vec<String> {
        self.servers
            .iter()
            .filter(|s| !s.scope_declared && s.holds_credentials())
            .map(|s| {
                format!(
                    "server {} holds credentials ({}) and declares no scope; it is \
                     read as scope = \"node\" (D22). Declare scope = \"node\" or \
                     scope = \"member\" in its [[server]] table",
                    s.name,
                    s.credential_sources()
                )
            })
            .collect()
    }

    /// The resident listener's socket, `<socket_dir>/stratum-hub-<port>.sock`.
    #[must_use]
    pub fn resident_socket(&self) -> PathBuf {
        self.socket_dir
            .join(format!("stratum-hub-{}.sock", self.port))
    }

    /// Every socket file the hub will create: the resident listener's (only
    /// when a `resident` server is configured) and one per `per_connection`
    /// server.
    #[must_use]
    pub fn socket_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if self
            .servers
            .iter()
            .any(|s| matches!(s.kind, ServerKind::Resident))
        {
            paths.push(self.resident_socket());
        }
        for server in &self.servers {
            if matches!(server.kind, ServerKind::PerConnection { .. }) {
                paths.push(self.socket_dir.join(format!("{}.sock", server.name)));
            }
        }
        paths
    }
}

fn parse_mode(text: &str) -> Result<u32, ConfigError> {
    let mode = u32::from_str_radix(text.trim_start_matches("0o"), 8)
        .map_err(|_| invalid(format!("socket_mode {text:?} is not an octal number")))?;
    if mode > 0o777 {
        return Err(invalid(format!("socket_mode {text:?} is above 777")));
    }
    Ok(mode)
}

fn check_socket_dir_not_symlink(dir: &Path) -> Result<(), ConfigError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(invalid(format!(
            "socket_dir {} is a symlink; name the real directory",
            dir.display()
        ))),
        Ok(meta) if !meta.is_dir() => Err(invalid(format!(
            "socket_dir {} is not a directory",
            dir.display()
        ))),
        Ok(_) => Ok(()),
        // A directory that does not exist yet is created at start.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(invalid(format!("socket_dir {}: {e}", dir.display()))),
    }
}

/// `[a-z0-9][a-z0-9-]{0,62}`.
pub(crate) fn is_valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 63
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// The workspace bridge exposes `<name>-<port>.sock`; a per-connection
/// socket must never look like one.
fn looks_like_bridge_socket(name: &str) -> bool {
    // Installation IDs may consist entirely of digits. The workspace
    // bridge reserves the exact pod-<32 hex digits> form for private stdio.
    name.rsplit_once('-').is_some_and(|(prefix, tail)| {
        !(tail.is_empty() || prefix == "pod" && tail.len() == 32)
            && tail.bytes().all(|b| b.is_ascii_digit())
    })
}

fn has_nul(text: &str) -> bool {
    text.as_bytes().contains(&0)
}

fn validate_server(raw: RawServer) -> Result<Server, ConfigError> {
    let name = raw.name;
    if !is_valid_name(&name) {
        return Err(invalid(format!(
            "server name {name:?} must match [a-z0-9][a-z0-9-]{{0,62}}"
        )));
    }
    let kind = match (raw.kind, raw.max_connections) {
        (RawKind::Resident, None) => ServerKind::Resident,
        (RawKind::Resident, Some(_)) => {
            return Err(invalid(format!(
                "server {name}: max_connections applies only to per_connection servers"
            )))
        }
        (RawKind::PerConnection, cap) => {
            if looks_like_bridge_socket(&name) {
                return Err(invalid(format!(
                    "server {name}: a per_connection name must not end in -<digits>, \
                     or the workspace bridge would expose its socket as a TCP service"
                )));
            }
            let max_connections = cap.unwrap_or(DEFAULT_MAX_CONNECTIONS);
            if max_connections == 0 {
                return Err(invalid(format!(
                    "server {name}: max_connections must be at least 1"
                )));
            }
            ServerKind::PerConnection { max_connections }
        }
    };
    if raw.command.as_os_str().is_empty() {
        return Err(invalid(format!("server {name}: command is missing")));
    }
    if !raw.command.is_absolute() {
        return Err(invalid(format!(
            "server {name}: command must be an absolute path (children start with a cleared \
             environment, so there is no PATH lookup to rely on)"
        )));
    }
    if raw.command.to_string_lossy().contains('\0') || raw.args.iter().any(|a| has_nul(a)) {
        return Err(invalid(format!(
            "server {name}: command or args contain NUL"
        )));
    }
    for (key, value) in &raw.env {
        if !is_valid_env_key(key) || has_nul(value) {
            return Err(invalid(format!(
                "server {name}: env key {key:?} is not a valid variable name, or its value contains NUL"
            )));
        }
    }
    if let Some(dir) = &raw.working_dir {
        if !dir.is_absolute() {
            return Err(invalid(format!(
                "server {name}: working_dir must be an absolute path"
            )));
        }
    }
    if let Some(file) = &raw.env_file {
        if !file.is_absolute() {
            return Err(invalid(format!(
                "server {name}: env_file must be an absolute path"
            )));
        }
        // Checked now so a bad file fails `--check`, and again at every start.
        read_env_file(file).map_err(|e| invalid(format!("server {name}: {e}")))?;
    }
    let user = raw.user.map(|id| id_spec(&name, "user", id)).transpose()?;
    let group = raw
        .group
        .map(|id| id_spec(&name, "group", id))
        .transpose()?;
    if group.is_some() && user.is_none() {
        return Err(invalid(format!(
            "server {name}: group needs user; a group alone would leave the child running as \
             the hub's own user"
        )));
    }
    let idle_timeout = idle_timeout(&name, raw.idle_timeout_secs, kind)?;
    let scope_declared = raw.scope.is_some();
    Ok(Server {
        name,
        kind,
        command: raw.command,
        args: raw.args,
        env: raw.env,
        env_file: raw.env_file,
        working_dir: raw.working_dir,
        user,
        group,
        stderr: raw.stderr,
        idle_timeout,
        scope: raw.scope.unwrap_or(Scope::Node),
        scope_declared,
    })
}

/// How long a `per_connection` session may carry no traffic when the server
/// sets no `idle_timeout_secs`. One socket is shared by every member's
/// workspace and the number of sessions is capped, so a session that is held
/// open and silent would lock the others out.
const DEFAULT_IDLE_SECS: u64 = 3600;

/// The `idle_timeout_secs` setting: positive, and for `per_connection` only,
/// which has [`DEFAULT_IDLE_SECS`] when it is not set.
fn idle_timeout(
    name: &str,
    secs: Option<u64>,
    kind: ServerKind,
) -> Result<Option<Duration>, ConfigError> {
    match (secs, kind) {
        (None, ServerKind::Resident) => Ok(None),
        (None, ServerKind::PerConnection { .. }) => {
            Ok(Some(Duration::from_secs(DEFAULT_IDLE_SECS)))
        }
        (Some(0), _) => Err(invalid(format!(
            "server {name}: idle_timeout_secs must be at least 1"
        ))),
        (Some(secs), ServerKind::PerConnection { .. }) => Ok(Some(Duration::from_secs(secs))),
        (Some(_), ServerKind::Resident) => Err(invalid(format!(
            "server {name}: idle_timeout_secs applies only to per_connection servers"
        ))),
    }
}

/// A `user` or `group` value: a number (or digits in text) is an id, anything
/// else a name that must be plain.
fn id_spec(server: &str, key: &str, raw: RawId) -> Result<IdSpec, ConfigError> {
    match raw {
        RawId::Num(n) => Ok(IdSpec::Id(n)),
        RawId::Text(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => text
            .parse()
            .map(IdSpec::Id)
            .map_err(|_| invalid(format!("server {server}: {key} {text:?} is not a valid id"))),
        RawId::Text(text) => {
            let plain = !text.is_empty()
                && text.len() <= 64
                && !text.starts_with('-')
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$'));
            if plain {
                Ok(IdSpec::Name(text))
            } else {
                Err(invalid(format!(
                    "server {server}: {key} {text:?} is not a plain user or group name"
                )))
            }
        }
    }
}

fn is_valid_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Reads a `KEY=value` file for a child's environment.
///
/// The file is opened once and every check runs on that handle, so the file
/// cannot change between the check and the read. It must be a regular file
/// owned by root or by the daemon's own user, and readable by its owner
/// alone. Blank lines and lines starting with `#` are skipped; a value may be
/// wrapped in one pair of single or double quotes. The error text names the
/// file and, for a malformed line, its number: never a value.
pub(crate) fn read_env_file(path: &Path) -> Result<Vec<(String, String)>, String> {
    let file = fs::File::open(path).map_err(|e| format!("env_file {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("env_file {}: {e}", path.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_socket() {
        return Err(format!("env_file {} is not a regular file", path.display()));
    }
    let mode = meta.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "env_file {} is readable by group or others (mode {:o}); chmod 600",
            path.display(),
            mode & 0o777
        ));
    }
    let daemon_uid = rustix::process::getuid().as_raw();
    if meta.uid() != 0 && meta.uid() != daemon_uid {
        return Err(format!(
            "env_file {} is owned by neither root nor the hub's user",
            path.display()
        ));
    }
    let mut text = String::new();
    file.take(MAX_ENV_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("env_file {}: {e}", path.display()))?;
    if widen(text.len()) > MAX_ENV_FILE_BYTES {
        return Err(format!("env_file {} is larger than 1 MiB", path.display()));
    }
    let mut pairs = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let malformed = || {
            format!(
                "env_file {} line {} is not KEY=value",
                path.display(),
                index + 1
            )
        };
        let (key, value) = line.split_once('=').ok_or_else(malformed)?;
        let key = key.trim();
        if !is_valid_env_key(key) || has_nul(value) {
            return Err(malformed());
        }
        pairs.push((key.to_owned(), unquote(value.trim()).to_owned()));
    }
    Ok(pairs)
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn base(extra: &str) -> String {
        format!("socket_dir = \"/nonexistent-stratum-hub-test\"\n{extra}")
    }

    fn resident(extra: &str) -> String {
        base(&format!(
            "[[server]]\nname = \"web\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n{extra}"
        ))
    }

    fn message(result: Result<Config, ConfigError>) -> String {
        result
            .expect_err("the configuration must be refused")
            .to_string()
    }

    #[test]
    fn names_follow_the_documented_alphabet() {
        for good in ["a", "web-researcher", "0abc", &"a".repeat(63)] {
            assert!(is_valid_name(good), "{good} should be valid");
        }
        for bad in [
            "",
            "-a",
            "A",
            "a_b",
            "a.b",
            "a/b",
            "../x",
            &"a".repeat(64),
            "é",
        ] {
            assert!(!is_valid_name(bad), "{bad:?} should be invalid");
        }
    }

    #[test]
    fn a_minimal_config_gets_the_defaults() {
        let config = Config::parse(&resident("")).expect("valid");
        assert_eq!(config.port, DEFAULT_PORT, "default port label");
        assert_eq!(config.socket_mode, 0o600, "default mode");
        assert_eq!(config.limits, Limits::default(), "default limits");
        assert_eq!(
            config.socket_paths(),
            vec![PathBuf::from(
                "/nonexistent-stratum-hub-test/stratum-hub-9720.sock"
            )],
            "only the resident socket"
        );
    }

    #[test]
    fn a_bad_name_is_refused() {
        let text =
            base("[[server]]\nname = \"Bad_Name\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n");
        assert!(message(Config::parse(&text)).contains("must match"));
    }

    #[test]
    fn a_missing_or_relative_command_is_refused() {
        let missing = base("[[server]]\nname = \"a\"\nkind = \"resident\"\n");
        assert!(
            message(Config::parse(&missing)).contains("command"),
            "missing"
        );
        let relative = base("[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"sh\"\n");
        assert!(
            message(Config::parse(&relative)).contains("absolute"),
            "relative"
        );
    }

    #[test]
    fn unknown_keys_are_refused() {
        assert!(
            Config::parse(&resident("comand = \"x\"\n")).is_err(),
            "server key"
        );
        assert!(
            Config::parse(&base("surprise = 1\n")).is_err(),
            "top-level key"
        );
        assert!(
            Config::parse(&base("[limits]\nmax_body = 1\n")).is_err(),
            "limits key"
        );
    }

    #[test]
    fn duplicate_names_are_refused_across_kinds() {
        let text = base(
            "[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n\
             [[server]]\nname = \"a\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n",
        );
        assert!(message(Config::parse(&text)).contains("twice"));
    }

    #[test]
    fn a_per_connection_name_must_not_look_like_a_bridge_socket() {
        for name in [
            "memory-8080",
            "stratum-hub-9720",
            "x-1",
            "pod-00080",
            "other-00000000000000000000000000000001",
        ] {
            let text = base(&format!(
                "[[server]]\nname = \"{name}\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n"
            ));
            assert!(
                message(Config::parse(&text)).contains("-<digits>"),
                "{name} must be refused"
            );
        }
        let ok = base(
            "[[server]]\nname = \"memory-v2\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n",
        );
        assert!(Config::parse(&ok).is_ok(), "a non-numeric suffix is fine");
        let pod = ok.replace("memory-v2", &format!("pod-{:032}", 8080));
        assert!(
            Config::parse(&pod).is_ok(),
            "a numeric installation is valid"
        );
    }

    #[test]
    fn max_connections_belongs_to_per_connection_only() {
        assert!(Config::parse(&resident("max_connections = 2\n")).is_err());
        let zero = base("[[server]]\nname = \"a\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\nmax_connections = 0\n");
        assert!(Config::parse(&zero).is_err());
    }

    #[test]
    fn socket_mode_must_be_octal_and_at_most_777() {
        for bad in ["rw", "1000", "9"] {
            let text = format!("socket_mode = \"{bad}\"\n{}", resident(""));
            assert!(Config::parse(&text).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn a_zero_limit_is_refused() {
        let text = format!("{}\n[limits]\nrequest_timeout_secs = 0\n", base(""));
        assert!(message(Config::parse(&text)).contains("request_timeout_secs"));
    }

    #[test]
    fn a_symlinked_socket_dir_is_refused() {
        let temp = tempfile::tempdir().expect("tempdir");
        let real = temp.path().join("real");
        fs::create_dir(&real).expect("mkdir");
        let link = temp.path().join("link");
        symlink(&real, &link).expect("symlink");
        let text = format!("socket_dir = {:?}\n", link.display().to_string());
        assert!(message(Config::parse(&text)).contains("symlink"));
    }

    fn env_file(mode: u32, content: &str) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("server.env");
        fs::write(&path, content).expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod");
        (temp, path)
    }

    #[test]
    fn a_world_or_group_readable_env_file_is_refused() {
        for mode in [0o644, 0o640, 0o604] {
            let (_dir, path) = env_file(mode, "KEY=value\n");
            let text = resident(&format!("env_file = {:?}\n", path.display().to_string()));
            let message = message(Config::parse(&text));
            assert!(
                message.contains("readable by group or others"),
                "{mode:o}: {message}"
            );
            assert!(
                !message.contains("value"),
                "the value must not appear: {message}"
            );
        }
    }

    #[test]
    fn an_env_file_must_be_a_regular_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let text = resident(&format!(
            "env_file = {:?}\n",
            temp.path().display().to_string()
        ));
        assert!(message(Config::parse(&text)).contains("regular file"));
    }

    #[test]
    fn env_files_parse_comments_quotes_and_blank_lines() {
        let (_dir, path) = env_file(
            0o600,
            "# a comment\n\nA=1\nB = \"two words\"\nC='x=y'\nD=\n",
        );
        let pairs = read_env_file(&path).expect("valid");
        assert_eq!(
            pairs,
            vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), "two words".to_owned()),
                ("C".to_owned(), "x=y".to_owned()),
                ("D".to_owned(), String::new()),
            ]
        );
    }

    #[test]
    fn a_malformed_env_line_names_its_number_not_its_content() {
        let (_dir, path) = env_file(0o600, "A=1\nSECRET-without-equals\n");
        let error = read_env_file(&path).expect_err("malformed");
        assert!(error.contains("line 2"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }

    #[test]
    fn credential_options_match_by_whole_name_segment() {
        for arg in [
            "--api-key=x",
            "--api_key",
            "--API-KEY=x",
            "--apikey=x",
            "--apiKey",
            "--token",
            "--auth-token=x",
            "--access_token",
            "--client-secret",
            "--secrets-file",
            "--password=x",
            "--passwd",
            "--auth",
            "--authorization=x",
            "--credentials",
            "--bearer",
            "--private-key=x",
            "--private_key",
            "--access-key",
            "--access_keys",
            "-token",
        ] {
            assert!(credential_shaped_argument(arg), "{arg} should match");
        }
        // A count of model tokens is not a credential; nor is a plural the
        // list does not name.
        for arg in ["--max-tokens", "--max_tokens=4096", "--tokens", "--authors"] {
            assert!(!credential_shaped_argument(arg), "{arg} must not match");
        }
    }

    #[test]
    fn urls_with_user_information_match() {
        for arg in [
            "https://user:pass@example.org/mcp",
            "postgres://token@db.internal/x",
            "--url=https://u:p@host",
            "HTTPS://USER:PASS@HOST",
        ] {
            assert!(credential_shaped_argument(arg), "{arg} should match");
        }
        for arg in [
            "https://example.org/a@b",
            "https://example.org/?mail=a@b",
            "https://example.org:8080/mcp",
            "user@example.org",
        ] {
            assert!(!credential_shaped_argument(arg), "{arg} must not match");
        }
    }

    #[test]
    fn well_known_secret_prefixes_match() {
        for arg in [
            "Bearer abc",
            "bearer abc",
            "sk-abc",
            "SK-abc",
            "ghp_abc",
            "gho_abc",
            "ghs_abc",
            "github_pat_abc",
            "xoxb-1-2",
            "xoxp-1-2",
            "glpat-abc",
            "AKIAIOSFODNN7EXAMPLE",
            "--key=sk-abc",
            "--header=Bearer abc",
        ] {
            assert!(credential_shaped_argument(arg), "{arg} should match");
        }
    }

    #[test]
    fn ordinary_arguments_do_not_match() {
        for arg in [
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "/data",
            "--port",
            "8080",
            "--port=8080",
            "--author",
            "--author-name",
            "--authority=x",
            "--tokenizer",
            "--keyboard",
            "--key",
            "--public-key",
            "--skip",
            "task-runner",
            "Bearer",
            "akin",
            "",
        ] {
            assert!(!credential_shaped_argument(arg), "{arg:?} must not match");
        }
    }

    #[test]
    fn debug_output_never_shows_an_environment_value() {
        let config = Config::parse(&resident("env = { API_KEY = \"hunter2\" }\n")).expect("valid");
        for shown in [format!("{config:?}"), format!("{:?}", config.servers()[0])] {
            assert!(!shown.contains("hunter2"), "{shown}");
            assert!(
                shown.contains("API_KEY") && shown.contains("***"),
                "{shown}"
            );
        }
    }

    #[test]
    fn defaults_for_the_hardened_settings() {
        let limits = Limits::default();
        assert_eq!(limits.max_body_bytes, 1024 * 1024);
        assert_eq!(limits.restart_stable_secs, 30);
        let config = Config::parse(&resident("")).expect("valid");
        let server = &config.servers()[0];
        assert_eq!(server.stderr, StderrMode::Count);
        assert_eq!((&server.user, &server.group), (&None, &None));
        assert_eq!(server.idle_timeout, None, "a resident server has none");
    }

    /// A `per_connection` server with no `idle_timeout_secs` has a default,
    /// not no limit: its socket is shared and its sessions are capped.
    #[test]
    fn a_per_connection_server_has_a_default_idle_timeout() {
        let config = Config::parse(&base(
            "[[server]]\nname = \"a\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n",
        ))
        .expect("valid");
        assert_eq!(
            config.servers()[0].idle_timeout,
            Some(Duration::from_secs(3600))
        );
    }

    #[test]
    fn users_and_groups_are_numbers_or_plain_names() {
        let config = Config::parse(&resident("user = 1000\ngroup = \"docker\"\n")).expect("valid");
        let server = &config.servers()[0];
        assert_eq!(server.user, Some(IdSpec::Id(1000)));
        assert_eq!(server.group, Some(IdSpec::Name("docker".to_owned())));
        let digits = Config::parse(&resident("user = \"1000\"\n")).expect("valid");
        assert_eq!(
            digits.servers()[0].user,
            Some(IdSpec::Id(1000)),
            "digits are an id"
        );
        for bad in [
            "user = \"\"",
            "user = \"a:b\"",
            "user = \"a b\"",
            "user = \"-x\"",
            "user = 4294967296",
        ] {
            assert!(
                Config::parse(&resident(&format!("{bad}\n"))).is_err(),
                "{bad}"
            );
        }
        assert!(
            Config::parse(&resident("group = 5\n")).is_err(),
            "group alone"
        );
        assert!(
            Config::parse(&resident("user = 1\ngroups = [1]\n")).is_err(),
            "no groups key"
        );
    }

    #[test]
    fn stderr_and_idle_timeout_are_validated() {
        let ok = Config::parse(&resident("stderr = \"journal\"\n")).expect("valid");
        assert_eq!(ok.servers()[0].stderr, StderrMode::Journal);
        assert!(Config::parse(&resident("stderr = \"all\"\n")).is_err());
        assert!(
            Config::parse(&resident("idle_timeout_secs = 5\n")).is_err(),
            "resident"
        );
        let per = |extra: &str| {
            base(&format!(
                "[[server]]\nname = \"a\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n{extra}"
            ))
        };
        let idle = Config::parse(&per("idle_timeout_secs = 5\n")).expect("valid");
        assert_eq!(idle.servers()[0].idle_timeout, Some(Duration::from_secs(5)));
        assert!(Config::parse(&per("idle_timeout_secs = 0\n")).is_err());
    }

    #[test]
    fn socket_paths_are_bounded() {
        let long = "a".repeat(120);
        let text = format!(
            "socket_dir = \"/{long}\"\n[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n"
        );
        assert!(message(Config::parse(&text)).contains("longer than"));
    }
}
