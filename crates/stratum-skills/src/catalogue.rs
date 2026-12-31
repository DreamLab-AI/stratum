//! The reviewed skill catalogue (`deploy/skills/catalogue.toml`) and the
//! store index the build writes from it.

use std::fs;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// One reviewed skill.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) action: Action,
    #[serde(default)]
    pub(crate) merge_into: String,
    pub(crate) class: String,
    #[serde(default)]
    pub(crate) tier0: bool,
    #[serde(default)]
    pub(crate) commands: Vec<String>,
    #[serde(default)]
    pub(crate) sidecars: Vec<String>,
    #[serde(default)]
    pub(crate) mcp: Vec<String>,
    #[serde(default)]
    pub(crate) credentials: Vec<String>,
    #[serde(default)]
    pub(crate) egress_hosts: Vec<String>,
    #[serde(default)]
    pub(crate) rewrites: Vec<String>,
}

/// What happens to a skill in the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    /// Carried as is.
    Keep,
    /// Carried with a note on what differs in Stratum.
    Adapt,
    /// Only a reviewed project overlay may supply the skill and its requirements.
    Overlay,
    /// Not carried; another skill covers it.
    Merge,
    /// Not carried.
    Drop,
}

impl Action {
    pub(crate) fn carried(self) -> bool {
        matches!(self, Self::Keep | Self::Adapt)
    }

    /// Whether a store can hold a skill of this name: a carried one, or one
    /// that a module or an overlay supplies.
    pub(crate) fn available(self) -> bool {
        self.carried() || self == Self::Overlay
    }
}

#[derive(Debug, Deserialize)]
struct File {
    skill: Vec<Entry>,
}

/// Reads and checks a catalogue: names are unique, and every merge names a
/// carried skill or an overlay slot.
///
/// # Errors
///
/// When the file cannot be read or parsed, or fails a check.
pub(crate) fn load(path: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let file: File = toml::from_str(&text)
        .map_err(|e| anyhow!(escaped(&e.to_string())))
        .with_context(|| format!("parse {}", path.display()))?;
    let mut names = std::collections::BTreeSet::new();
    for e in &file.skill {
        if !names.insert(e.name.as_str()) {
            bail!("{}: named twice", e.name);
        }
        if let Err(why) = check_name(&e.name) {
            bail!("{:?}: not a valid skill name ({why})", e.name);
        }
    }
    for e in &file.skill {
        if e.action == Action::Merge {
            let ok = file
                .skill
                .iter()
                .any(|o| o.name == e.merge_into && o.action.available());
            if !ok {
                bail!(
                    "{}: merges into {:?}, which is neither carried nor an overlay slot",
                    e.name,
                    e.merge_into
                );
            }
        }
    }
    Ok(file.skill)
}

/// `text` with its control characters, except line ends, written as escapes.
/// A parse error quotes the line it stopped at, and a terminal would act on
/// what that line holds.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() && c != '\n' {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}

/// Names a store keeps for its own files, which no skill may take.
const RESERVED_NAMES: [&str; 4] = [
    "profile.toml",
    "sha256",
    "index.json",
    "egress-allowlist.txt",
];
/// Longest skill name, in bytes.
const MAX_NAME_BYTES: usize = 64;

/// Whether `name` can be a skill's name: it becomes a link in the store's
/// top directory, so it is one plain path component that starts with an
/// ASCII letter or digit, continues with those or `.`, `_`, `-`, is at most
/// 64 bytes, and is not one of the store's own files.
///
/// # Errors
///
/// With the rule that `name` breaks.
pub(crate) fn check_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("it is empty");
    }
    if name.len() > MAX_NAME_BYTES {
        return Err("it is longer than 64 bytes");
    }
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err("it must start with an ASCII letter or digit");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("only ASCII letters, digits, '.', '_' and '-' are allowed");
    }
    if RESERVED_NAMES.contains(&name) {
        return Err("the store uses that name itself");
    }
    Ok(())
}

/// Who vouches for a skill. Readers decide this from the store an entry was
/// read from; the value written in a store's own index is a record, not an
/// authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Origin {
    /// Carried from the administrator's reviewed catalogue. An index written
    /// before this field existed reads as this.
    #[default]
    Reviewed,
    /// Added on a running node by `stratum-skills add`; nobody reviewed it.
    Member,
}

impl Origin {
    /// The word used in indexes and tool results.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reviewed => "reviewed",
            Self::Member => "member",
        }
    }
}

/// One skill in the store's `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IndexEntry {
    pub(crate) name: String,
    /// `sha256:<hex>` of the skill's tree as stored.
    pub(crate) digest: String,
    /// `node:<name>`: approved by the node administrator. `member:<name>`:
    /// added on a running node.
    pub(crate) provenance: String,
    /// Reviewed or member-made.
    #[serde(default)]
    pub(crate) origin: Origin,
    /// When a member-made skill was added (RFC 3339, UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) added: Option<String>,
    pub(crate) class: String,
    pub(crate) tier0: bool,
    pub(crate) description: String,
    pub(crate) commands: Vec<String>,
    pub(crate) sidecars: Vec<String>,
    pub(crate) mcp: Vec<String>,
    pub(crate) credentials: Vec<String>,
    pub(crate) egress_hosts: Vec<String>,
    /// Bytes of `SKILL.md`: what loading it costs.
    pub(crate) skill_md_bytes: u64,
}

/// The store index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Index {
    /// Format version.
    pub(crate) version: u32,
    pub(crate) skills: Vec<IndexEntry>,
}

impl Index {
    /// Reads `<store>/index.json`.
    ///
    /// # Errors
    ///
    /// When it cannot be read or parsed.
    pub(crate) fn read(store: &Path) -> Result<Self> {
        let path = store.join("index.json");
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
    }
}
