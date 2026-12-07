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
    /// Largest accepted request body in bytes (default 8 MiB). A larger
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
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_body_bytes: 8 * 1024 * 1024,
            max_line_bytes: 8 * 1024 * 1024,
            request_timeout_secs: 120,
            init_timeout_secs: 60,
            header_timeout_secs: 10,
            body_timeout_secs: 30,
            max_in_flight: 16,
            max_http_connections: 64,
            stop_grace_secs: 2,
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

/// One validated server entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub(crate) name: String,
    pub(crate) kind: ServerKind,
    pub(crate) command: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) env_file: Option<PathBuf>,
    pub(crate) working_dir: Option<PathBuf>,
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
}

/// A validated hub configuration.
///
/// Built only by [`Config::parse`] or [`Config::load`], so holding one means
/// the checks in the module documentation have passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub(crate) socket_dir: PathBuf,
    pub(crate) socket_owner: Option<u32>,
    pub(crate) socket_mode: u32,
    pub(crate) port: u16,
    pub(crate) limits: Limits,
    pub(crate) servers: Vec<Server>,
}

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Deserialize)]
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
    name.rsplit_once('-')
        .is_some_and(|(_, tail)| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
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
    Ok(Server {
        name,
        kind,
        command: raw.command,
        args: raw.args,
        env: raw.env,
        env_file: raw.env_file,
        working_dir: raw.working_dir,
    })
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
        for name in ["memory-8080", "stratum-hub-9720", "x-1"] {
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
    fn socket_paths_are_bounded() {
        let long = "a".repeat(120);
        let text = format!(
            "socket_dir = \"/{long}\"\n[[server]]\nname = \"a\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n"
        );
        assert!(message(Config::parse(&text)).contains("longer than"));
    }
}
