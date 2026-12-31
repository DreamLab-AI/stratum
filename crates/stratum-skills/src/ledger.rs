//! The ownership ledger: a record, per file, of exactly what the projector
//! wrote and for which feature, so it can take it away again and never
//! touches what it did not write.
//!
//! One JSON document, kept beside the persistent harness configs. It is
//! deterministic by construction (sorted maps, fixed field order, no
//! timestamps, no home-directory paths: files are keyed by their path under
//! the home). It holds names, hashes and feature names only; never a
//! `${VAR}`-expanded value, never a secret.
//!
//! The first format, `{"servers": [...]}`, is read and migrated: every name in
//! it is taken to be owned by the feature `registry` in every file that
//! carries servers, which is what the code that wrote it assumed, except that
//! Codex's file is not given the registry's SSE servers (it never received
//! them). For `OpenCode`'s file the migrated entry also lists the names the old
//! code wrote in the flat `mcp.<name>` shape (`legacy_flat`), which the next
//! run removes once; the settled ledger carries none.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::profile::REGISTRY_FEATURE;

/// The ledger's schema string.
pub(crate) const SCHEMA: &str = "stratum-ledger/1";

/// A file the projector may write, named by its path under the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Target {
    /// `~/.claude.json`: Claude Code's MCP servers.
    ClaudeJson,
    /// `~/.mcp.json`: the plain project-style MCP file.
    McpJson,
    /// `~/.claude/settings.json`: Claude Code hooks and settings.
    ClaudeSettings,
    /// `~/.codex/config.toml`: Codex servers and settings.
    CodexConfig,
    /// `~/.gemini/settings.json`: Antigravity's settings. It carried the
    /// MCP servers up to alpha.20; `agy` does not read them there (see
    /// [`Target::AntigravityMcp`]), so the projector now only removes the
    /// ones it wrote.
    GeminiSettings,
    /// `~/.gemini/config/mcp_config.json`: `agy`'s MCP servers.
    AntigravityMcp,
    /// `~/.config/opencode/opencode.json`: `OpenCode` servers and settings.
    OpenCodeConfig,
    /// `~/.claude/CLAUDE.md`: Claude Code's instructions.
    ClaudeMd,
    /// `~/.codex/AGENTS.md`: Codex's instructions.
    CodexMd,
    /// `~/.codex/hooks.json`: Codex's hooks, in Claude Code's shape.
    CodexHooks,
    /// `~/.gemini/config/hooks.json`: Antigravity's hooks, in named groups.
    AntigravityHooks,
}

impl Target {
    /// Every target, in the order they are written.
    pub(crate) const ALL: [Self; 11] = [
        Self::ClaudeJson,
        Self::McpJson,
        Self::ClaudeSettings,
        Self::GeminiSettings,
        Self::AntigravityMcp,
        Self::OpenCodeConfig,
        Self::CodexConfig,
        Self::ClaudeMd,
        Self::CodexMd,
        Self::CodexHooks,
        Self::AntigravityHooks,
    ];

    /// Path under the home; also the ledger key.
    pub(crate) fn rel(self) -> &'static str {
        match self {
            Self::ClaudeJson => ".claude.json",
            Self::McpJson => ".mcp.json",
            Self::ClaudeSettings => ".claude/settings.json",
            Self::CodexConfig => ".codex/config.toml",
            Self::GeminiSettings => ".gemini/settings.json",
            Self::AntigravityMcp => ".gemini/config/mcp_config.json",
            Self::OpenCodeConfig => ".config/opencode/opencode.json",
            Self::ClaudeMd => ".claude/CLAUDE.md",
            Self::CodexMd => ".codex/AGENTS.md",
            Self::CodexHooks => ".codex/hooks.json",
            Self::AntigravityHooks => ".gemini/config/hooks.json",
        }
    }

    /// Does this file carry MCP servers? `~/.gemini/settings.json` does not:
    /// `agy` ignores `mcpServers` there.
    pub(crate) fn has_servers(self) -> bool {
        !matches!(
            self,
            Self::ClaudeSettings
                | Self::GeminiSettings
                | Self::ClaudeMd
                | Self::CodexMd
                | Self::CodexHooks
                | Self::AntigravityHooks
        )
    }

    /// The file holding this harness's hooks, for a harness that has one.
    pub(crate) fn hooks_of(harness: crate::profile::Harness) -> Option<Self> {
        use crate::profile::Harness;
        match harness {
            Harness::Claude => Some(Self::ClaudeSettings),
            Harness::Codex => Some(Self::CodexHooks),
            Harness::Antigravity => Some(Self::AntigravityHooks),
            Harness::OpenCode => None,
        }
    }

    /// A file that holds only what profiles put there (hooks, settings),
    /// never servers or instructions: not created while there is nothing to
    /// write, and removed again when the projector made it and it empties.
    pub(crate) fn profile_only(self) -> bool {
        matches!(
            self,
            Self::ClaudeSettings | Self::CodexHooks | Self::AntigravityHooks
        )
    }

    /// Did the code that wrote the first ledger format put servers in this
    /// file? That code wrote Antigravity's servers into `settings.json` and
    /// knew no `mcp_config.json`.
    fn wrote_servers_before_the_ledger(self) -> bool {
        match self {
            Self::GeminiSettings => true,
            Self::AntigravityMcp => false,
            other => other.has_servers(),
        }
    }
}

/// One hook the projector added to a harness's hook file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HookRecord {
    /// The feature that declared it.
    pub(crate) feature: String,
    /// The hook event.
    pub(crate) event: String,
    /// Hex sha256 of the compact JSON of what was written: the matcher
    /// group (Claude Code, Codex) or the handler (Antigravity).
    pub(crate) hash: String,
}

/// One settings key the projector set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingRecord {
    /// The feature(s) whose value it is (several for a chain, in order).
    pub(crate) features: Vec<String>,
    /// Hex sha256 of the compact JSON of the value written. A different
    /// value found later means the owner has taken the key over.
    pub(crate) sha256: String,
    /// Only in the ledger written before a file changes: the hash of the
    /// value the file may still hold if the run is interrupted. Either hash
    /// means the key is ours. Never present in a settled ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) previous_sha256: Option<String>,
    /// Dotted paths of the parent tables or objects the projector created to
    /// hold this key (`tui` for `tui.theme`), outermost first. Removing the
    /// key prunes these, if they are empty then, and no other parent. A
    /// record from a ledger that predates the field lists none: such a
    /// parent is left in place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) created_parents: Vec<String>,
}

/// One instruction block the projector added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockRecord {
    /// Hex sha256 of the block text written.
    pub(crate) sha256: String,
    /// How many newlines were added in front of the block to separate it
    /// from the owner's text; removal takes exactly these away again.
    pub(crate) sep: usize,
}

/// What the projector wrote into one file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entries {
    /// Server name → feature.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) servers: BTreeMap<String, String>,
    /// Hooks, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) hooks: Vec<HookRecord>,
    /// Dotted settings key → record.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) settings: BTreeMap<String, SettingRecord>,
    /// Feature → instruction block.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) blocks: BTreeMap<String, BlockRecord>,
    /// Only in a ledger migrated from the first format, only for `OpenCode`'s
    /// file: names the old code wrote in the flat `mcp.<name>` shape. The
    /// next run removes exactly these flat entries, once; the settled ledger
    /// does not carry them. Nothing else is ever removed from the flat shape.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) legacy_flat: Vec<String>,
    /// The projector created this file (it did not exist before), so it
    /// removes the file again when nothing of the owner's is left in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) created: bool,
}

impl Entries {
    /// Nothing recorded (the `created` flag aside).
    pub(crate) fn is_empty(&self) -> bool {
        self.servers.is_empty()
            && self.hooks.is_empty()
            && self.settings.is_empty()
            && self.blocks.is_empty()
            && self.legacy_flat.is_empty()
    }

    /// Everything either side records: what a crash between writing the
    /// file and writing the ledger must still be able to undo.
    pub(crate) fn union(&self, other: &Self) -> Self {
        let mut u = self.clone();
        u.servers.extend(other.servers.clone());
        // Per record, the larger count of the two: identical groups are told
        // apart only by how many were recorded.
        let count = |hooks: &[HookRecord], h: &HookRecord| hooks.iter().filter(|x| *x == h).count();
        for h in &other.hooks {
            let (have, want) = (count(&u.hooks, h), count(&other.hooks, h));
            if have < want {
                u.hooks.push(h.clone());
            }
        }
        u.hooks.sort();
        for (key, rec) in &other.settings {
            let previous = match u.settings.get(key) {
                Some(old) if old.sha256 != rec.sha256 => Some(old.sha256.clone()),
                _ => None,
            };
            u.settings.insert(
                key.clone(),
                SettingRecord {
                    previous_sha256: previous,
                    ..rec.clone()
                },
            );
        }
        u.blocks.extend(other.blocks.clone());
        u.legacy_flat.extend(other.legacy_flat.iter().cloned());
        u.legacy_flat.sort();
        u.legacy_flat.dedup();
        u.created |= other.created;
        u
    }
}

/// The whole ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ledger {
    /// [`SCHEMA`].
    pub(crate) schema: String,
    /// Hex sha256 of the profile applied, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) profile_sha256: Option<String>,
    /// Hex sha256 of the registry applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) registry_sha256: Option<String>,
    /// Per file, keyed by [`Target::rel`]; files with nothing recorded are
    /// left out.
    #[serde(default)]
    pub(crate) files: BTreeMap<String, Entries>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            schema: SCHEMA.to_owned(),
            profile_sha256: None,
            registry_sha256: None,
            files: BTreeMap::new(),
        }
    }
}

impl Ledger {
    /// Reads the ledger, migrating the first format. A missing or empty
    /// file is an empty ledger. `codex_unwritable` names the registry servers
    /// Codex cannot hold (see [`Ledger::migrate`]).
    ///
    /// # Errors
    ///
    /// When the file exists but is neither format, or is a newer schema. It
    /// is not guessed at: a ledger read wrongly would claim, or disclaim,
    /// entries that are the owner's.
    pub(crate) fn read(path: &Path, codex_unwritable: &BTreeSet<String>) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("parse ledger {}", path.display()))?;
        match v.get("schema").and_then(Value::as_str) {
            Some(SCHEMA) => serde_json::from_value(v)
                .map_err(|e| crate::text::one_line_error(&e.into()))
                .with_context(|| format!("parse ledger {}", path.display())),
            Some(other) => bail!(
                "ledger {} has schema `{}`; this build reads `{SCHEMA}`",
                path.display(),
                crate::text::escaped_line(other)
            ),
            None => Self::migrate(&v, codex_unwritable)
                .with_context(|| format!("{} is not a projection ledger", path.display())),
        }
    }

    /// The first format: `{"servers": ["name", …]}`.
    ///
    /// `codex_unwritable` is the registry names the old code never wrote into
    /// Codex's file (the SSE servers): it listed them in its state file but
    /// they were not in Codex's, so Codex's file is not given them.
    pub(crate) fn migrate(v: &Value, codex_unwritable: &BTreeSet<String>) -> Result<Self> {
        let names: Vec<String> = serde_json::from_value(
            v.get("servers")
                .cloned()
                .context("no `servers` list and no `schema`")?,
        )?;
        let mut ledger = Self::default();
        if names.is_empty() {
            return Ok(ledger);
        }
        for target in Target::ALL
            .into_iter()
            .filter(|t| t.wrote_servers_before_the_ledger())
        {
            let legacy_flat = if target == Target::OpenCodeConfig {
                // `servers` is the table the new shape lives in, not a name.
                names.iter().filter(|n| *n != "servers").cloned().collect()
            } else {
                Vec::new()
            };
            ledger.files.insert(
                target.rel().to_owned(),
                Entries {
                    servers: names
                        .iter()
                        .filter(|n| target != Target::CodexConfig || !codex_unwritable.contains(*n))
                        .map(|n| (n.clone(), REGISTRY_FEATURE.to_owned()))
                        .collect(),
                    legacy_flat,
                    ..Entries::default()
                },
            );
        }
        Ok(ledger)
    }

    /// What is recorded for `target`.
    pub(crate) fn entries(&self, target: Target) -> Entries {
        self.files.get(target.rel()).cloned().unwrap_or_default()
    }

    /// Records `entries` for `target`, or forgets the file when it holds
    /// nothing.
    pub(crate) fn set(&mut self, target: Target, entries: Entries) {
        if entries.is_empty() && !entries.created {
            self.files.remove(target.rel());
        } else {
            self.files.insert(target.rel().to_owned(), entries);
        }
    }

    /// The ledger as bytes: identical input, identical output.
    ///
    /// # Errors
    ///
    /// Only if serialisation fails, which these types cannot cause.
    pub(crate) fn to_text(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_format_is_migrated_to_every_server_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("state.json");
        fs::write(&p, r#"{"servers":["a","b"]}"#).expect("write");
        let l = Ledger::read(&p, &BTreeSet::new()).expect("read");
        assert_eq!(l.files.len(), 5, "claude, mcp, gemini, opencode, codex");
        assert_eq!(l.entries(Target::CodexConfig).servers["a"], "registry");
        assert!(!l.files.contains_key(Target::ClaudeSettings.rel()));
    }

    #[test]
    fn a_ledger_round_trips_byte_for_byte_and_rejects_strangers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("state.json");
        let mut l = Ledger::default();
        l.set(
            Target::ClaudeMd,
            Entries {
                blocks: BTreeMap::from([(
                    "f".to_owned(),
                    BlockRecord {
                        sha256: "00".into(),
                        sep: 2,
                    },
                )]),
                ..Entries::default()
            },
        );
        let text = l.to_text().expect("text");
        fs::write(&p, &text).expect("write");
        let back = Ledger::read(&p, &BTreeSet::new()).expect("read");
        assert_eq!(back, l);
        assert_eq!(back.to_text().expect("text"), text);
        fs::write(&p, r#"{"schema":"stratum-ledger/9"}"#).expect("write");
        assert!(Ledger::read(&p, &BTreeSet::new()).is_err());
        fs::write(&p, r#"{"other":1}"#).expect("write");
        assert!(Ledger::read(&p, &BTreeSet::new()).is_err());
        fs::write(&p, "not json").expect("write");
        assert!(Ledger::read(&p, &BTreeSet::new()).is_err());
        assert_eq!(
            Ledger::read(&dir.path().join("absent"), &BTreeSet::new()).expect("absent"),
            Ledger::default()
        );
    }

    #[test]
    fn m3_migration_does_not_give_codex_the_registry_names_it_never_received() {
        let v: Value =
            serde_json::from_str(r#"{"servers":["skills","browser-gpu"]}"#).expect("json");
        let sse = BTreeSet::from(["browser-gpu".to_owned()]);
        let l = Ledger::migrate(&v, &sse).expect("migrate");
        assert!(
            !l.entries(Target::CodexConfig)
                .servers
                .contains_key("browser-gpu"),
            "codex never got an SSE server, so it cannot own one"
        );
        assert!(l
            .entries(Target::CodexConfig)
            .servers
            .contains_key("skills"));
        for t in [
            Target::ClaudeJson,
            Target::McpJson,
            Target::GeminiSettings,
            Target::OpenCodeConfig,
        ] {
            assert!(
                l.entries(t).servers.contains_key("browser-gpu"),
                "{t:?} did"
            );
        }
        assert!(
            l.entries(Target::AntigravityMcp).is_empty(),
            "the first format's code never wrote agy's file, so it owns nothing there"
        );
    }

    #[test]
    fn p8_a_ledger_from_alpha20_without_the_new_target_reads() {
        let text = r#"{
  "schema": "stratum-ledger/1",
  "files": {
    ".gemini/settings.json": {"servers": {"skills": "skills"}},
    ".claude.json": {"servers": {"skills": "skills"}}
  }
}"#;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ledger.json");
        std::fs::write(&path, text).expect("write");
        let l = Ledger::read(&path, &BTreeSet::new()).expect("an alpha.20 ledger reads");
        assert_eq!(
            l.entries(Target::GeminiSettings).servers.get("skills"),
            Some(&"skills".to_owned())
        );
        assert!(l.entries(Target::AntigravityMcp).is_empty());
        assert!(!l.entries(Target::AntigravityMcp).created);
    }

    #[test]
    fn p8_only_agys_own_file_and_the_other_server_files_carry_servers() {
        let with: Vec<Target> = Target::ALL
            .into_iter()
            .filter(|t| t.has_servers())
            .collect();
        assert_eq!(
            with,
            vec![
                Target::ClaudeJson,
                Target::McpJson,
                Target::AntigravityMcp,
                Target::OpenCodeConfig,
                Target::CodexConfig,
            ]
        );
        assert_eq!(
            Target::AntigravityMcp.rel(),
            ".gemini/config/mcp_config.json"
        );
    }

    #[test]
    fn h3_the_union_keeps_the_larger_count_of_identical_hook_records() {
        let rec = |feature: &str| HookRecord {
            feature: feature.to_owned(),
            event: "Stop".to_owned(),
            hash: "aa".to_owned(),
        };
        let one = Entries {
            hooks: vec![rec("a")],
            ..Entries::default()
        };
        let two = Entries {
            hooks: vec![rec("a"), rec("a")],
            ..Entries::default()
        };
        assert_eq!(one.union(&two).hooks.len(), 2);
        assert_eq!(two.union(&one).hooks.len(), 2);
        assert_eq!(two.union(&two).hooks.len(), 2);
    }
}
