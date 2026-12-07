//! `stratum-skills project`: on every attach, make each harness see the
//! workspace's agent environment, without touching what the owner
//! configured themselves.
//!
//! # What is projected
//!
//! - **MCP servers**, from the registry (`/etc/stratum/mcp.json`, treated as
//!   the implicit feature `registry`, which has no requirements) and from the
//!   features of the optional profile, into Claude Code (`~/.claude.json`),
//!   Codex (`~/.codex/config.toml`), Antigravity (`~/.gemini/settings.json`),
//!   `OpenCode` (`~/.config/opencode/opencode.json`) and a plain
//!   `~/.mcp.json`, each in that harness's own format. `${VAR}` is resolved
//!   from the environment at projection time, because not every harness
//!   expands it.
//! - **Hooks** in `~/.claude/settings.json`, as matcher groups appended after
//!   the owner's.
//! - **Settings keys** in each harness's settings file, by dotted path.
//! - **Instruction blocks**, one per feature, in `~/.claude/CLAUDE.md` and
//!   `~/.codex/AGENTS.md`, each between markers that name the feature.
//! - **Skills**: each available Tier 0 skill is linked into every harness's
//!   skill directory as a link into the read-only store. A real directory
//!   with the name of a catalogued skill (a copy made before the store
//!   existed) is moved aside to `<dir>.retired/`, never deleted. A short
//!   managed block in the two instruction files says how to find the rest.
//!
//! # The profile
//!
//! The profile ([`crate::profile`]) lists features. A feature is data and
//! runs no code. The output is a pure function of the profile, the registry,
//! the harness and which services answer *now*; running the projector twice
//! gives byte-identical files and ledger. A feature whose `requires` do not
//! all answer is omitted whole, and the outcome, the log and the report say
//! so; the next run applies it when the service is back.
//!
//! Where a harness has one slot several features claim, the profile must
//! name one owner or an ordered chain. An unresolved clash writes nothing
//! for that slot (and removes what was written for it before); everything
//! else is still projected, and the run ends in an error naming both
//! features. MCP server names have one owner: a name defined twice is a
//! clash, the registry included.
//!
//! # The ledger
//!
//! [`crate::ledger`] records, per file, every server, hook, settings key and
//! instruction block the projector wrote and for which feature. A run
//! removes exactly the entries the ledger records that the plan no longer
//! wants, and never edits anything it did not write: an owner-defined server
//! of the same name, or a settings key the owner set (or changed after it was
//! written), is left alone and reported. The ledger is written before a file
//! is changed (with both the old and the new entries) and again after, so an
//! interrupted run can still be undone. A run holds an exclusive lock beside
//! the ledger, so two attaches never interleave.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::blocks::{self, edit_md, feature_block, SKILLS_BEGIN, SKILLS_END};
use crate::catalogue::Index;
use crate::check::{read_registry, Server};
use crate::edit::{
    edit_codex, edit_json, hook_group, Desired, Edited, HookEntry, Refusal, SettingClaim,
};
use crate::ledger::{Entries, Ledger, Target};
use crate::profile::{Clash, Harness, Profile, Requirement, Slot, Verdict, REGISTRY_FEATURE};

/// Schema string of the report file.
const REPORT_SCHEMA: &str = "stratum-projection-report/1";

/// Answers whether a requirement is met right now: `Ok`, or why not.
pub(crate) type Reach<'a> = &'a dyn Fn(&Requirement) -> Result<(), String>;

/// Where everything is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Paths<'a> {
    /// The harness home.
    pub(crate) home: &'a Path,
    /// The MCP registry.
    pub(crate) registry: &'a Path,
    /// The workspace profile, if any.
    pub(crate) profile: Option<&'a Path>,
    /// The skill store.
    pub(crate) store: &'a Path,
    /// The ledger file.
    pub(crate) ledger: &'a Path,
    /// Where to write the JSON report, if anywhere.
    pub(crate) report: Option<&'a Path>,
}

/// What to project, from where.
pub(crate) struct Inputs<'a> {
    /// Where everything is.
    pub(crate) paths: &'a Paths<'a>,
    /// Tier 0 skills the caller found available.
    pub(crate) available: &'a [String],
    /// Whether a requirement is met now.
    pub(crate) reach: Reach<'a>,
}

/// Whether a feature was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    /// Its servers, hooks, settings and instructions were projected.
    Applied,
    /// A requirement did not answer; none of it was projected.
    Omitted,
}

/// One feature's line in the report.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FeatureReport {
    /// The feature name (`registry` for the MCP registry).
    pub(crate) name: String,
    /// Applied or omitted.
    pub(crate) status: Status,
    /// For an omitted feature: each requirement that did not answer, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) reasons: Vec<String>,
    /// Environment variable names the feature expects that are unset or
    /// empty (names only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) env_missing: Vec<String>,
}

/// The machine-readable account of one run. It holds no timestamp, so the
/// same inputs give the same file.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Report {
    /// [`REPORT_SCHEMA`].
    pub(crate) schema: String,
    /// Hex sha256 of the profile file, if one was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) profile_sha256: Option<String>,
    /// Hex sha256 of the registry file.
    pub(crate) registry_sha256: String,
    /// Every feature, by name.
    pub(crate) features: Vec<FeatureReport>,
    /// Unresolved clashes; nothing is written for these slots.
    pub(crate) clashes: Vec<Clash>,
    /// What was left alone because the owner got there first.
    pub(crate) refused: Vec<Refusal>,
    /// Other things worth knowing (a contested slot left empty because its
    /// owner is omitted, …).
    pub(crate) notes: Vec<String>,
}

/// What one projection did.
#[derive(Debug)]
pub(crate) struct Outcome {
    /// MCP servers projected (before a harness drops one it cannot speak).
    pub(crate) servers: usize,
    /// Tier 0 skills linked.
    pub(crate) linked: Vec<String>,
    /// Copies moved aside.
    pub(crate) retired: Vec<String>,
    /// Tier 0 skills not linked because they cannot work here.
    pub(crate) unavailable_tier0: Vec<String>,
    /// The full account.
    pub(crate) report: Report,
}

impl Outcome {
    /// One line per thing an operator should see: omitted features, unset
    /// environment names, refusals and notes.
    pub(crate) fn advisories(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for f in &self.report.features {
            if f.status == Status::Omitted {
                lines.push(format!(
                    "feature `{}` omitted: {}",
                    f.name,
                    f.reasons.join("; ")
                ));
            }
            if !f.env_missing.is_empty() {
                lines.push(format!(
                    "feature `{}` expects environment variables that are not set: {}",
                    f.name,
                    f.env_missing.join(", ")
                ));
            }
        }
        for r in &self.report.refused {
            lines.push(format!(
                "left alone {} in {} (feature `{}`): {}",
                r.what, r.file, r.feature, r.reason
            ));
        }
        lines.extend(self.report.notes.iter().cloned());
        lines
    }
}

/// What the plan wants everywhere, before any file is touched.
struct Plan {
    report: Report,
    servers: usize,
    desired: BTreeMap<Target, Desired>,
}

fn harness_target(h: Harness) -> Target {
    match h {
        Harness::Claude => Target::ClaudeSettings,
        Harness::Codex => Target::CodexConfig,
        Harness::Antigravity => Target::GeminiSettings,
        Harness::OpenCode => Target::OpenCodeConfig,
    }
}

fn md_target(h: Harness) -> Option<Target> {
    match h {
        Harness::Claude => Some(Target::ClaudeMd),
        Harness::Codex => Some(Target::CodexMd),
        Harness::Antigravity | Harness::OpenCode => None,
    }
}

/// Probes every feature's requirements and records the verdicts; returns
/// the names of the features that are applied (the registry always is).
fn judge_features(
    profile: Option<&Profile>,
    reach: Reach<'_>,
    out: &mut Vec<FeatureReport>,
) -> BTreeSet<String> {
    let mut applied = BTreeSet::from([REGISTRY_FEATURE.to_owned()]);
    for f in profile.map(|p| p.features.as_slice()).unwrap_or_default() {
        let reasons: Vec<String> = f
            .requires
            .iter()
            .filter_map(|r| reach(r).err().map(|why| format!("{r}: {why}")))
            .collect();
        let env_missing = f
            .referenced_env()
            .iter()
            .filter(|n| std::env::var(n).map_or(true, |v| v.is_empty()))
            .cloned()
            .collect();
        let status = if reasons.is_empty() {
            applied.insert(f.name.clone());
            Status::Applied
        } else {
            Status::Omitted
        };
        out.push(FeatureReport {
            name: f.name.clone(),
            status,
            reasons,
            env_missing,
        });
    }
    applied
}

/// What a settings slot is to hold, given who is applied; `None` leaves it
/// unwritten (a clash, or nobody to write it). Says why in `notes` when an
/// omitted owner or chain is the reason.
fn slot_claim(
    slot_name: &str,
    slot: &Slot,
    applied: &BTreeSet<String>,
    notes: &mut Vec<String>,
) -> Option<SettingClaim> {
    let sole = |f: &String, v: &Value| SettingClaim {
        features: vec![f.clone()],
        value: v.clone(),
    };
    match &slot.verdict {
        Verdict::Clash => None,
        Verdict::Sole => slot
            .claims
            .iter()
            .find(|(f, _)| applied.contains(*f))
            .map(|(f, v)| sole(f, v)),
        Verdict::Owner(o) if applied.contains(o) => slot.claims.get(o).map(|v| sole(o, v)),
        Verdict::Owner(o) => {
            notes.push(format!(
                "{slot_name}: its owner `{o}` is omitted, so the slot is left empty"
            ));
            None
        }
        Verdict::Chain(chain) => {
            let live: Vec<&String> = chain.iter().filter(|f| applied.contains(*f)).collect();
            if live.is_empty() {
                notes.push(format!(
                    "{slot_name}: every feature in its chain is omitted, so the slot is left empty"
                ));
                return None;
            }
            let value = live
                .iter()
                .filter_map(|f| slot.claims.get(*f).and_then(Value::as_array))
                .flatten()
                .cloned()
                .collect();
            Some(SettingClaim {
                features: live.into_iter().cloned().collect(),
                value: Value::Array(value),
            })
        }
    }
}

/// Works out, from the declared profile and the services that answer now,
/// what every file should hold.
fn plan(
    registry: &BTreeMap<String, Server>,
    registry_sha256: String,
    profile: Option<&Profile>,
    reach: Reach<'_>,
) -> Plan {
    let mut report = Report {
        schema: REPORT_SCHEMA.to_owned(),
        profile_sha256: profile.map(|p| p.sha256.clone()),
        registry_sha256,
        features: vec![FeatureReport {
            name: REGISTRY_FEATURE.to_owned(),
            status: Status::Applied,
            reasons: Vec::new(),
            env_missing: Vec::new(),
        }],
        clashes: Vec::new(),
        refused: Vec::new(),
        notes: Vec::new(),
    };
    let applied = judge_features(profile, reach, &mut report.features);
    let registry_names: BTreeSet<String> = registry.keys().cloned().collect();
    let analysis = profile.map(|p| p.analyse(&registry_names));
    let contested = analysis
        .as_ref()
        .map(|a| a.contested_servers.clone())
        .unwrap_or_default();
    report.clashes = analysis
        .as_ref()
        .map(|a| a.clashes.clone())
        .unwrap_or_default();

    let mut servers: BTreeMap<String, (String, Server)> = BTreeMap::new();
    for (name, server) in registry {
        if !contested.contains(name) {
            servers.insert(name.clone(), (REGISTRY_FEATURE.to_owned(), server.clone()));
        }
    }
    let mut desired: BTreeMap<Target, Desired> = Target::ALL
        .into_iter()
        .map(|t| (t, Desired::default()))
        .collect();
    let mut texts: BTreeMap<(Target, &str), Vec<&str>> = BTreeMap::new();
    if let Some(p) = profile {
        for f in p.features.iter().filter(|f| applied.contains(&f.name)) {
            for (name, def) in &f.mcp {
                if !contested.contains(name) {
                    servers.insert(name.clone(), (f.name.clone(), def.to_server()));
                }
            }
            for h in &f.hooks {
                if let Some(d) = desired.get_mut(&Target::ClaudeSettings) {
                    d.hooks.push(HookEntry {
                        feature: f.name.clone(),
                        event: h.event.clone(),
                        group: hook_group(h.matcher.as_deref(), &h.command, h.timeout),
                    });
                }
            }
            for i in &f.instructions {
                for h in &i.harnesses {
                    if let Some(t) = md_target(*h) {
                        texts.entry((t, &f.name)).or_default().push(&i.text);
                    }
                }
            }
        }
    }
    for ((target, feature), parts) in texts {
        if let Some(d) = desired.get_mut(&target) {
            d.blocks
                .insert(feature.to_owned(), feature_block(feature, &parts));
        }
    }
    if let Some(a) = &analysis {
        for ((harness, key), slot) in &a.slots {
            let name = format!("{harness}:{key}");
            let claim = slot_claim(&name, slot, &applied, &mut report.notes);
            if let (Some(claim), Some(d)) = (claim, desired.get_mut(&harness_target(*harness))) {
                d.settings.insert(key.clone(), claim);
            }
        }
    }
    let count = servers.len();
    for (target, d) in &mut desired {
        if target.has_servers() {
            d.servers.clone_from(&servers);
        }
    }
    Plan {
        report,
        servers: count,
        desired,
    }
}

/// Projects the registry, the profile and the Tier 0 skills into the home.
///
/// # Errors
///
/// When the registry, the profile, the ledger or the store index cannot be
/// read or is invalid (nothing is written then), or when a config cannot be
/// parsed or written. An unresolved clash is not an error here: it is in
/// [`Report::clashes`], nothing is written for its slot, and the caller
/// decides what to do about it.
pub(crate) fn project(inputs: &Inputs<'_>) -> Result<Outcome> {
    // Held until the run ends. Taken before anything is read, so a run that
    // waited sees what the run before it left.
    let _lock = RunLock::take(inputs.paths.ledger)?;
    let registry_bytes = fs::read(inputs.paths.registry)
        .with_context(|| format!("read {}", inputs.paths.registry.display()))?;
    let servers = read_registry(inputs.paths.registry)?;
    let profile = inputs
        .paths
        .profile
        .map(|p| {
            let text = fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
            Profile::parse(&text).with_context(|| format!("profile {}", p.display()))
        })
        .transpose()?;
    let index = Index::read(inputs.paths.store)?;
    let sse: BTreeSet<String> = servers
        .iter()
        .filter(|(_, s)| matches!(s, Server::Sse { .. }))
        .map(|(n, _)| n.clone())
        .collect();
    let mut ledger = Ledger::read(inputs.paths.ledger, &sse)?;
    let on_disk = fs::read_to_string(inputs.paths.ledger).unwrap_or_default();

    let mut plan = plan(
        &servers,
        blocks::sha256_hex(&String::from_utf8_lossy(&registry_bytes)),
        profile.as_ref(),
        inputs.reach,
    );
    ledger
        .profile_sha256
        .clone_from(&plan.report.profile_sha256);
    ledger.registry_sha256 = Some(plan.report.registry_sha256.clone());
    let mut saver = LedgerSaver {
        path: inputs.paths.ledger,
        last: on_disk,
    };
    let mut out = Outcome {
        servers: plan.servers,
        linked: Vec::new(),
        retired: Vec::new(),
        unavailable_tier0: Vec::new(),
        report: plan.report.clone(),
    };

    let mut refused = Vec::new();
    for target in Target::ALL {
        if matches!(target, Target::ClaudeMd | Target::CodexMd) {
            continue;
        }
        let desired = plan.desired.remove(&target).unwrap_or_default();
        refused.extend(apply_target(
            inputs.paths.home,
            target,
            &desired,
            None,
            &mut ledger,
            &mut saver,
        )?);
    }

    link_skills(inputs, &index, &mut out)?;

    let skills_block = format!(
        "{SKILLS_BEGIN}\n## Skills in this workspace\n\n\
         {} skills are pinned here ({}). {} more are approved for this node: \
         find them with the `skills_search` tool and load one with `skills_load` before \
         following it. `skills_list` shows which work in this workspace and why others do not.\n\
         {SKILLS_END}\n",
        out.linked.len(),
        out.linked.join(", "),
        index.skills.len().saturating_sub(out.linked.len()),
    );
    for target in [Target::ClaudeMd, Target::CodexMd] {
        let desired = plan.desired.remove(&target).unwrap_or_default();
        refused.extend(apply_target(
            inputs.paths.home,
            target,
            &desired,
            Some(&skills_block),
            &mut ledger,
            &mut saver,
        )?);
    }
    saver.save(&ledger)?;

    refused.sort();
    out.report.refused = refused;
    if let Some(path) = inputs.paths.report {
        write_file(path, &serde_json::to_string_pretty(&out.report)?)?;
    }
    Ok(out)
}

/// An exclusive `flock` on `<ledger>.lock`, beside the ledger, held for a
/// whole run. Two attaches that start together would otherwise both read the
/// same ledger, and the second would take what the first wrote for the
/// owner's. The second run waits (blocking, not an error) and then starts from
/// the first's result. The lock goes when the value is dropped or the process
/// exits; the lock file is never removed.
struct RunLock {
    _file: fs::File,
}

impl RunLock {
    fn take(ledger: &Path) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut name = ledger.as_os_str().to_owned();
        name.push(".lock");
        let path = PathBuf::from(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
            .map_err(std::io::Error::from)
            .with_context(|| format!("lock {}", path.display()))?;
        Ok(Self { _file: file })
    }
}

/// Writes the ledger when its text changes.
struct LedgerSaver<'a> {
    path: &'a Path,
    last: String,
}

impl LedgerSaver<'_> {
    fn save(&mut self, ledger: &Ledger) -> Result<()> {
        let text = ledger.to_text()?;
        if text != self.last {
            write_file(self.path, &text)?;
            self.last = text;
        }
        Ok(())
    }
}

/// Brings one file in line with the plan. The ledger is written with the
/// union of the old and new entries before the file changes, and with the new
/// entries after.
fn apply_target(
    home: &Path,
    target: Target,
    desired: &Desired,
    skills_block: Option<&str>,
    ledger: &mut Ledger,
    saver: &mut LedgerSaver<'_>,
) -> Result<Vec<Refusal>> {
    let old = ledger.entries(target);
    // Files that carry only profile content are left alone, not created,
    // when there is nothing to do.
    if target == Target::ClaudeSettings && !desired.has_profile_content() && old.is_empty() {
        return Ok(Vec::new());
    }
    let path = home.join(target.rel());
    // Only a file that is not there is empty. One that is there and cannot
    // be read (not UTF-8, no permission, a directory) is the owner's, and
    // treating it as empty would overwrite it with only our content.
    let (existed, text) = match fs::read_to_string(&path) {
        Ok(t) => (true, t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, String::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let mut edited: Edited = match target {
        Target::CodexConfig => edit_codex(&text, desired, &old)?,
        Target::ClaudeMd | Target::CodexMd => {
            let (new_text, records) = edit_md(
                &text,
                skills_block.unwrap_or_default(),
                &desired.blocks,
                &old.blocks,
            );
            Edited {
                text: new_text,
                entries: Entries {
                    blocks: records,
                    created: old.created,
                    ..Entries::default()
                },
                refused: Vec::new(),
                empty: false,
            }
        }
        _ => edit_json(target, &text, desired, &old)?,
    };
    if target == Target::ClaudeSettings {
        edited.entries.created = old.created || (!existed && !edited.entries.is_empty());
        if edited.entries.created && edited.entries.is_empty() && edited.empty {
            // The projector made this file and nothing of the owner's is in it.
            ledger.set(target, old.union(&edited.entries));
            saver.save(ledger)?;
            // Remove the file only if it is still a regular file: if the
            // member has swapped in a link, it is theirs and is left.
            let is_file = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
            if is_file {
                fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
            }
            edited.entries.created = false;
            ledger.set(target, edited.entries);
            saver.save(ledger)?;
            return Ok(edited.refused);
        }
    }
    if edited.text != text || !existed {
        ledger.set(target, old.union(&edited.entries));
        saver.save(ledger)?;
        write_file(&path, &edited.text)?;
    }
    ledger.set(target, edited.entries);
    saver.save(ledger)?;
    Ok(edited.refused)
}

/// Links each available Tier 0 skill into every harness's skill directory.
fn link_skills(inputs: &Inputs<'_>, index: &Index, out: &mut Outcome) -> Result<()> {
    let store = inputs.paths.store;
    let available = inputs.available;
    let catalogued: Vec<&str> = index.skills.iter().map(|s| s.name.as_str()).collect();
    let tier0: Vec<&str> = index
        .skills
        .iter()
        .filter(|s| s.tier0)
        .map(|s| s.name.as_str())
        .collect();
    for dir in [
        ".claude/skills",
        ".codex/skills",
        ".gemini/skills",
        ".config/opencode/skill",
    ] {
        let dir = inputs.paths.home.join(dir);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        for entry in fs::read_dir(&dir)?.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let meta = path.symlink_metadata()?;
            if meta.file_type().is_symlink() {
                // Ours if it points into the store; drop it unless still pinned.
                let target = fs::read_link(&path).unwrap_or_default();
                if target.starts_with(store)
                    && !(tier0.contains(&name.as_str()) && available.contains(&name))
                {
                    fs::remove_file(&path)?;
                }
            } else if meta.is_dir() && catalogued.contains(&name.as_str()) {
                let retired = dir.with_extension("retired");
                fs::create_dir_all(&retired)?;
                let dest = unique(&retired.join(&name));
                fs::rename(&path, &dest).with_context(|| format!("retire {}", path.display()))?;
                out.retired.push(format!("{}", path.display()));
            }
        }
        for name in &tier0 {
            if !available.iter().any(|a| a == name) {
                continue;
            }
            let link = dir.join(name);
            if link.symlink_metadata().is_err() {
                symlink(store.join(name), &link)
                    .with_context(|| format!("link {}", link.display()))?;
            }
        }
    }
    for name in &tier0 {
        if available.iter().any(|a| a == name) {
            out.linked.push((*name).to_owned());
        } else {
            out.unavailable_tier0.push((*name).to_owned());
        }
    }
    Ok(())
}

fn unique(path: &Path) -> PathBuf {
    if path.symlink_metadata().is_err() {
        return path.to_path_buf();
    }
    (1..=u32::MAX)
        .map(|i| path.with_extension(format!("{i}")))
        .find(|p| p.symlink_metadata().is_err())
        .expect("an unused name")
}

/// Writes through any symlink (the harness homes are links into the
/// persistent auth directory), atomically.
///
/// The temporary file is created exclusively, under a name no other write
/// shares, with mode 0600 from the first byte, so content that may hold
/// expanded secrets is never readable by anyone else while it is written. Just
/// before the rename it is given the mode of the file it replaces (0600 for a
/// new file).
fn write_file(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);

    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(parent) = real.parent() {
        fs::create_dir_all(parent)?;
    }
    let mode = fs::metadata(&real).map_or(0o600, |m| m.permissions().mode() & 0o7777);
    let name = real
        .file_name()
        .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned());
    let (tmp, mut file) = loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = real.with_file_name(format!(".{name}.{}.{n}.stratum-tmp", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("create {}", tmp.display())),
        }
    };
    let written = file
        .write_all(text.as_bytes())
        // The mode the final file is to have: the replaced file's, if any.
        .and_then(|()| file.set_permissions(fs::Permissions::from_mode(mode)))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write {}", tmp.display()));
    }
    fs::rename(&tmp, &real).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        anyhow::Error::new(e).context(format!("place {}", real.display()))
    })
}

#[cfg(test)]
mod tests;
