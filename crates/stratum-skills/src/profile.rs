//! The workspace profile: one TOML document that declares a workspace's
//! agent environment as a list of *features*.
//!
//! A feature is data and runs no code. It may declare MCP servers, Claude
//! Code hooks, instruction text, harness settings, the names of environment
//! variables it expects, and the services it `requires`. This module parses
//! and validates the document and decides, from the document alone, which
//! single-slot settings are contested. What is written where, and what is
//! omitted because a service does not answer, belongs to
//! [`crate::project`].
//!
//! Every table rejects unknown keys: a typo that was silently ignored could
//! drop a hook that matters.
//!
//! ```toml
//! schema = "stratum-profile/1"
//!
//! [[feature]]
//! name = "notes"
//! requires = ["command:git"]
//!
//! [feature.mcp.notes]
//! command = "/usr/local/bin/notes-mcp"
//! ```
//!
//! Beside the features, one table says what the projector does with skills
//! ([`MemberSkills`]):
//!
//! ```toml
//! [skills]
//! member = "link"   # default "search"
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::check::{expand, read_registry, Server};
use crate::text::{one_line_error, toml_error};

/// The only schema string this build reads.
pub(crate) const SCHEMA: &str = "stratum-profile/1";

/// The name of the implicit feature the MCP registry is projected as.
pub(crate) const REGISTRY_FEATURE: &str = "registry";

/// The name of the projector's own instruction block, which tells agents
/// what is missing in this workspace (an essential feature left out, a tool
/// named in the member's instructions that no server provides). Reserved:
/// no profile feature may take it.
pub(crate) const NOTICES_FEATURE: &str = "projector-notices";

/// Claude Code hook events a profile may name. A closed list on purpose: a
/// misspelt event never fires, which for a security hook is silent failure.
/// Names seen in a working Claude Code settings file; not checked against
/// the harness's own source.
pub(crate) const HOOK_EVENTS: [&str; 9] = [
    "PreToolUse",
    "PostToolUse",
    "UserPromptSubmit",
    "Notification",
    "Stop",
    "SubagentStop",
    "PreCompact",
    "SessionStart",
    "SessionEnd",
];

/// Codex hook events a profile may name: events whose input and output
/// schemas Codex 0.179 carries (`<event>.command.input` and `.output`).
/// Not every such event: 0.179 also carries `Interrupt`, which no profile
/// has needed, and `SessionEnd` with an input schema only.
/// Codex reads hooks from `~/.codex/hooks.json` in Claude Code's shape.
pub(crate) const CODEX_HOOK_EVENTS: [&str; 10] = [
    "PreCompact",
    "PostCompact",
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "SubagentStart",
    "SubagentStop",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
];

/// Antigravity (`agy`) hook events a profile may name: only the keys seen
/// in a working `~/.gemini/config/hooks.json`. agy has more hook kinds
/// (after an invocation, around a tool call, at session start) whose keys
/// have not been seen working; add them here once they have.
pub(crate) const ANTIGRAVITY_HOOK_EVENTS: [&str; 2] = ["PreInvocation", "Stop"];

/// A harness the projector writes settings for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Harness {
    /// Claude Code.
    Claude,
    /// Codex.
    Codex,
    /// Antigravity (`~/.gemini`).
    Antigravity,
    /// `OpenCode`.
    OpenCode,
}

impl Harness {
    /// The name used in the profile.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
        }
    }

    /// The top-level key under which this harness keeps its MCP servers; a
    /// setting may not reach into it, because servers are accounted
    /// separately.
    fn reserved_root(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["hooks", "mcpServers"],
            Self::Codex => &["mcp_servers"],
            Self::Antigravity => &["mcpServers"],
            Self::OpenCode => &["mcp"],
        }
    }
}

impl FromStr for Harness {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "claude" => Self::Claude,
            "codex" => Self::Codex,
            // `agy` is Antigravity's command; either name is accepted.
            "antigravity" | "agy" => Self::Antigravity,
            "opencode" => Self::OpenCode,
            other => {
                bail!("unknown harness `{other}` (one of claude, codex, antigravity, opencode)")
            }
        })
    }
}

impl fmt::Display for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A service a feature needs before it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Requirement {
    /// A private Stratum bridge with a live tool list for this installation.
    Capability(String),
    /// A named resident on the workhorse hub.
    Hub(String),
    /// A Unix socket that must accept a connection.
    Socket(PathBuf),
    /// `<name>-<port>.sock` in the sidecar directory must accept a connection.
    Sidecar {
        /// The sidecar's name.
        name: String,
        /// The port the sidecar relays.
        port: u16,
    },
    /// An executable on `PATH`.
    Command(String),
}

fn installation(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// The reserved MCP name for an installation. Reject arbitrary paths.
pub(crate) fn pod_server(name: &str) -> Option<&str> {
    name.strip_prefix("pod-").filter(|id| installation(id))
}

/// Only private installation dependencies may qualify an MCP server by tool.
pub(crate) fn dependency(spec: &str) -> (&str, Option<&str>) {
    match spec.split_once('/') {
        Some((server, tool)) if pod_server(server).is_some() => (server, Some(tool)),
        _ => (spec, None),
    }
}

impl FromStr for Requirement {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let (kind, rest) = s
            .split_once(':')
            .with_context(|| format!("requirement `{s}` is not `kind:value`"))?;
        match kind {
            "hub" if valid_feature_name(rest) && pod_server(rest).is_none() => {
                Ok(Self::Hub(rest.to_owned()))
            }
            "capability" if installation(rest) => Ok(Self::Capability(rest.to_owned())),
            "socket" => {
                ensure!(
                    rest.starts_with('/') && !rest.contains('\0'),
                    "socket requirement `{s}` needs an absolute path"
                );
                Ok(Self::Socket(PathBuf::from(rest)))
            }
            "sidecar" => {
                let (name, port) = rest.rsplit_once(':').with_context(|| {
                    format!("sidecar requirement `{s}` is not `sidecar:<name>:<port>`")
                })?;
                ensure!(
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
                    "sidecar name in `{s}` is not a plain name"
                );
                let port: u16 = port
                    .parse()
                    .with_context(|| format!("sidecar port in `{s}` is not a port number"))?;
                Ok(Self::Sidecar {
                    name: name.to_owned(),
                    port,
                })
            }
            "command" => {
                ensure!(
                    !rest.is_empty() && !rest.contains('/') && !rest.contains('\0'),
                    "command requirement `{s}` takes a bare command name, not a path"
                );
                Ok(Self::Command(rest.to_owned()))
            }
            other => {
                bail!("unknown requirement kind `{other}` in `{s}` (socket, sidecar, command, hub, capability with 32 lowercase hex digits)")
            }
        }
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hub(name) => write!(f, "hub:{name}"),
            Self::Capability(id) => write!(f, "capability:{id}"),
            Self::Socket(p) => write!(f, "socket:{}", p.display()),
            Self::Sidecar { name, port } => write!(f, "sidecar:{name}:{port}"),
            Self::Command(c) => write!(f, "command:{c}"),
        }
    }
}

/// Profile prerequisites shared by the diagnostic report and skill discovery.
#[derive(Default)]
pub(crate) struct Discovery {
    pub(crate) declared: BTreeSet<String>,
    pub(crate) duplicates: BTreeSet<String>,
    pub(crate) residents: BTreeSet<String>,
    local: BTreeMap<String, Vec<Requirement>>,
}

impl Discovery {
    /// A name must have one owner across all features and the registry.
    pub(crate) fn declare<'a>(&mut self, names: impl Iterator<Item = &'a String>) {
        for name in names {
            if !self.declared.insert(name.clone()) {
                self.duplicates.insert(name.clone());
            }
        }
    }

    /// Prefer the same combined member profile used at attach.
    pub(crate) fn load(store: &Path, explicit: Option<&Path>) -> Result<Self> {
        let bound = store.join("profile.toml");
        let path = explicit.unwrap_or_else(|| {
            if bound.is_file() {
                &bound
            } else {
                Path::new("/etc/stratum/profile.toml")
            }
        });
        if explicit.is_none() && !path.try_exists()? {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let profile = Profile::parse(&text)?;
        let mut result = Self {
            residents: crate::hub::routes(&profile),
            ..Self::default()
        };
        for feature in profile.features {
            result.declare(feature.mcp.keys());
            // Only infer readiness for stdio tools explicitly gated by their own
            // command, or by the socket their own arguments name (a bridge such
            // as stratum-ws-bridge to that socket). Never execute a profile
            // command or probe arbitrary HTTP URLs.
            if !feature.env.is_empty()
                || !feature
                    .requires
                    .iter()
                    .all(|r| matches!(r, Requirement::Command(_) | Requirement::Socket(_)))
            {
                continue;
            }
            for (name, server) in feature.mcp {
                let Some(command) = server.command else {
                    continue;
                };
                let own_socket = feature.requires.iter().any(|r| match r {
                    Requirement::Socket(path) => {
                        server.args.iter().any(|a| Path::new(a) == path.as_path())
                    }
                    _ => false,
                });
                if own_socket || feature.requires.contains(&Requirement::Command(command)) {
                    result.local.insert(name, feature.requires.clone());
                }
            }
        }
        Ok(result)
    }

    pub(crate) fn workspace(&self, name: &str, sidecars: &Path) -> Option<Result<(), String>> {
        Some(
            self.local.get(name)?.iter().try_for_each(|r| {
                crate::reach::probe(sidecars, r).map_err(|why| format!("{r} {why}"))
            }),
        )
    }
}

/// One MCP server as a feature declares it: the shapes the registry accepts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpDef {
    /// `stdio` (the default), `http` / `streamable-http`, or `sse`.
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

impl McpDef {
    fn validate(&self, name: &str) -> Result<()> {
        let ctx = |what: &str| format!("mcp server `{name}`: {what}");
        match self.kind.as_deref().unwrap_or("stdio") {
            "stdio" => {
                ensure!(
                    self.command.as_deref().is_some_and(|c| !c.is_empty()),
                    ctx("a stdio server needs `command`")
                );
                ensure!(
                    self.url.is_none() && self.headers.is_empty(),
                    ctx("a stdio server takes no `url` or `headers`")
                );
            }
            "http" | "streamable-http" => {
                ensure!(
                    self.url.as_deref().is_some_and(|u| !u.is_empty()),
                    ctx("an http server needs `url`")
                );
                ensure!(
                    self.command.is_none() && self.args.is_empty() && self.env.is_empty(),
                    ctx("an http server takes no `command`, `args` or `env`")
                );
            }
            "sse" => {
                ensure!(
                    self.url.as_deref().is_some_and(|u| !u.is_empty()),
                    ctx("an sse server needs `url`")
                );
                ensure!(
                    self.command.is_none()
                        && self.args.is_empty()
                        && self.env.is_empty()
                        && self.headers.is_empty(),
                    ctx("an sse server takes only `url`")
                );
            }
            other => bail!(ctx(&format!("unknown type `{other}`"))),
        }
        // A profile holds the names of secrets, never the values: every
        // header and environment value must say where its secret comes from.
        for (what, map) in [("headers", &self.headers), ("env", &self.env)] {
            for (key, value) in map {
                ensure!(
                    !env_refs(value).is_empty(),
                    ctx(&format!(
                        "`{what}.{key}` is a literal value; secrets are referenced by name, \
                         so write `${{NAME}}` (alone or inside the text) and set NAME in the environment"
                    ))
                );
            }
        }
        Ok(())
    }

    /// The environment variable names referenced from `headers` and `env`
    /// values, sorted.
    fn referenced_env(&self) -> BTreeSet<String> {
        self.headers
            .values()
            .chain(self.env.values())
            .flat_map(|v| env_refs(v))
            .collect()
    }

    /// The server this declares, with `${VAR}` expanded from the environment.
    pub(crate) fn to_server(&self) -> Server {
        let map = |m: &BTreeMap<String, String>| -> BTreeMap<String, String> {
            m.iter().map(|(k, v)| (k.clone(), expand(v))).collect()
        };
        match self.kind.as_deref().unwrap_or("stdio") {
            "http" | "streamable-http" => Server::Http {
                url: expand(self.url.as_deref().unwrap_or_default()),
                headers: map(&self.headers),
            },
            "sse" => Server::Sse {
                url: expand(self.url.as_deref().unwrap_or_default()),
            },
            _ => Server::Stdio {
                command: expand(self.command.as_deref().unwrap_or_default()),
                args: self.args.iter().map(|a| expand(a)).collect(),
                env: map(&self.env),
            },
        }
    }
}

/// The names in the `${NAME}` references of a value (valid environment
/// variable names only).
fn env_refs(value: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = value;
    while let Some(i) = rest.find("${") {
        let Some(j) = rest[i + 2..].find('}') else {
            break;
        };
        let name = &rest[i + 2..i + 2 + j];
        if valid_env_name(name) {
            out.insert(name.to_owned());
        }
        rest = &rest[i + 3 + j..];
    }
    out
}

/// Instruction text for one or more harnesses.
#[derive(Debug, Clone)]
pub(crate) struct Instruction {
    /// Claude and/or Codex, sorted; the harnesses that have an instruction file.
    pub(crate) harnesses: Vec<Harness>,
    /// The text, as written.
    pub(crate) text: String,
}

/// One Claude Code hook.
#[derive(Debug, Clone)]
pub(crate) struct Hook {
    /// The harness whose hook file it goes in: Claude Code, Codex or
    /// Antigravity.
    pub(crate) harness: Harness,
    /// One of that harness's events ([`HOOK_EVENTS`],
    /// [`CODEX_HOOK_EVENTS`], [`ANTIGRAVITY_HOOK_EVENTS`]).
    pub(crate) event: String,
    /// The tool matcher; absent means every tool. Not for Antigravity.
    pub(crate) matcher: Option<String>,
    /// The shell command the harness runs.
    pub(crate) command: String,
    /// Seconds before the harness abandons the command.
    pub(crate) timeout: Option<u32>,
}

/// One settings key in one harness.
#[derive(Debug, Clone)]
pub(crate) struct Setting {
    /// The harness the key belongs to.
    pub(crate) harness: Harness,
    /// Dotted path inside the harness's settings file.
    pub(crate) key: String,
    /// The value, as JSON (the profile's TOML value, converted).
    pub(crate) value: Value,
}

/// A validated feature.
#[derive(Debug, Clone)]
pub(crate) struct Feature {
    /// `[a-z0-9][a-z0-9-]{0,62}`.
    pub(crate) name: String,
    /// Services that must answer, or the whole feature is omitted.
    pub(crate) requires: Vec<Requirement>,
    /// Environment variable names the feature expects (never values).
    pub(crate) env: Vec<String>,
    /// MCP servers by name.
    pub(crate) mcp: BTreeMap<String, McpDef>,
    /// Instruction text.
    pub(crate) instructions: Vec<Instruction>,
    /// Claude Code hooks.
    pub(crate) hooks: Vec<Hook>,
    /// Harness settings.
    pub(crate) settings: Vec<Setting>,
    /// Whether leaving the feature out is a warning, not only a note: the
    /// report lists it under `warnings`, and the projector tells agents in
    /// the workspace that it is missing instead of letting them assume it.
    pub(crate) essential: bool,
    /// Features of the same profile this one stands in for. Lets an include
    /// appended to a base profile swap a base feature out without editing
    /// the base.
    pub(crate) replaces: Vec<String>,
}

impl Feature {
    /// Every environment variable name the feature depends on: the ones it
    /// declares in `env`, then the ones its servers' `headers` and `env`
    /// values reference. Names only; no duplicates.
    pub(crate) fn referenced_env(&self) -> Vec<String> {
        let mut names = self.env.clone();
        let referenced: BTreeSet<String> =
            self.mcp.values().flat_map(McpDef::referenced_env).collect();
        names.extend(referenced.into_iter().filter(|n| !self.env.contains(n)));
        names
    }
}

/// Who owns a contested settings slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Resolution {
    /// This feature's value is written; the others' are not.
    Owner(String),
    /// The features' array values are concatenated in this order.
    Chain(Vec<String>),
}

/// How a settings slot stands after the profile's `[[resolve]]` entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// One feature claims it.
    Sole,
    /// Several claim it and the profile names one owner.
    Owner(String),
    /// Several claim it and the profile names an ordered chain.
    Chain(Vec<String>),
    /// Several claim it and nothing resolves it: nothing is written.
    Clash,
}

/// A settings slot and who claims it.
#[derive(Debug, Clone)]
pub(crate) struct Slot {
    /// Claimant feature → the value it would write.
    pub(crate) claims: BTreeMap<String, Value>,
    /// How it resolves.
    pub(crate) verdict: Verdict,
}

/// A contested slot or server name that the profile does not resolve.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Clash {
    /// `claude:statusLine`, `mcp:notes`, …
    pub(crate) slot: String,
    /// The claimants, sorted.
    pub(crate) features: Vec<String>,
    /// What to do about it.
    pub(crate) hint: String,
}

impl fmt::Display for Clash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is claimed by {}: {}",
            self.slot,
            join_names(&self.features),
            self.hint
        )
    }
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("`{one}`"),
        [init @ .., last] => format!(
            "{} and `{last}`",
            init.iter()
                .map(|n| format!("`{n}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// What the profile says about every contested thing, from the document
/// (and the registry's server names) alone.
#[derive(Debug)]
pub(crate) struct Analysis {
    /// Every settings slot claimed by any feature.
    pub(crate) slots: BTreeMap<(Harness, String), Slot>,
    /// MCP server names claimed by more than one feature (the registry
    /// counts as the feature `registry`).
    pub(crate) contested_servers: BTreeSet<String>,
    /// Every unresolved clash, sorted.
    pub(crate) clashes: Vec<Clash>,
}

/// What the projector does with the member store's skills (`[skills]
/// member`): skills made on the node, which its administrator has not
/// reviewed.
///
/// A skill linked into a harness's skill folder is loaded by the harness
/// itself, without the notice `skills_load` puts on a member skill. So
/// linking is the profile author's explicit choice, and never the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MemberSkills {
    /// Never linked; found through the discovery MCP server alone.
    #[default]
    Search,
    /// Each one that can work in the workspace is linked into every
    /// harness's skill folder.
    Link,
}

/// A validated profile.
#[derive(Debug)]
pub(crate) struct Profile {
    /// Hex sha256 of the profile file's bytes.
    pub(crate) sha256: String,
    /// Features sorted by name.
    pub(crate) features: Vec<Feature>,
    /// What to do with member skills.
    pub(crate) member_skills: MemberSkills,
    /// Features another feature replaces, by name, with the name of the
    /// feature that replaces each. They are not in `features`: nothing of
    /// theirs is projected, and they are reported as omitted.
    pub(crate) replaced: BTreeMap<String, String>,
    resolves: BTreeMap<(Harness, String), Resolution>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    schema: String,
    #[serde(default)]
    skills: RawSkills,
    #[serde(default)]
    feature: Vec<RawFeature>,
    #[serde(default)]
    resolve: Vec<RawResolve>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSkills {
    #[serde(default)]
    member: MemberSkills,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFeature {
    name: String,
    #[serde(default)]
    essential: bool,
    #[serde(default)]
    replaces: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    mcp: BTreeMap<String, McpDef>,
    #[serde(default)]
    instruction: Vec<RawInstruction>,
    #[serde(default)]
    hook: Vec<RawHook>,
    #[serde(default)]
    setting: Vec<RawSetting>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s],
            Self::Many(v) => v,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInstruction {
    harness: Option<OneOrMany>,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHook {
    harness: String,
    event: String,
    matcher: Option<String>,
    command: String,
    timeout: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSetting {
    harness: String,
    /// Accepted for compatibility with the design notes: `"single"` is what
    /// every key is.
    slot: Option<String>,
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResolve {
    harness: String,
    key: String,
    owner: Option<String>,
    chain: Option<Vec<String>>,
}

/// `[a-z0-9][a-z0-9-]{0,62}`.
pub(crate) fn valid_feature_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `servers` is reserved: it is the table `OpenCode` keeps its servers in
/// (`mcp.servers`), so a server of that name could not be told from it.
pub(crate) const RESERVED_SERVER_NAME: &str = "servers";

fn valid_server_name(name: &str) -> bool {
    let mut chars = name.chars();
    name != RESERVED_SERVER_NAME
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn key_path(key: &str) -> Vec<&str> {
    key.split('.').collect()
}

fn reject_toml_datetime(v: &Value, what: &str) -> Result<()> {
    match v {
        Value::Null => bail!("{what}: null is not a settings value"),
        Value::Object(o) => {
            ensure!(
                !o.keys().any(|k| k.starts_with("$__toml_private")),
                "{what}: dates and times are not settings values; use a string"
            );
            o.values().try_for_each(|x| reject_toml_datetime(x, what))
        }
        Value::Array(a) => a.iter().try_for_each(|x| reject_toml_datetime(x, what)),
        _ => Ok(()),
    }
}

/// The `profile check` command: reads, validates and checks the profile at
/// `path` offline, and returns the line to print.
///
/// With `registry`, its server names count in the clash check.
///
/// # Errors
///
/// When the file cannot be read, does not validate, or has an unresolved
/// clash (all of them are listed in the error).
pub(crate) fn check_file(path: &Path, registry: Option<&Path>) -> Result<String> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let profile = Profile::parse(&text)?;
    let names: BTreeSet<String> = match registry {
        Some(r) => read_registry(r)?.into_keys().collect(),
        None => BTreeSet::new(),
    };
    let analysis = profile.analyse(&names);
    if !analysis.clashes.is_empty() {
        let lines: Vec<String> = analysis
            .clashes
            .iter()
            .map(|c| format!("clash: {c}"))
            .collect();
        bail!("{}\n{} unresolved clash(es)", lines.join("\n"), lines.len());
    }
    let mut lines = vec![format!(
        "profile ok: {} feature(s), sha256 {}",
        profile.features.len(),
        profile.sha256
    )];
    lines.extend(
        profile
            .replaced
            .iter()
            .map(|(name, by)| format!("feature `{name}` replaced by `{by}`")),
    );
    Ok(lines.join("\n"))
}

impl Profile {
    /// Parses and validates a profile.
    ///
    /// # Errors
    ///
    /// On bad TOML, an unknown key, a wrong schema string, a bad name, an
    /// unknown harness, event or requirement, or a `[[resolve]]` entry that
    /// names an unknown feature, an owner that does not claim the slot, a
    /// chain that omits a claimant, or a chain over a value that is not an
    /// array.
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let raw: RawProfile = toml::from_str(text)
            .map_err(|e| toml_error(&e))
            .context("parse profile")?;
        Self::from_raw(raw, text).map_err(|e| one_line_error(&e))
    }

    /// Validates `raw`, which was read from `text`. An error quotes what it
    /// refuses as it was written.
    fn from_raw(raw: RawProfile, text: &str) -> Result<Self> {
        ensure!(
            raw.schema == SCHEMA,
            "profile schema is `{}`, this build reads `{SCHEMA}`",
            raw.schema
        );
        let mut features = raw
            .feature
            .into_iter()
            .map(Feature::from_raw)
            .collect::<Result<Vec<_>>>()?;
        features.sort_by(|a, b| a.name.cmp(&b.name));
        for pair in features.windows(2) {
            ensure!(
                pair[0].name != pair[1].name,
                "feature `{}` is declared twice",
                pair[0].name
            );
        }
        let replaced = replacements(&features)?;
        features.retain(|f| !replaced.contains_key(&f.name));
        let mut profile = Self {
            sha256: hex::encode(Sha256::digest(text.as_bytes())),
            features,
            member_skills: raw.skills.member,
            replaced,
            resolves: BTreeMap::new(),
        };
        let claims = profile.claims();
        for r in raw.resolve {
            let harness: Harness = r.harness.parse().context("resolve")?;
            let slot = format!("{harness}:{}", r.key);
            let claimants = claims
                .get(&(harness, r.key.clone()))
                .with_context(|| format!("resolve {slot}: no feature sets this key"))?;
            let resolution = match (r.owner, r.chain) {
                (Some(owner), None) => {
                    ensure!(
                        claimants.contains_key(&owner),
                        "resolve {slot}: owner `{owner}` does not set this key"
                    );
                    Resolution::Owner(owner)
                }
                (None, Some(chain)) => {
                    let unique: BTreeSet<&String> = chain.iter().collect();
                    ensure!(
                        unique.len() == chain.len(),
                        "resolve {slot}: chain repeats a feature"
                    );
                    for name in claimants.keys() {
                        ensure!(
                            chain.contains(name),
                            "resolve {slot}: chain leaves out `{name}`, which also sets this key"
                        );
                    }
                    for name in &chain {
                        let value = claimants.get(name).with_context(|| {
                            format!(
                                "resolve {slot}: chain names `{name}`, which does not set this key"
                            )
                        })?;
                        ensure!(
                            value.is_array(),
                            "resolve {slot}: `{name}` sets a value that is not an array, so it cannot be chained"
                        );
                    }
                    Resolution::Chain(chain)
                }
                _ => bail!("resolve {slot}: give exactly one of `owner` and `chain`"),
            };
            let had = profile.resolves.insert((harness, r.key), resolution);
            ensure!(had.is_none(), "resolve {slot} appears twice");
        }
        Ok(profile)
    }

    /// Settings claims: slot → claimant feature → value.
    fn claims(&self) -> BTreeMap<(Harness, String), BTreeMap<String, Value>> {
        let mut claims: BTreeMap<(Harness, String), BTreeMap<String, Value>> = BTreeMap::new();
        for f in &self.features {
            for s in &f.settings {
                claims
                    .entry((s.harness, s.key.clone()))
                    .or_default()
                    .insert(f.name.clone(), s.value.clone());
            }
        }
        claims
    }

    /// Works out every slot's verdict and every unresolved clash.
    /// `registry_servers` are the registry's server names (the feature
    /// `registry` claims them); empty for an offline check.
    pub(crate) fn analyse(&self, registry_servers: &BTreeSet<String>) -> Analysis {
        let mut slots = BTreeMap::new();
        let mut clashes = Vec::new();
        for ((harness, key), claims) in self.claims() {
            let verdict = match (claims.len(), self.resolves.get(&(harness, key.clone()))) {
                (1, _) => Verdict::Sole,
                (_, Some(Resolution::Owner(o))) => Verdict::Owner(o.clone()),
                (_, Some(Resolution::Chain(c))) => Verdict::Chain(c.clone()),
                (_, None) => {
                    clashes.push(Clash {
                        slot: format!("{harness}:{key}"),
                        features: claims.keys().cloned().collect(),
                        hint: "name one owner or an ordered chain in a [[resolve]] entry".into(),
                    });
                    Verdict::Clash
                }
            };
            slots.insert((harness, key), Slot { claims, verdict });
        }
        // `a` and `a.b` in one harness overlap: one feature would write
        // inside the other's value. No `[[resolve]]` can settle that.
        let keys: Vec<(Harness, String)> = slots.keys().cloned().collect();
        for (i, (ha, ka)) in keys.iter().enumerate() {
            for (hb, kb) in &keys[i + 1..] {
                if ha == hb && kb.starts_with(&format!("{ka}.")) {
                    let features: BTreeSet<String> = slots[&(*ha, ka.clone())]
                        .claims
                        .keys()
                        .chain(slots[&(*hb, kb.clone())].claims.keys())
                        .cloned()
                        .collect();
                    clashes.push(Clash {
                        slot: format!("{ha}:{ka} / {kb}"),
                        features: features.into_iter().collect(),
                        hint: "one key lies inside the other; rename or merge them".into(),
                    });
                    for k in [ka, kb] {
                        if let Some(s) = slots.get_mut(&(*ha, k.clone())) {
                            s.verdict = Verdict::Clash;
                        }
                    }
                }
            }
        }
        let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for name in registry_servers {
            owners.entry(name).or_default().insert(REGISTRY_FEATURE);
        }
        for f in &self.features {
            for name in f.mcp.keys() {
                owners.entry(name).or_default().insert(&f.name);
            }
        }
        let mut contested_servers = BTreeSet::new();
        for (name, who) in owners {
            if who.len() > 1 {
                contested_servers.insert(name.to_owned());
                clashes.push(Clash {
                    slot: format!("mcp:{name}"),
                    features: who.into_iter().map(str::to_owned).collect(),
                    hint: "an MCP server name has one owner; rename one of them".into(),
                });
            }
        }
        clashes.sort_by(|a, b| a.slot.cmp(&b.slot));
        Analysis {
            slots,
            contested_servers,
            clashes,
        }
    }
}

impl Instruction {
    fn from_raw(i: RawInstruction) -> Result<Self> {
        ensure!(!i.text.trim().is_empty(), "instruction text is empty");
        ensure!(
            !i.text.contains("<!-- stratum:"),
            "instruction text may not contain a stratum block marker"
        );
        let mut harnesses = match i.harness {
            None => vec![Harness::Claude, Harness::Codex],
            Some(h) => h
                .into_vec()
                .iter()
                .map(|s| s.parse::<Harness>())
                .collect::<Result<Vec<_>>>()?,
        };
        for h in &harnesses {
            ensure!(
                matches!(h, Harness::Claude | Harness::Codex),
                "instructions are written for claude and codex only, not {h}"
            );
        }
        harnesses.sort();
        harnesses.dedup();
        ensure!(!harnesses.is_empty(), "instruction names no harness");
        Ok(Self {
            harnesses,
            text: i.text,
        })
    }
}

impl Hook {
    fn from_raw(h: RawHook) -> Result<Self> {
        let harness: Harness = h.harness.parse()?;
        let events: &[&str] = match harness {
            Harness::Claude => &HOOK_EVENTS,
            Harness::Codex => &CODEX_HOOK_EVENTS,
            Harness::Antigravity => &ANTIGRAVITY_HOOK_EVENTS,
            Harness::OpenCode => {
                bail!("hooks are written for claude, codex and antigravity, not opencode")
            }
        };
        ensure!(
            events.contains(&h.event.as_str()),
            "unknown hook event `{}` for {harness} (one of {})",
            h.event,
            events.join(", ")
        );
        let matcher = h.matcher.filter(|m| !m.is_empty());
        ensure!(
            harness != Harness::Antigravity || matcher.is_none(),
            "antigravity hooks take no matcher"
        );
        ensure!(!h.command.trim().is_empty(), "hook command is empty");
        ensure!(h.timeout != Some(0), "hook timeout of 0 seconds");
        Ok(Self {
            harness,
            event: h.event,
            matcher,
            command: h.command,
            timeout: h.timeout,
        })
    }
}

impl Setting {
    fn from_raw(s: RawSetting) -> Result<Self> {
        let harness: Harness = s.harness.parse()?;
        ensure!(
            s.slot.as_deref().is_none_or(|slot| slot == "single"),
            "setting slot must be \"single\" (every key is a single slot), not `{}`",
            s.slot.as_deref().unwrap_or_default()
        );
        let path = key_path(&s.key);
        ensure!(
            path.iter().all(|seg| !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))),
            "setting key `{}` is not a dotted path of plain segments",
            s.key
        );
        ensure!(
            !harness.reserved_root().contains(&path[0]),
            "setting key `{}` is under `{}`, which the projector accounts for itself \
             (use [feature.mcp] or [[feature.hook]])",
            s.key,
            path[0]
        );
        reject_toml_datetime(&s.value, &format!("setting {harness}:{}", s.key))?;
        Ok(Self {
            harness,
            key: s.key,
            value: s.value,
        })
    }

    /// Does `other` set this key, or a key inside it, or one it lies inside?
    fn overlaps(&self, other: &Self) -> bool {
        self.harness == other.harness
            && (self.key == other.key
                || other.key.starts_with(&format!("{}.", self.key))
                || self.key.starts_with(&format!("{}.", other.key)))
    }
}

/// Which features are replaced, and by which: every name in a feature's
/// `replaces`, checked.
///
/// # Errors
///
/// When a feature replaces itself or a name the profile does not declare,
/// when two features replace the same one, or when a replaced feature
/// itself replaces another (one level only, so what is projected never
/// depends on the order of a chain).
fn replacements(features: &[Feature]) -> Result<BTreeMap<String, String>> {
    let declared: BTreeSet<&str> = features.iter().map(|f| f.name.as_str()).collect();
    let mut replaced: BTreeMap<String, String> = BTreeMap::new();
    for f in features {
        for name in &f.replaces {
            ensure!(*name != f.name, "feature `{name}` replaces itself");
            ensure!(
                declared.contains(name.as_str()),
                "feature `{}` replaces `{name}`, which the profile does not declare",
                f.name
            );
            if let Some(other) = replaced.insert(name.clone(), f.name.clone()) {
                bail!(
                    "feature `{name}` is replaced by both `{other}` and `{}`",
                    f.name
                );
            }
        }
    }
    for f in features {
        if let (Some(by), Some(first)) = (replaced.get(&f.name), f.replaces.first()) {
            bail!(
                "feature `{}` is replaced by `{by}` and itself replaces `{first}`; replace both from `{by}`",
                f.name
            );
        }
    }
    Ok(replaced)
}

/// Refuses a feature name that is malformed or reserved.
fn check_feature_name(name: &str) -> Result<()> {
    ensure!(
        valid_feature_name(name),
        "feature name `{name}` is not [a-z0-9][a-z0-9-]{{0,62}}"
    );
    ensure!(
        name != REGISTRY_FEATURE,
        "feature name `{REGISTRY_FEATURE}` is reserved for the MCP registry"
    );
    ensure!(
        name != NOTICES_FEATURE,
        "feature name `{NOTICES_FEATURE}` is reserved for the projector's notices"
    );
    Ok(())
}

impl Feature {
    fn from_raw(raw: RawFeature) -> Result<Self> {
        let name = raw.name;
        check_feature_name(&name)?;
        let ctx = |what: &str| format!("feature `{name}`: {what}");
        let mut requires = raw
            .requires
            .iter()
            .map(|r| r.parse::<Requirement>())
            .collect::<Result<Vec<_>>>()
            .with_context(|| ctx("requires"))?;
        for requirement in &requires {
            if let Requirement::Hub(route) = requirement {
                ensure!(
                    requires.len() == 1
                        && raw.mcp.len() == 1
                        && raw
                            .mcp
                            .get(route)
                            .is_some_and(|def| def.kind.as_deref() == Some("http")
                                && def.url.as_deref()
                                    == Some(&format!("http://stratum-hub:9720/{route}/mcp"))),
                    "feature {name}: hub:{route} requires its own matching HTTP route"
                );
            }
        }
        for v in &raw.env {
            ensure!(
                valid_env_name(v),
                "{}",
                ctx(&format!("env name `{v}` is not a variable name"))
            );
        }
        for (server, def) in &raw.mcp {
            ensure!(
                server != RESERVED_SERVER_NAME,
                "{}",
                ctx(&format!(
                    "mcp server name `{server}` is reserved (OpenCode keeps its servers in a table of that name)"
                ))
            );
            ensure!(
                valid_server_name(server),
                "{}",
                ctx(&format!(
                    "mcp server name `{server}` is not [A-Za-z0-9][A-Za-z0-9._-]*"
                ))
            );
            if let Some(id) = pod_server(server) {
                let requirement = Requirement::Capability(id.to_owned());
                if !requires.contains(&requirement) {
                    requires.push(requirement);
                }
            }
            def.validate(server).with_context(|| ctx("mcp"))?;
        }
        let instructions = raw
            .instruction
            .into_iter()
            .map(Instruction::from_raw)
            .collect::<Result<Vec<_>>>()
            .with_context(|| ctx("instruction"))?;
        let hooks = raw
            .hook
            .into_iter()
            .map(Hook::from_raw)
            .collect::<Result<Vec<_>>>()
            .with_context(|| ctx("hook"))?;
        let settings = raw
            .setting
            .into_iter()
            .map(Setting::from_raw)
            .collect::<Result<Vec<_>>>()
            .with_context(|| ctx("setting"))?;
        for (i, a) in settings.iter().enumerate() {
            if let Some(b) = settings[i + 1..].iter().find(|b| a.overlaps(b)) {
                bail!(
                    "{}",
                    ctx(&format!(
                        "settings `{}` and `{}` overlap in {}",
                        a.key, b.key, a.harness
                    ))
                );
            }
        }
        Ok(Self {
            name,
            requires,
            env: raw.env,
            mcp: raw.mcp,
            instructions,
            hooks,
            settings,
            essential: raw.essential,
            replaces: raw.replaces,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bridge_gated_by_its_own_socket_is_checked_by_that_socket() {
        let dir = tempfile::tempdir().expect("dir");
        let socket = dir.path().join("member.sock");
        let profile = dir.path().join("profile.toml");
        let text = format!(
            "schema = \"stratum-profile/1\"\n\
             [[feature]]\nname = \"member-memory\"\nrequires = [\"socket:{s}\"]\n\
             [feature.mcp.stratum-memory]\ncommand = \"/usr/local/bin/stratum-ws-bridge\"\n\
             args = [\"stdio\", \"--socket\", \"{s}\"]\n\
             [[feature]]\nname = \"elsewhere\"\nrequires = [\"socket:{s}\"]\n\
             [feature.mcp.unrelated]\ncommand = \"/usr/local/bin/other\"\nargs = [\"--x\"]\n",
            s = socket.display()
        );
        fs::write(&profile, text).expect("profile");
        let discovery = Discovery::load(dir.path(), Some(&profile)).expect("load");
        assert!(
            matches!(
                discovery.workspace("stratum-memory", dir.path()),
                Some(Err(_))
            ),
            "known locally, and down while nothing listens"
        );
        assert!(
            discovery.workspace("unrelated", dir.path()).is_none(),
            "a socket the server does not name says nothing about it"
        );
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        assert_eq!(
            discovery.workspace("stratum-memory", dir.path()),
            Some(Ok(())),
            "ready once its socket answers"
        );
    }

    const GOOD: &str = r#"
schema = "stratum-profile/1"

[[feature]]
name = "alpha"
requires = ["socket:/run/sidecars/alpha.sock", "sidecar:mem:8080", "command:git"]
env = ["ALPHA_TOKEN"]

[feature.mcp.alpha]
command = "/bin/alpha"
args = ["--x"]

[[feature.instruction]]
text = "Use alpha."

[[feature.hook]]
harness = "claude"
event = "UserPromptSubmit"
command = "/bin/hook"
timeout = 10

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/bin/notify"]

[[feature]]
name = "beta"

[[feature.setting]]
harness = "codex"
key = "notify"
value = ["/bin/other"]
"#;

    #[test]
    fn a_good_profile_parses_and_a_shared_slot_is_a_clash_naming_both() {
        let p = Profile::parse(GOOD).expect("parse");
        assert_eq!(p.features.len(), 2);
        assert_eq!(p.sha256.len(), 64);
        let a = p.analyse(&BTreeSet::new());
        assert_eq!(a.clashes.len(), 1);
        let msg = a.clashes[0].to_string();
        assert!(
            msg.contains("`alpha` and `beta`") && msg.contains("codex:notify"),
            "{msg}"
        );
        assert_eq!(
            a.slots[&(Harness::Codex, "notify".into())].verdict,
            Verdict::Clash
        );
    }

    #[test]
    fn resolve_by_owner_and_by_chain() {
        let owner = format!(
            "{GOOD}\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nowner = \"beta\"\n"
        );
        let a = Profile::parse(&owner)
            .expect("parse")
            .analyse(&BTreeSet::new());
        assert_eq!(a.clashes, []);
        assert_eq!(
            a.slots[&(Harness::Codex, "notify".into())].verdict,
            Verdict::Owner("beta".into())
        );
        let chain = format!(
            "{GOOD}\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nchain = [\"beta\", \"alpha\"]\n"
        );
        let a = Profile::parse(&chain)
            .expect("parse")
            .analyse(&BTreeSet::new());
        assert_eq!(
            a.slots[&(Harness::Codex, "notify".into())].verdict,
            Verdict::Chain(vec!["beta".into(), "alpha".into()])
        );
    }

    #[test]
    fn bad_resolves_are_errors() {
        for (resolve, want) in [
            ("owner = \"nobody\"", "does not set this key"),
            ("chain = [\"alpha\"]", "leaves out `beta`"),
            (
                "owner = \"alpha\"\nchain = [\"alpha\", \"beta\"]",
                "exactly one",
            ),
        ] {
            let text =
                format!("{GOOD}\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\n{resolve}\n");
            let e = format!("{:#}", Profile::parse(&text).expect_err("rejected"));
            assert!(e.contains(want), "{e}");
        }
        let nobody = format!(
            "{GOOD}\n[[resolve]]\nharness = \"codex\"\nkey = \"other\"\nowner = \"alpha\"\n"
        );
        assert!(
            format!("{:#}", Profile::parse(&nobody).expect_err("rejected"))
                .contains("no feature sets")
        );
        let scalar = format!(
            "{}\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nchain = [\"alpha\", \"beta\"]\n",
            GOOD.replace("value = [\"/bin/other\"]", "value = \"/bin/other\"")
        );
        assert!(
            format!("{:#}", Profile::parse(&scalar).expect_err("rejected"))
                .contains("not an array")
        );
    }

    #[test]
    fn unknown_keys_bad_names_and_bad_values_are_rejected() {
        let cases = [
            (
                "name = \"alpha\"",
                "name = \"alpha\"\nnmae = 1",
                "unknown field",
            ),
            ("name = \"alpha\"", "name = \"Alpha\"", "not [a-z0-9]"),
            ("name = \"alpha\"", "name = \"-alpha\"", "not [a-z0-9]"),
            ("name = \"alpha\"", "name = \"registry\"", "reserved"),
            (
                "UserPromptSubmit",
                "UserPromptSubmitt",
                "unknown hook event",
            ),
            (
                "socket:/run/sidecars/alpha.sock",
                "socket:relative.sock",
                "absolute",
            ),
            ("command:git", "command:/usr/bin/git", "bare command name"),
            ("sidecar:mem:8080", "sidecar:mem:http", "port"),
            ("ALPHA_TOKEN", "ALPHA-TOKEN", "variable name"),
            (
                "key = \"notify\"\nvalue = [\"/bin/notify\"]",
                "key = \"mcp_servers.x\"\nvalue = 1",
                "accounts for itself",
            ),
            (
                "harness = \"claude\"\nevent",
                "harness = \"opencode\"\nevent",
                "not opencode",
            ),
            (
                "schema = \"stratum-profile/1\"",
                "schema = \"stratum-profile/2\"",
                "this build reads",
            ),
        ];
        for (from, to, want) in cases {
            let text = GOOD.replacen(from, to, 1);
            assert_ne!(text, GOOD, "case {from} did not change the text");
            let e = format!("{:#}", Profile::parse(&text).expect_err(from));
            assert!(e.contains(want), "{from} -> {e}");
        }
        let top = format!("{GOOD}\nextra = 1\n");
        assert!(Profile::parse(&top).is_err());
    }

    #[test]
    fn slot_single_is_accepted_and_anything_else_is_not() {
        let with = |slot: &str| {
            GOOD.replacen(
                "key = \"notify\"",
                &format!("key = \"notify\"\nslot = \"{slot}\""),
                1,
            )
        };
        assert!(Profile::parse(&with("single")).is_ok());
        assert!(Profile::parse(&with("many")).is_err());
    }

    #[test]
    fn check_file_rejects_a_typo_and_prints_the_hash_of_a_good_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = dir.path().join("good.toml");
        let bad = dir.path().join("bad.toml");
        fs::write(
            &good,
            GOOD.replace(
                "name = \"beta\"",
                "name = \"beta\"\n\n[feature.mcp.b]\ncommand = \"x\"",
            ),
        )
        .expect("write");
        fs::write(
            &bad,
            GOOD.replacen("name = \"alpha\"", "name = \"alpha\"\nnmae = 1", 1),
        )
        .expect("write");
        let e = format!("{:#}", check_file(&bad, None).expect_err("typo"));
        assert!(e.contains("unknown field"), "{e}");
        // GOOD leaves `codex:notify` unresolved, so even the good one fails here, naming both.
        let e = format!("{:#}", check_file(&good, None).expect_err("clash"));
        assert!(e.contains("`alpha` and `beta`"), "{e}");
        let ok = format!(
            "{GOOD}\n[[resolve]]\nharness = \"codex\"\nkey = \"notify\"\nowner = \"alpha\"\n"
        );
        fs::write(&good, &ok).expect("write");
        let line = check_file(&good, None).expect("ok");
        assert!(
            line.contains(&hex::encode(Sha256::digest(ok.as_bytes()))),
            "{line}"
        );
    }

    #[test]
    fn mcp_shapes_are_checked_and_overlapping_keys_clash() {
        let bad = GOOD.replace("args = [\"--x\"]", "url = \"http://x\"");
        assert!(format!("{:#}", Profile::parse(&bad).expect_err("rejected")).contains("no `url`"));
        let sse = GOOD.replace(
            "command = \"/bin/alpha\"\nargs = [\"--x\"]",
            "type = \"sse\"\nurl = \"http://x/sse\"\nheaders = { A = \"b\" }",
        );
        assert!(format!("{:#}", Profile::parse(&sse).expect_err("rejected")).contains("only `url`"));
        let overlap = GOOD.replace(
            "[[feature]]\nname = \"beta\"\n\n[[feature.setting]]\nharness = \"codex\"\nkey = \"notify\"",
            "[[feature]]\nname = \"beta\"\n\n[[feature.setting]]\nharness = \"codex\"\nkey = \"notify.deep\"",
        );
        let a = Profile::parse(&overlap)
            .expect("parse")
            .analyse(&BTreeSet::new());
        assert_eq!(a.clashes.len(), 1);
        assert!(a.clashes[0].hint.contains("inside the other"));
    }

    #[test]
    fn a_server_name_in_the_registry_and_a_feature_clashes() {
        let p = Profile::parse(GOOD).expect("parse");
        let a = p.analyse(&BTreeSet::from(["alpha".to_owned()]));
        let c = a
            .clashes
            .iter()
            .find(|c| c.slot == "mcp:alpha")
            .expect("clash");
        assert_eq!(c.features, ["alpha", "registry"]);
        assert!(a.contested_servers.contains("alpha"));
    }

    fn with_mcp(body: &str) -> String {
        format!(
            "schema = \"stratum-profile/1\"\n\n[[feature]]\nname = \"a\"\n\n[feature.mcp.x]\n{body}\n"
        )
    }

    #[test]
    fn m1_a_literal_header_or_env_value_is_rejected_and_a_reference_is_accepted() {
        let literal_header = with_mcp(
            "type = \"http\"\nurl = \"https://x\"\nheaders = { Authorization = \"Bearer sk-live-abc\" }",
        );
        let err = format!(
            "{:#}",
            Profile::parse(&literal_header).expect_err("rejected")
        );
        assert!(err.contains("secrets are referenced by name"), "{err}");
        assert!(err.contains("Authorization"), "{err}");
        assert!(
            !err.contains("sk-live-abc"),
            "the value is not echoed: {err}"
        );
        let literal_env =
            with_mcp("command = \"/bin/x\"\nenv = { TOKEN = \"abc\", OTHER = \"${SET_ME}\" }");
        let err = format!("{:#}", Profile::parse(&literal_env).expect_err("rejected"));
        assert!(
            err.contains("secrets are referenced by name") && err.contains("TOKEN"),
            "{err}"
        );
        assert!(!err.contains("OTHER"), "{err}");
        let empty_ref = with_mcp("command = \"/bin/x\"\nenv = { TOKEN = \"${}\" }");
        assert!(Profile::parse(&empty_ref).is_err(), "`${{}}` names nothing");
        let ok = with_mcp(
            "type = \"http\"\nurl = \"https://x\"\nheaders = { Authorization = \"Bearer ${X_TOKEN}\", Key = \"${X_KEY}\" }",
        );
        let p = Profile::parse(&ok).expect("references are accepted");
        assert_eq!(p.features[0].referenced_env(), ["X_KEY", "X_TOKEN"]);
    }

    /// S7. Linking member skills is something a profile has to say.
    #[test]
    fn member_skills_are_search_only_unless_the_profile_says_link() {
        let parse = |tail: &str| Profile::parse(&format!("schema = \"stratum-profile/1\"\n{tail}"));
        assert_eq!(MemberSkills::default(), MemberSkills::Search);
        for (tail, want) in [
            ("", MemberSkills::Search),
            ("[skills]\n", MemberSkills::Search),
            ("[skills]\nmember = \"search\"\n", MemberSkills::Search),
            ("[skills]\nmember = \"link\"\n", MemberSkills::Link),
        ] {
            assert_eq!(parse(tail).expect(tail).member_skills, want, "{tail:?}");
        }
        assert_eq!(
            Profile::parse(GOOD).expect("good").member_skills,
            MemberSkills::Search,
            "a profile written before the table existed links nothing"
        );
        for tail in [
            "[skills]\nmember = \"Link\"\n",
            "[skills]\nmember = \"all\"\n",
            "[skills]\nmember = true\n",
            "[skills]\nmembers = \"link\"\n",
            "[skill]\nmember = \"link\"\n",
        ] {
            assert!(parse(tail).is_err(), "{tail:?} must be rejected");
        }
    }
}
