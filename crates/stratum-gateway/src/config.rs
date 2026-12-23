//! The gateway's host-only configuration: parsing and validation.
//!
//! The file is TOML and every table refuses keys it does not know.
//! [`Config::parse`] checks everything that can be checked without opening a
//! connection: names, grants, budgets, each route's URL and plaintext rule,
//! and the ownership and mode of every file and directory it names. A file
//! is opened first and checked through the open descriptor, so what is
//! checked is what is read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Read as _};
use std::net::IpAddr;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{de, Deserialize, Deserializer};
use stratum_node_core::DidNostr;
use zeroize::Zeroizing;

/// Longest path `bind(2)` and `connect(2)` accept for a Unix socket, without
/// the final NUL.
const MAX_SOCKET_PATH: usize = 107;
/// Most bytes of a key file the gateway will read. The bound only stops a
/// mistaken path to a large file.
const MAX_KEY_FILE_BYTES: u64 = 4096;
/// The file name of every member's socket, inside the member's directory.
pub(crate) const SOCKET_FILE: &str = "gateway.sock";
/// Where most Linux distributions keep the public certificate authorities.
const DEFAULT_CA_FILE: &str = "/etc/ssl/certs/ca-certificates.crt";

/// An error found while loading or validating the configuration.
///
/// Messages name the setting at fault and never include a key.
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
}

fn invalid(message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(message.into())
}

fn widen(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Bounds on what a member, or an upstream, can make the gateway spend.
///
/// Every field has a default; the `[limits]` table overrides any of them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct Limits {
    /// Largest accepted request body in bytes (default 4 MiB).
    pub max_request_bytes: usize,
    /// Most request-body bytes of one member held at once (default 16 MiB).
    /// A request counts its declared length, or `max_request_bytes` when it
    /// declares none, from before its body is read until it has been sent.
    pub max_in_flight_bytes_per_member: usize,
    /// Most request-body bytes held at once across every member (default
    /// 256 MiB), counted the same way.
    pub max_in_flight_bytes: usize,
    /// Largest buffered (not streamed) upstream answer in bytes (default
    /// 4 MiB); a larger one is answered 502.
    pub max_response_bytes: usize,
    /// Most bytes of one streamed answer (default 64 MiB); the stream is cut
    /// there.
    pub max_stream_bytes: u64,
    /// Longest line of a streamed answer that is held to be read for usage,
    /// in bytes (default 1 MiB). A longer line is forwarded unread.
    pub max_line_bytes: usize,
    /// Seconds to receive a request head (default 10).
    pub header_timeout_secs: u64,
    /// Seconds to receive a request body once its head is in (default 60).
    pub body_timeout_secs: u64,
    /// Seconds to connect to an upstream, including TLS (default 15).
    pub connect_timeout_secs: u64,
    /// Seconds an upstream has to begin its answer (default 300).
    pub response_timeout_secs: u64,
    /// Longest silence inside an upstream answer, in seconds (default 120).
    pub stream_idle_secs: u64,
    /// Seconds one request may take in all (default 1800).
    pub request_timeout_secs: u64,
    /// Connections served at once across every member (default 256). At
    /// least `max_connections_per_member` for each configured member.
    pub max_connections: usize,
    /// Connections of one member served at once (default 16); one more is
    /// closed as it is accepted.
    pub max_connections_per_member: usize,
    /// Requests of one member in flight at once (default 8).
    pub max_in_flight_per_member: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_bytes: 4 * 1024 * 1024,
            max_in_flight_bytes_per_member: 16 * 1024 * 1024,
            max_in_flight_bytes: 256 * 1024 * 1024,
            max_response_bytes: 4 * 1024 * 1024,
            max_stream_bytes: 64 * 1024 * 1024,
            max_line_bytes: 1024 * 1024,
            header_timeout_secs: 10,
            body_timeout_secs: 60,
            connect_timeout_secs: 15,
            response_timeout_secs: 300,
            stream_idle_secs: 120,
            request_timeout_secs: 1800,
            max_connections: 256,
            max_connections_per_member: 16,
            max_in_flight_per_member: 8,
        }
    }
}

impl Limits {
    fn validate(&self) -> Result<(), ConfigError> {
        let positive = [
            ("max_request_bytes", widen(self.max_request_bytes)),
            (
                "max_in_flight_bytes_per_member",
                widen(self.max_in_flight_bytes_per_member),
            ),
            ("max_in_flight_bytes", widen(self.max_in_flight_bytes)),
            ("max_response_bytes", widen(self.max_response_bytes)),
            ("max_stream_bytes", self.max_stream_bytes),
            ("max_line_bytes", widen(self.max_line_bytes)),
            ("header_timeout_secs", self.header_timeout_secs),
            ("body_timeout_secs", self.body_timeout_secs),
            ("connect_timeout_secs", self.connect_timeout_secs),
            ("response_timeout_secs", self.response_timeout_secs),
            ("stream_idle_secs", self.stream_idle_secs),
            ("request_timeout_secs", self.request_timeout_secs),
            ("max_connections", widen(self.max_connections)),
            (
                "max_connections_per_member",
                widen(self.max_connections_per_member),
            ),
            (
                "max_in_flight_per_member",
                widen(self.max_in_flight_per_member),
            ),
        ];
        for (name, value) in positive {
            if value == 0 {
                return Err(invalid(format!("limits.{name} must be at least 1")));
            }
        }
        if self.max_request_bytes > self.max_in_flight_bytes_per_member {
            return Err(invalid(
                "limits.max_request_bytes must be at most limits.max_in_flight_bytes_per_member",
            ));
        }
        if self.max_in_flight_bytes_per_member > self.max_in_flight_bytes {
            return Err(invalid(
                "limits.max_in_flight_bytes_per_member must be at most limits.max_in_flight_bytes",
            ));
        }
        // Counted in permits of a semaphore, taken 32 bits at a time.
        if u32::try_from(self.max_in_flight_bytes).is_err() {
            return Err(invalid(
                "limits.max_in_flight_bytes must be at most 4294967295",
            ));
        }
        if self.max_connections_per_member < self.max_in_flight_per_member {
            return Err(invalid(
                "limits.max_connections_per_member must be at least \
                 limits.max_in_flight_per_member: each request in flight holds a connection",
            ));
        }
        Ok(())
    }

    /// Refuses limits under which one member's connections could keep
    /// another member from being served.
    fn fit(&self, members: usize) -> Result<(), ConfigError> {
        let needed = members.saturating_mul(self.max_connections_per_member);
        if needed > self.max_connections {
            return Err(invalid(format!(
                "limits.max_connections is {} and {members} members may each hold \
                 limits.max_connections_per_member = {}; raise max_connections to at least \
                 {needed} (and LimitNOFILE with it), or lower the per-member limit, so no \
                 member's connections can use up another's",
                self.max_connections, self.max_connections_per_member
            )));
        }
        Ok(())
    }

    pub(crate) fn header_timeout(&self) -> Duration {
        Duration::from_secs(self.header_timeout_secs)
    }

    pub(crate) fn body_timeout(&self) -> Duration {
        Duration::from_secs(self.body_timeout_secs)
    }

    pub(crate) fn connect_timeout(&self) -> Duration {
        Duration::from_secs(self.connect_timeout_secs)
    }

    pub(crate) fn response_timeout(&self) -> Duration {
        Duration::from_secs(self.response_timeout_secs)
    }

    pub(crate) fn stream_idle(&self) -> Duration {
        Duration::from_secs(self.stream_idle_secs)
    }

    pub(crate) fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }
}

/// The wire format a route speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Api {
    /// `POST <base_url>/chat/completions`, usage as `prompt_tokens` and
    /// `completion_tokens`.
    Openai,
    /// `POST <base_url>/v1/messages`, usage as `input_tokens` and
    /// `output_tokens`.
    Anthropic,
    /// `POST <base_url>`, one JSON-RPC message of the Model Context Protocol
    /// per request, answered whole. The route offers tools, not models.
    Mcp,
}

impl Api {
    /// The name used in the configuration and in answers.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Mcp => "mcp",
        }
    }
}

/// Whether a route's upstream is on the operator's own network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Locality {
    /// The upstream resolves only to addresses that are not public. No
    /// consent is needed.
    Local,
    /// The upstream resolves only to public addresses. A member needs a
    /// recorded consent to use it.
    Remote,
}

impl Locality {
    /// The name used in the configuration and in answers.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

/// The header a route's key is sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum AuthStyle {
    /// `authorization: Bearer <key>`.
    Bearer,
    /// `x-api-key: <key>`.
    XApiKey,
}

/// The request field a missing output limit is written into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MaxTokensField {
    /// `max_tokens`.
    MaxTokens,
    /// `max_completion_tokens`.
    MaxCompletionTokens,
}

impl MaxTokensField {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::MaxTokens => "max_tokens",
            Self::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

/// Whether a route passes on a request that asks the upstream to run a
/// tool or a connector itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerTools {
    /// Such a request is refused. The default.
    Refused,
    /// The operator set `server_tools = true`.
    Allowed,
}

/// A budget's period, a UTC calendar unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Period {
    /// From 00:00 UTC to the next.
    Day,
    /// From 00:00 UTC on the first of the month to the next first.
    Month,
}

impl Period {
    /// The name used in the configuration and in answers.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Month => "month",
        }
    }
}

/// A route's API key. `Debug` shows `***`, and the bytes are zeroed when the
/// value is dropped.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(Zeroizing<String>);

impl Secret {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// One model a route offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model {
    /// The name a member asks for.
    pub(crate) name: String,
    /// The name the upstream is sent.
    pub(crate) upstream: String,
    /// Price of a million input tokens, in millionths of the operator's unit.
    pub(crate) input_price: u64,
    /// Price of a million output tokens, likewise.
    pub(crate) output_price: u64,
}

/// One validated route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub(crate) name: String,
    pub(crate) api: Api,
    pub(crate) locality: Locality,
    pub(crate) data_class: String,
    pub(crate) tls: bool,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) path_prefix: String,
    pub(crate) plaintext_lan: bool,
    pub(crate) key: Option<Secret>,
    pub(crate) auth: AuthStyle,
    pub(crate) models: Vec<Model>,
    pub(crate) max_output_tokens: u64,
    pub(crate) stream_usage: bool,
    /// The field the route's own `max_tokens_field` names; `None` when the
    /// operator left it unset, and a request's own field then stands.
    pub(crate) max_tokens_field: Option<MaxTokensField>,
    /// The values of a member's `anthropic-beta` header that reach the
    /// upstream. Empty: the header, and `?beta=true`, are dropped.
    pub(crate) anthropic_beta: BTreeSet<String>,
    /// Whether a request may define tools the upstream itself runs.
    pub(crate) server_tools: ServerTools,
    /// The tool names a member may call on a route of the mcp API; empty on
    /// every other route.
    pub(crate) tools: Vec<String>,
}

impl Route {
    /// The route's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The upstream's host, as written in `base_url`: what a consent names.
    #[must_use]
    pub fn upstream_host(&self) -> &str {
        &self.host
    }

    /// Whether the route is local or remote.
    #[must_use]
    pub fn locality(&self) -> Locality {
        self.locality
    }
}

/// One budget of one member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Budget {
    pub(crate) name: String,
    pub(crate) period: Period,
    pub(crate) tokens: Option<u64>,
    pub(crate) cost_micros: Option<u64>,
    /// The most settled requests, chat and tool calls alike, on the routes
    /// it covers in its period.
    pub(crate) requests: Option<u64>,
    /// The routes it covers, by name; `None` covers every route, including
    /// one since removed from the configuration.
    pub(crate) routes: Option<BTreeSet<String>>,
}

impl Budget {
    pub(crate) fn covers(&self, route: &str) -> bool {
        self.routes.as_ref().is_none_or(|set| set.contains(route))
    }
}

/// One validated member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub(crate) id: String,
    /// Indices into [`Config::routes`].
    pub(crate) routes: Vec<usize>,
    pub(crate) budgets: Vec<Budget>,
}

impl Member {
    /// The member's public key, 64 lower-case hex characters.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// What the gateway does about a tool call that needs a signed decision and
/// does not cite one that approves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DecisionMode {
    /// Log what would be refused, and carry the call.
    #[default]
    Report,
    /// Refuse the call.
    Enforce,
}

impl DecisionMode {
    /// The mode as the configuration writes it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Report => "report",
            Self::Enforce => "enforce",
        }
    }
}

/// The `[tool_decisions]` table: how calls of a tool that needs a decision,
/// or that has no class, are treated. Without the table the gateway reports.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct ToolDecisions {
    /// Report (the default) or enforce.
    pub mode: DecisionMode,
    /// The public keys, 64 lower-case hex characters each, whose approval
    /// counts. With none, no decision is accepted.
    #[serde(deserialize_with = "read_approvers")]
    pub approvers: BTreeSet<String>,
    /// Seconds after it is signed that an approval may be used (default
    /// 3600).
    pub max_age_secs: u64,
}

impl Default for ToolDecisions {
    fn default() -> Self {
        Self {
            mode: DecisionMode::Report,
            approvers: BTreeSet::new(),
            max_age_secs: 3600,
        }
    }
}

/// Reads `approvers`. What is wrong with an entry is said by its position and
/// never by its value: the likeliest mistake is a secret key.
fn read_approvers<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeSet<String>, D::Error> {
    let toml::Value::Array(entries) = toml::Value::deserialize(deserializer)? else {
        return Err(de::Error::custom(
            "tool_decisions: approvers must be a list; what is there is not shown, as it may be a \
             secret key",
        ));
    };
    let mut approvers = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let key = entry
            .as_str()
            .filter(|text| DidNostr::from_hex(text).is_ok())
            .ok_or_else(|| {
                de::Error::custom(format!(
                    "tool_decisions: entry {} of approvers is not a public key as 64 lower-case \
                     hex characters; it is not shown, as it may be a secret key",
                    index + 1
                ))
            })?;
        approvers.insert(key.to_owned());
    }
    Ok(approvers)
}

impl ToolDecisions {
    fn validate(&self) -> Result<(), ConfigError> {
        if self.max_age_secs == 0 {
            return Err(invalid("tool_decisions: max_age_secs must be at least 1"));
        }
        Ok(())
    }
}

/// A validated gateway configuration.
///
/// Built only by [`Config::parse`] or [`Config::load`], so holding one means
/// the checks in the module documentation have passed. Its `Debug` output
/// shows every key as `***`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub(crate) socket_dir: PathBuf,
    pub(crate) socket_owner: Option<u32>,
    pub(crate) socket_mode: u32,
    pub(crate) state_dir: PathBuf,
    pub(crate) ca_file: PathBuf,
    pub(crate) consent_file: Option<PathBuf>,
    pub(crate) limits: Limits,
    pub(crate) tool_decisions: ToolDecisions,
    pub(crate) routes: Vec<Route>,
    pub(crate) members: Vec<Member>,
    /// Set only by the tests' constructor: a `remote` route may then be plain
    /// HTTP and resolve to loopback.
    pub(crate) loopback_remote: bool,
}

// No `Debug` on the raw tables: nothing here holds a key, but the habit
// keeps a later field from leaking one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    socket_dir: PathBuf,
    socket_owner: Option<u32>,
    #[serde(default = "default_mode")]
    socket_mode: String,
    state_dir: PathBuf,
    ca_file: Option<PathBuf>,
    consent_file: Option<PathBuf>,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    tool_decisions: ToolDecisions,
    #[serde(default)]
    route: Vec<RawRoute>,
    #[serde(default)]
    member: Vec<RawMember>,
}

fn default_mode() -> String {
    "600".to_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModelTable {
    name: String,
    upstream: Option<String>,
    input_price: Option<u64>,
    output_price: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoute {
    name: String,
    base_url: String,
    api: Api,
    locality: Locality,
    data_class: String,
    /// Each a name, or a table read as [`RawModelTable`]; taken as plain
    /// values so a mistyped key in a table is reported by its name.
    models: Option<Vec<toml::Value>>,
    key_file: Option<PathBuf>,
    auth: Option<AuthStyle>,
    #[serde(default)]
    plaintext_lan: bool,
    input_price: Option<u64>,
    output_price: Option<u64>,
    max_output_tokens: Option<u64>,
    stream_usage: Option<bool>,
    max_tokens_field: Option<MaxTokensField>,
    anthropic_beta: Option<Vec<String>>,
    server_tools: Option<bool>,
    /// The tool names a route of the mcp API may call.
    tools: Option<Vec<String>>,
}

/// The default `max_output_tokens` of a route.
fn default_max_output_tokens() -> u64 {
    32_768
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBudget {
    name: String,
    period: Period,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
    requests: Option<u64>,
    routes: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMember {
    id: String,
    #[serde(default)]
    routes: Vec<String>,
    #[serde(default)]
    budget: Vec<RawBudget>,
}

/// Which rules a route's URL is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rules {
    /// The daemon's: a remote route is `https` and public.
    Production,
    /// The tests': a remote route may be plain HTTP on loopback.
    Tests,
}

impl Config {
    /// Reads and validates the configuration at `path`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Read`] if the file cannot be read, otherwise the errors
    /// of [`Config::parse`].
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let read = |source| ConfigError::Read {
            path: path.to_owned(),
            source,
        };
        // Whoever can write this file can grant routes and name key files.
        let mut file = open_checked(path, Follow::Yes, 0o022)
            .map_err(|why| invalid(format!("the configuration file {why}")))?
            .map_err(read)?;
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(read)?;
        Self::parse(&text)
    }

    /// Validates configuration text.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Parse`] for text that is not valid TOML for the schema
    /// or has an unknown key; [`ConfigError::Invalid`] for every refusal in
    /// case G30 of the contract, such as a bad member, a duplicate name, a
    /// grant of an unknown route, a `remote` route over `http`, or a key file
    /// that is not private.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Self::parse_inner(text, Rules::Production)
    }

    /// [`Config::parse`] for tests: a `remote` route may be plain HTTP and
    /// may resolve to a loopback address, so a stand-in upstream in the test
    /// process can play a remote provider. Compiled only with the
    /// `test-util` feature, which the daemon's binary is built without.
    ///
    /// # Errors
    ///
    /// As [`Config::parse`], less the `remote` over `http` refusal.
    #[cfg(feature = "test-util")]
    pub fn parse_for_tests(text: &str) -> Result<Self, ConfigError> {
        Self::parse_inner(text, Rules::Tests)
    }

    fn parse_inner(text: &str, rules: Rules) -> Result<Self, ConfigError> {
        let raw: RawConfig =
            toml::from_str(text).map_err(|e| ConfigError::Parse(e.message().to_owned()))?;
        raw.limits.validate()?;
        raw.tool_decisions.validate()?;
        let socket_mode = parse_mode(&raw.socket_mode)?;
        check_dir_setting("socket_dir", &raw.socket_dir)?;
        check_dir_setting("state_dir", &raw.state_dir)?;
        let ca_file = raw
            .ca_file
            .unwrap_or_else(|| PathBuf::from(DEFAULT_CA_FILE));
        if !ca_file.is_absolute() {
            return Err(invalid("ca_file must be an absolute path"));
        }
        if let Some(file) = &raw.consent_file {
            if !file.is_absolute() {
                return Err(invalid("consent_file must be an absolute path"));
            }
        }

        let mut routes = Vec::with_capacity(raw.route.len());
        let mut route_names = BTreeMap::new();
        let mut offered: BTreeMap<(Api, String), String> = BTreeMap::new();
        for entry in raw.route {
            let route = validate_route(entry, rules)?;
            if route_names
                .insert(route.name.clone(), routes.len())
                .is_some()
            {
                return Err(invalid(format!("route {:?} is listed twice", route.name)));
            }
            for model in &route.models {
                if let Some(other) =
                    offered.insert((route.api, model.name.clone()), route.name.clone())
                {
                    return Err(invalid(format!(
                        "model {:?} is offered by routes {other} and {} of the {} API; a \
                         request names only the model, so give one of them another name \
                         with `upstream`",
                        model.name,
                        route.name,
                        route.api.as_str()
                    )));
                }
            }
            routes.push(route);
        }

        let mut members = Vec::with_capacity(raw.member.len());
        let mut ids = BTreeSet::new();
        for (index, entry) in raw.member.into_iter().enumerate() {
            let member = validate_member(index + 1, entry, &route_names)?;
            if !ids.insert(member.id.clone()) {
                return Err(invalid(format!("member {} is listed twice", member.id)));
            }
            members.push(member);
        }
        raw.limits.fit(members.len())?;

        let config = Self {
            socket_dir: raw.socket_dir,
            socket_owner: raw.socket_owner,
            socket_mode,
            state_dir: raw.state_dir,
            ca_file,
            consent_file: raw.consent_file,
            limits: raw.limits,
            tool_decisions: raw.tool_decisions,
            routes,
            members,
            loopback_remote: rules == Rules::Tests,
        };
        for member in &config.members {
            let path = config.socket_path(member);
            if path.as_os_str().len() > MAX_SOCKET_PATH {
                let room = MAX_SOCKET_PATH.saturating_sub(member.id.len() + SOCKET_FILE.len() + 2);
                return Err(invalid(format!(
                    "socket_dir is too long: a member's socket path may be {MAX_SOCKET_PATH} \
                     bytes, which leaves socket_dir {room}"
                )));
            }
        }
        Ok(config)
    }

    /// The directory that holds one directory per member.
    #[must_use]
    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    /// The configured members, in file order.
    #[must_use]
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The configured routes, in file order.
    #[must_use]
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// A member's socket, `<socket_dir>/<member>/gateway.sock`.
    #[must_use]
    pub fn socket_path(&self, member: &Member) -> PathBuf {
        self.socket_dir.join(&member.id).join(SOCKET_FILE)
    }

    /// The usage database, `<state_dir>/usage.sqlite`.
    #[must_use]
    pub fn database_path(&self) -> PathBuf {
        self.state_dir.join("usage.sqlite")
    }

    /// The decisions already used, `<state_dir>/decisions.sqlite`. The file
    /// exists only once the gateway has run in enforce mode.
    #[must_use]
    pub fn decisions_path(&self) -> PathBuf {
        self.state_dir.join("decisions.sqlite")
    }

    /// How calls that need a signed decision are treated.
    #[must_use]
    pub fn tool_decisions(&self) -> &ToolDecisions {
        &self.tool_decisions
    }

    /// The file consent is read from, if one is configured.
    #[must_use]
    pub fn consent_file(&self) -> Option<&Path> {
        self.consent_file.as_deref()
    }

    /// The routes granted to `member`.
    pub(crate) fn granted<'a>(&'a self, member: &'a Member) -> impl Iterator<Item = &'a Route> {
        member.routes.iter().map(|&index| &self.routes[index])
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

/// A directory setting: absolute, and if it exists a real directory that
/// only its owner can write, owned by root or the gateway's user.
fn check_dir_setting(name: &str, dir: &Path) -> Result<(), ConfigError> {
    if !dir.is_absolute() {
        return Err(invalid(format!("{name} must be an absolute path")));
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(invalid(format!(
            "{name} {} is a symlink; name the real directory",
            dir.display()
        ))),
        Ok(meta) if !meta.is_dir() => Err(invalid(format!(
            "{name} {} is not a directory",
            dir.display()
        ))),
        Ok(meta) if meta.mode() & 0o022 != 0 => Err(invalid(format!(
            "{name} {} is writable by group or others",
            dir.display()
        ))),
        Ok(meta) if !owned_by_us(&meta) => Err(invalid(format!(
            "{name} {} is owned by neither root nor the gateway's user",
            dir.display()
        ))),
        Ok(_) => Ok(()),
        // A directory that does not exist yet is created at start.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(invalid(format!("{name} {}: {e}", dir.display()))),
    }
}

pub(crate) fn owned_by_us(meta: &fs::Metadata) -> bool {
    meta.uid() == 0 || meta.uid() == rustix::process::getuid().as_raw()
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

/// A member: 64 lower-case hex characters.
pub(crate) fn is_valid_member(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A model name: 1 to 128 visible ASCII characters.
fn is_valid_model(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name.bytes().all(|b| b.is_ascii_graphic())
}

/// The parts of a `base_url` the gateway connects by.
struct BaseUrl {
    tls: bool,
    host: String,
    port: u16,
    path_prefix: String,
}

fn parse_base_url(route: &str, text: &str) -> Result<BaseUrl, ConfigError> {
    let bad = |why: &str| invalid(format!("route {route}: base_url {why}"));
    if text.contains(['?', '#']) {
        return Err(bad("must not have a query or a fragment"));
    }
    let uri: hyper::Uri = text.parse().map_err(|_| bad("is not a URL"))?;
    let tls = match uri.scheme_str() {
        Some("https") => true,
        Some("http") => false,
        _ => return Err(bad("must begin with https:// or http://")),
    };
    let authority = uri.authority().ok_or_else(|| bad("has no host"))?;
    if authority.as_str().contains('@') {
        return Err(bad("must not hold credentials; a key belongs in key_file"));
    }
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(bad("has no host"));
    }
    let port = authority.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let path_prefix = uri.path().trim_end_matches('/').to_owned();
    Ok(BaseUrl {
        tls,
        host,
        port,
        path_prefix,
    })
}

/// Whether `host`, as written, can only be this machine.
fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn validate_route(raw: RawRoute, rules: Rules) -> Result<Route, ConfigError> {
    let name = raw.name.clone();
    if !is_valid_name(&name) {
        return Err(invalid(format!(
            "route name {name:?} must match [a-z0-9][a-z0-9-]{{0,62}}"
        )));
    }
    if !is_valid_name(&raw.data_class) {
        return Err(invalid(format!(
            "route {name}: data_class {:?} must match [a-z0-9][a-z0-9-]{{0,62}}",
            raw.data_class
        )));
    }
    let url = parse_base_url(&name, &raw.base_url)?;
    match (raw.locality, url.tls) {
        (Locality::Remote, false) if rules == Rules::Production => {
            return Err(invalid(format!(
                "route {name}: a remote route must use https; plain http would send prompts \
                 and the key across the internet unencrypted"
            )));
        }
        (Locality::Local, false) if !raw.plaintext_lan && !is_loopback_host(&url.host) => {
            return Err(invalid(format!(
                "route {name}: http to {} sends prompts across the network unencrypted; use \
                 https, or set plaintext_lan = true to accept that on your own network",
                url.host
            )));
        }
        _ => {}
    }
    if raw.plaintext_lan && (url.tls || raw.locality == Locality::Remote) {
        return Err(invalid(format!(
            "route {name}: plaintext_lan applies only to a local route over http"
        )));
    }
    if raw.plaintext_lan && raw.key_file.is_some() {
        return Err(invalid(format!(
            "route {name}: plaintext_lan with key_file would send the key across the network \
             unencrypted; a route with a key uses https (or http to this machine only)"
        )));
    }
    let tools = validate_kind(&name, &raw)?;
    let anthropic_beta = validate_beta(&name, raw.api, raw.anthropic_beta.unwrap_or_default())?;
    let max_output_tokens = raw
        .max_output_tokens
        .unwrap_or_else(default_max_output_tokens);
    if max_output_tokens == 0 {
        return Err(invalid(format!(
            "route {name}: max_output_tokens must be at least 1"
        )));
    }
    let models = validate_offered(
        &name,
        raw.models,
        raw.input_price.unwrap_or(0),
        raw.output_price.unwrap_or(0),
    )?;
    let key = match &raw.key_file {
        None => None,
        Some(file) => {
            if !file.is_absolute() {
                return Err(invalid(format!(
                    "route {name}: key_file must be an absolute path"
                )));
            }
            Some(read_key_file(file).map_err(|why| invalid(format!("route {name}: {why}")))?)
        }
    };
    let auth = raw.auth.unwrap_or(match raw.api {
        Api::Openai | Api::Mcp => AuthStyle::Bearer,
        Api::Anthropic => AuthStyle::XApiKey,
    });
    let max_tokens_field = validate_max_tokens_field(&name, raw.api, raw.max_tokens_field)?;
    Ok(Route {
        name,
        api: raw.api,
        locality: raw.locality,
        data_class: raw.data_class,
        tls: url.tls,
        host: url.host,
        port: url.port,
        path_prefix: url.path_prefix,
        plaintext_lan: raw.plaintext_lan,
        key,
        auth,
        models,
        max_output_tokens,
        stream_usage: raw.stream_usage.unwrap_or(true),
        max_tokens_field,
        anthropic_beta,
        server_tools: if raw.server_tools.unwrap_or(false) {
            ServerTools::Allowed
        } else {
            ServerTools::Refused
        },
        tools,
    })
}

/// The route's own `max_tokens_field`, which the anthropic API has no choice in.
fn validate_max_tokens_field(
    name: &str,
    api: Api,
    field: Option<MaxTokensField>,
) -> Result<Option<MaxTokensField>, ConfigError> {
    match (api, field) {
        (Api::Anthropic, Some(MaxTokensField::MaxCompletionTokens)) => Err(invalid(format!(
            "route {name}: the anthropic API has only max_tokens"
        ))),
        (_, field) => Ok(field),
    }
}

/// The keys a route's API allows, and its tools. A route of the mcp API
/// offers tools and none of the model keys; every other route offers models
/// and no tools.
fn validate_kind(name: &str, raw: &RawRoute) -> Result<Vec<String>, ConfigError> {
    if raw.api != Api::Mcp {
        if raw.tools.is_some() {
            return Err(invalid(format!(
                "route {name}: tools applies only to a route of the mcp API"
            )));
        }
        if raw.models.is_none() {
            return Err(invalid(format!("route {name}: models is empty")));
        }
        return Ok(Vec::new());
    }
    if raw.models.is_some() {
        return Err(invalid(format!(
            "route {name}: a route of the mcp API offers tools, not models; remove models"
        )));
    }
    let not_applicable = [
        ("input_price", raw.input_price.is_some()),
        ("output_price", raw.output_price.is_some()),
        ("max_output_tokens", raw.max_output_tokens.is_some()),
        ("stream_usage", raw.stream_usage.is_some()),
        ("max_tokens_field", raw.max_tokens_field.is_some()),
        ("anthropic_beta", raw.anthropic_beta.is_some()),
        ("server_tools", raw.server_tools.is_some()),
    ];
    if let Some((key, _)) = not_applicable.iter().find(|(_, set)| *set) {
        return Err(invalid(format!(
            "route {name}: {key} does not apply to a route of the mcp API"
        )));
    }
    let tools = match &raw.tools {
        Some(tools) if !tools.is_empty() => tools,
        _ => {
            return Err(invalid(format!(
                "route {name}: a route of the mcp API needs tools, the tool names it may call"
            )));
        }
    };
    let mut seen = BTreeSet::new();
    for tool in tools {
        if !is_valid_model(tool) {
            return Err(invalid(format!(
                "route {name}: each of tools is 1 to 128 visible ASCII characters"
            )));
        }
        if !seen.insert(tool.as_str()) {
            return Err(invalid(format!(
                "route {name}: tool {tool:?} is listed twice"
            )));
        }
    }
    Ok(tools.clone())
}

/// A route's allowed `anthropic-beta` names.
fn validate_beta(
    name: &str,
    api: Api,
    values: Vec<String>,
) -> Result<BTreeSet<String>, ConfigError> {
    if api != Api::Anthropic && !values.is_empty() {
        return Err(invalid(format!(
            "route {name}: anthropic_beta applies only to a route of the anthropic API"
        )));
    }
    let mut allowed = BTreeSet::new();
    for value in values {
        let plain = !value.is_empty()
            && value.len() <= 128
            && value.bytes().all(|b| b.is_ascii_graphic() && b != b',');
        if !plain {
            return Err(invalid(format!(
                "route {name}: each of anthropic_beta is one beta name: 1 to 128 visible \
                 ASCII characters without a comma"
            )));
        }
        allowed.insert(value);
    }
    Ok(allowed)
}

/// A route's models, if it offers any: a route of the mcp API has none, and
/// any other has at least one.
fn validate_offered(
    name: &str,
    entries: Option<Vec<toml::Value>>,
    input_price: u64,
    output_price: u64,
) -> Result<Vec<Model>, ConfigError> {
    match entries {
        None => Ok(Vec::new()),
        Some(entries) if entries.is_empty() => {
            Err(invalid(format!("route {name}: models is empty")))
        }
        Some(entries) => validate_models(name, entries, input_price, output_price),
    }
}

/// A route's models: each a name, or a table with its upstream name and
/// prices, which default to the route's.
fn validate_models(
    name: &str,
    entries: Vec<toml::Value>,
    input_price: u64,
    output_price: u64,
) -> Result<Vec<Model>, ConfigError> {
    let mut models = Vec::with_capacity(entries.len());
    let mut seen = BTreeSet::new();
    for entry in entries {
        let table = match entry {
            toml::Value::String(model) => RawModelTable {
                name: model,
                upstream: None,
                input_price: None,
                output_price: None,
            },
            table @ toml::Value::Table(_) => table
                .try_into::<RawModelTable>()
                .map_err(|e| invalid(format!("route {name}: models: {}", e.message())))?,
            _ => {
                return Err(invalid(format!(
                    "route {name}: each of models is a name or a table"
                )))
            }
        };
        let upstream = table.upstream.unwrap_or_else(|| table.name.clone());
        if !is_valid_model(&table.name) || !is_valid_model(&upstream) {
            return Err(invalid(format!(
                "route {name}: a model name must be 1 to 128 visible ASCII characters"
            )));
        }
        if !seen.insert(table.name.clone()) {
            return Err(invalid(format!(
                "route {name}: model {:?} is listed twice",
                table.name
            )));
        }
        models.push(Model {
            name: table.name,
            upstream,
            input_price: table.input_price.unwrap_or(input_price),
            output_price: table.output_price.unwrap_or(output_price),
        });
    }
    Ok(models)
}

/// Whether [`open_checked`] follows a symlink at the path's last part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Follow {
    /// A symlink is opened through, and its target is what is checked.
    Yes,
    /// A symlink is refused.
    No,
}

/// Opens `path` for reading and checks what was opened, through the open
/// descriptor: a regular file, owned by root or the gateway's user, with
/// none of the `forbidden` mode bits. Nothing is checked by path and then
/// opened by path again, so the file read is the file checked.
///
/// The outer error is a refusal, worded to follow the file's name in a
/// message; the inner one is the operating system's.
pub(crate) fn open_checked(
    path: &Path,
    follow: Follow,
    forbidden: u32,
) -> Result<io::Result<fs::File>, String> {
    use rustix::fs::{Mode, OFlags};
    let shown = path.display();
    // Non-blocking, so a FIFO put at the path cannot hang the gateway.
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    if follow == Follow::No {
        flags |= OFlags::NOFOLLOW;
    }
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(descriptor) => fs::File::from(descriptor),
        Err(rustix::io::Errno::LOOP) if follow == Follow::No => {
            return Err(format!("{shown} is a symlink; name the real file"));
        }
        Err(errno) => return Ok(Err(errno.into())),
    };
    let meta = match file.metadata() {
        Ok(meta) => meta,
        Err(error) => return Ok(Err(error)),
    };
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    if meta.permissions().mode() & forbidden != 0 {
        let who = if forbidden & 0o044 == 0 {
            "writable"
        } else {
            "readable"
        };
        return Err(format!("{shown} is {who} by group or others"));
    }
    if !owned_by_us(&meta) {
        return Err(format!(
            "{shown} is owned by neither root nor the gateway's user"
        ));
    }
    Ok(Ok(file))
}

/// Reads a key file: a regular file, not a symlink, owned by root or the
/// gateway's user, with no group or other permission bits, holding one key
/// of visible ASCII. The message never includes the content.
fn read_key_file(path: &Path) -> Result<Secret, String> {
    let shown = path.display();
    let file = open_checked(path, Follow::No, 0o077)
        .map_err(|why| {
            if why.contains("readable by group") {
                format!("key_file {why}; chmod 600 it")
            } else {
                format!("key_file {why}")
            }
        })?
        .map_err(|e| format!("key_file {shown}: {e}"))?;
    let mut text = Zeroizing::new(String::new());
    file.take(MAX_KEY_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("key_file {shown}: {}", e.kind()))?;
    if widen(text.len()) > MAX_KEY_FILE_BYTES {
        return Err(format!(
            "key_file {shown} is larger than {MAX_KEY_FILE_BYTES} bytes"
        ));
    }
    let key = Zeroizing::new(text.trim().to_owned());
    if key.is_empty() {
        return Err(format!("key_file {shown} is empty"));
    }
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "key_file {shown} must hold one key of visible ASCII characters and nothing else"
        ));
    }
    Ok(Secret(key))
}

fn validate_member(
    position: usize,
    raw: RawMember,
    route_names: &BTreeMap<String, usize>,
) -> Result<Member, ConfigError> {
    let id = raw.id;
    if !is_valid_member(&id) {
        return Err(invalid(format!(
            "member {position}: id must be 64 lower-case hex characters (the member's public key); \
             it is not shown, as it may be a secret key"
        )));
    }
    let short = &id[..8];
    let mut routes = Vec::with_capacity(raw.routes.len());
    let mut granted = BTreeSet::new();
    for route in raw.routes {
        let Some(&index) = route_names.get(&route) else {
            return Err(invalid(format!(
                "member {short}…: routes names {route:?}, which is not a route"
            )));
        };
        if !granted.insert(route.clone()) {
            return Err(invalid(format!(
                "member {short}…: route {route} is listed twice"
            )));
        }
        routes.push(index);
    }
    let mut budgets = Vec::with_capacity(raw.budget.len());
    let mut names = BTreeSet::new();
    for budget in raw.budget {
        if !is_valid_name(&budget.name) {
            return Err(invalid(format!(
                "member {short}…: budget name {:?} must match [a-z0-9][a-z0-9-]{{0,62}}",
                budget.name
            )));
        }
        if !names.insert(budget.name.clone()) {
            return Err(invalid(format!(
                "member {short}…: budget {} is listed twice",
                budget.name
            )));
        }
        if budget.tokens.is_none() && budget.cost_micros.is_none() && budget.requests.is_none() {
            return Err(invalid(format!(
                "member {short}…: budget {} sets none of tokens, cost_micros and requests",
                budget.name
            )));
        }
        if [budget.tokens, budget.cost_micros, budget.requests].contains(&Some(0)) {
            return Err(invalid(format!(
                "member {short}…: budget {} has a limit of zero; remove the grant to stop a \
                 member using a route",
                budget.name
            )));
        }
        let scope = match budget.routes {
            None => None,
            Some(list) => {
                if list.is_empty() {
                    return Err(invalid(format!(
                        "member {short}…: budget {} covers no route; leave `routes` out to \
                         cover every route",
                        budget.name
                    )));
                }
                for route in &list {
                    if !granted.contains(route) {
                        return Err(invalid(format!(
                            "member {short}…: budget {} covers {route:?}, which is not \
                             granted to this member",
                            budget.name
                        )));
                    }
                }
                Some(list.into_iter().collect())
            }
        };
        budgets.push(Budget {
            name: budget.name,
            period: budget.period,
            tokens: budget.tokens,
            cost_micros: budget.cost_micros,
            requests: budget.requests,
            routes: scope,
        });
    }
    Ok(Member {
        id,
        routes,
        budgets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_prints() {
        let secret = Secret(Zeroizing::new("sk-test-value".to_owned()));
        assert_eq!(format!("{secret:?}"), "***");
        assert_eq!(secret.expose(), "sk-test-value");
    }

    #[test]
    fn names_and_members_are_strict() {
        assert!(is_valid_name("local-1"), "a plain name");
        for bad in ["", "-a", "A", "a_b", "a.b", &"a".repeat(64)] {
            assert!(!is_valid_name(bad), "{bad:?}");
        }
        assert!(is_valid_member(&"a1".repeat(32)), "64 hex");
        for bad in [
            "a1".repeat(31),
            "A1".repeat(32),
            "g1".repeat(32),
            "a1".repeat(33),
        ] {
            assert!(!is_valid_member(&bad), "{bad:?}");
        }
    }

    #[test]
    fn a_base_url_is_split_into_what_is_dialled() {
        let url = parse_base_url("r", "https://API.example.com/v1/").expect("https");
        assert!(url.tls, "https");
        assert_eq!(
            (url.host.as_str(), url.port, url.path_prefix.as_str()),
            ("api.example.com", 443, "/v1")
        );
        let url = parse_base_url("r", "http://[::1]:8085").expect("ipv6");
        assert_eq!(
            (
                url.tls,
                url.host.as_str(),
                url.port,
                url.path_prefix.as_str()
            ),
            (false, "::1", 8085, "")
        );
        for bad in [
            "ftp://example.com",
            "example.com/v1",
            "https://user:pw@example.com/v1",
            "https://example.com/v1?key=1",
            "https://example.com/v1#frag",
            "https://",
        ] {
            assert!(parse_base_url("r", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_this_machine_counts_as_loopback() {
        for host in ["localhost", "127.0.0.1", "127.8.9.1", "::1"] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in [
            "localhost.example.com",
            "10.0.0.1",
            "example.com",
            "0.0.0.0",
        ] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }
}
