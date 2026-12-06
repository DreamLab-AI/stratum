//! The reviewed skill catalogue (`deploy/skills/catalogue.toml`) and the
//! store index the build writes from it.

use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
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
    /// Not carried; another skill covers it.
    Merge,
    /// Not carried.
    Drop,
}

impl Action {
    pub(crate) fn carried(self) -> bool {
        matches!(self, Self::Keep | Self::Adapt)
    }
}

#[derive(Debug, Deserialize)]
struct File {
    skill: Vec<Entry>,
}

/// Reads and checks a catalogue: names are unique, and every merge names a
/// carried skill.
///
/// # Errors
///
/// When the file cannot be read or parsed, or fails a check.
pub(crate) fn load(path: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let file: File = toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
    let mut names = std::collections::BTreeSet::new();
    for e in &file.skill {
        if !names.insert(e.name.as_str()) {
            bail!("{}: named twice", e.name);
        }
        if e.name.is_empty() || e.name.contains('/') || e.name.starts_with('.') {
            bail!("{}: not a valid skill name", e.name);
        }
    }
    for e in &file.skill {
        if e.action == Action::Merge {
            let ok = file
                .skill
                .iter()
                .any(|o| o.name == e.merge_into && o.action.carried());
            if !ok {
                bail!(
                    "{}: merges into {:?}, which is not carried",
                    e.name,
                    e.merge_into
                );
            }
        }
    }
    Ok(file.skill)
}

/// One skill in the store's `index.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IndexEntry {
    pub(crate) name: String,
    /// `sha256:<hex>` of the skill's tree as stored.
    pub(crate) digest: String,
    /// `node:<name>`: approved by the node administrator.
    pub(crate) provenance: String,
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
