//! `stratum-skills project`: on every attach, make each harness see the
//! workspace's agent environment, without touching what the owner
//! configured themselves.
//!
//! # What is projected
//!
//! - **MCP servers**, from the registry (`/etc/stratum/mcp.json`, treated as
//!   the implicit feature `registry`, which has no requirements) and from the
//!   features of the optional profile, into Claude Code (`~/.claude.json`),
//!   Codex (`~/.codex/config.toml`), Antigravity (`agy` reads its servers
//!   from `~/.gemini/config/mcp_config.json`, not from
//!   `~/.gemini/settings.json`),
//!   `OpenCode` (`~/.config/opencode/opencode.json`) and a plain
//!   `~/.mcp.json`, each in that harness's own format. `${VAR}` is resolved
//!   from the environment at projection time, because not every harness
//!   expands it.
//! - **Hooks** for Claude Code in `~/.claude/settings.json` and for Codex in
//!   `~/.codex/hooks.json`, as matcher groups appended after the owner's;
//!   for Antigravity in `~/.gemini/config/hooks.json`, as one named group
//!   per feature beside the owner's groups.
//! - **Settings keys** in each harness's settings file, by dotted path.
//! - **Instruction blocks**, one per feature, in `~/.claude/CLAUDE.md` and
//!   `~/.codex/AGENTS.md`, each between markers that name the feature.
//! - **Skills**: each available Tier 0 skill is linked into every harness's
//!   skill directory as a link into the read-only store. A real directory
//!   with the name of a catalogued skill (a copy made before the store
//!   existed) is moved aside to `<dir>.retired/`, never deleted. A short
//!   managed block in the two instruction files says how to find the rest.
//! - **Member skills**, only when there is a member store and the
//!   profile says `[skills] member = "link"`: each member skill that can work
//!   here is linked the same way, as a link into the member store. They are
//!   never counted with the pinned or approved skills, and the managed block
//!   and the report name them as unreviewed. Otherwise no member skill is
//!   linked, and a link into the member store found in a skill directory is
//!   removed. A member skill with a reviewed skill's name is hidden and
//!   reported, as `serve` does ([`crate::layer`]).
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
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use crate::blocks::{self, edit_md, feature_block, SKILLS_BEGIN, SKILLS_END};
use crate::catalogue::{IndexEntry, Origin};
use crate::check::{read_registry, Server};
use crate::edit::{
    edit_codex, edit_json, hook_group, hook_handler, Desired, Edited, HookEntry, Refusal,
    SettingClaim,
};
use crate::layer::{self, Layered};
use crate::ledger::{Entries, Ledger, Target};
use crate::lock::FileLock;
use crate::member;
use crate::profile::{
    Clash, Harness, MemberSkills, Profile, Requirement, Slot, Verdict, NOTICES_FEATURE,
    REGISTRY_FEATURE,
};
use crate::text::escaped_line;

/// Schema string of the report file.
const REPORT_SCHEMA: &str = "stratum-projection-report/1";

/// Answers whether a requirement is met right now: `Ok`, or why not.
pub(crate) type Reach<'a> = &'a dyn Fn(&Requirement) -> Result<(), String>;

/// Answers whether a skill's commands, sidecars and credentials are all
/// there right now. Asked only about skills that may be linked.
pub(crate) type Usable<'a> = &'a dyn Fn(&IndexEntry) -> bool;

/// Answers whether a hook's program exists and can be run: an absolute path
/// (an executable file there) or a bare name (one on `PATH`). [`runnable`]
/// is the real answer.
pub(crate) type Runnable<'a> = &'a dyn Fn(&str) -> bool;

/// Whether `program`, an absolute path or a bare name, is an executable
/// file, at that path or in a directory on the projector's own `PATH`.
pub(crate) fn runnable(program: &str) -> bool {
    if program.starts_with('/') {
        fs::metadata(program).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    } else {
        crate::check::which(program).is_some()
    }
}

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
    /// The member store layered over it, if one is configured.
    pub(crate) member_store: Option<&'a Path>,
    /// The ledger file.
    pub(crate) ledger: &'a Path,
    /// Where to write the JSON report, if anywhere.
    pub(crate) report: Option<&'a Path>,
}

/// What to project, from where.
pub(crate) struct Inputs<'a> {
    /// Where everything is.
    pub(crate) paths: &'a Paths<'a>,
    /// Whether a skill can work here now.
    pub(crate) usable: Usable<'a>,
    /// Whether a requirement is met now.
    pub(crate) reach: Reach<'a>,
    /// Whether a hook's program exists.
    pub(crate) runnable: Runnable<'a>,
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
    /// owner is omitted, a member skill hidden by a reviewed one, …).
    pub(crate) notes: Vec<String>,
    /// What was done with member skills; present when there is a member
    /// store ([`member::present`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) member_skills: Option<MemberSkillsReport>,
    /// Essential features left out, each with why. Agents in the workspace
    /// are told too, in the notices block.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) warnings: Vec<String>,
    /// MCP tools named in the member's own instruction files whose server
    /// nothing on this node provides.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) stale_tools: Vec<StaleTools>,
    /// Hooks, the owner's and the projector's, in any harness's hook file,
    /// whose program does not exist: each fails every time it fires.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) dead_hooks: Vec<DeadHook>,
}

/// A hook whose program is not there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct DeadHook {
    /// The hook file, relative to the harness home.
    pub(crate) file: String,
    /// The event it fires on.
    pub(crate) event: String,
    /// The command as written.
    pub(crate) command: String,
}

/// Tools of one absent MCP server, named in one instruction file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct StaleTools {
    /// The file, relative to the harness home.
    pub(crate) file: String,
    /// The server name as written (`claude-flow` in `mcp__claude-flow__x`).
    pub(crate) server: String,
    /// The tool names written after it, sorted, without duplicates.
    pub(crate) tools: Vec<String>,
}

/// The member store's skills in one run. Every name here is a skill made on
/// the node and reviewed by nobody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct MemberSkillsReport {
    /// What the profile asked for (`search` without a profile).
    pub(crate) mode: MemberSkills,
    /// Linked into the harness skill directories.
    pub(crate) linked: Vec<String>,
    /// Asked for and not linked, because they cannot work here.
    pub(crate) unavailable: Vec<String>,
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
        let mut lines: Vec<String> = self
            .report
            .warnings
            .iter()
            .map(|w| format!("warning: {w}"))
            .collect();
        for t in &self.report.stale_tools {
            lines.push(format!(
                "warning: {} names tools of MCP server `{}`, which nothing on this node provides: {}",
                t.file,
                t.server,
                t.tools.join(", ")
            ));
        }
        for d in &self.report.dead_hooks {
            lines.push(format!(
                "warning: {} has a {} hook whose program does not exist: {}",
                d.file, d.event, d.command
            ));
        }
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
        // They quote the profile, the member's own settings and the member
        // store's index.
        lines.iter().map(|line| escaped_line(line)).collect()
    }
}

/// What the plan wants everywhere, before any file is touched.
struct Plan {
    report: Report,
    /// Essential features left out, with why, for the notices block.
    missing: Vec<(String, String)>,
    servers: BTreeSet<String>,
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
    missing: &mut Vec<(String, String)>,
) -> BTreeSet<String> {
    let mut applied = BTreeSet::from([REGISTRY_FEATURE.to_owned()]);
    let start = out.len();
    for (name, by) in profile.map(|p| &p.replaced).into_iter().flatten() {
        out.push(FeatureReport {
            name: name.clone(),
            status: Status::Omitted,
            reasons: vec![format!("replaced by `{by}`")],
            env_missing: Vec::new(),
        });
    }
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
            if f.essential {
                missing.push((f.name.clone(), reasons.join("; ")));
            }
            Status::Omitted
        };
        out.push(FeatureReport {
            name: f.name.clone(),
            status,
            reasons,
            env_missing,
        });
    }
    // Replaced features among the rest, in name order like the others.
    out[start..].sort_by(|a, b| a.name.cmp(&b.name));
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
        member_skills: None,
        warnings: Vec::new(),
        stale_tools: Vec::new(),
        dead_hooks: Vec::new(),
    };
    let mut missing = Vec::new();
    let applied = judge_features(profile, reach, &mut report.features, &mut missing);
    report.warnings = missing
        .iter()
        .map(|(name, why)| format!("essential feature `{name}` omitted: {why}"))
        .collect();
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
            if let Some(id) = crate::profile::pod_server(name) {
                if let Err(reason) = reach(&Requirement::Capability(id.to_owned())) {
                    report.notes.push(format!("omitted {name}: {reason}"));
                    continue;
                }
            }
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
                let Some(target) = Target::hooks_of(h.harness) else {
                    continue;
                };
                let group = if h.harness == Harness::Antigravity {
                    hook_handler(&h.command, h.timeout)
                } else {
                    hook_group(h.matcher.as_deref(), &h.command, h.timeout)
                };
                if let Some(d) = desired.get_mut(&target) {
                    d.hooks.push(HookEntry {
                        feature: f.name.clone(),
                        event: h.event.clone(),
                        group,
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
    finish_plan(report, missing, &servers, desired)
}

fn finish_plan(
    report: Report,
    missing: Vec<(String, String)>,
    servers: &BTreeMap<String, (String, Server)>,
    mut desired: BTreeMap<Target, Desired>,
) -> Plan {
    for (target, d) in &mut desired {
        if target.has_servers() {
            d.servers.clone_from(servers);
        }
    }
    Plan {
        report,
        missing,
        servers: servers.keys().cloned().collect(),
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
    let _lock = run_lock(inputs.paths.ledger)?;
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
    let layered = layer::read(inputs.paths.store, inputs.paths.member_store)?;
    let mode = profile
        .as_ref()
        .map_or(MemberSkills::Search, |p| p.member_skills);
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
        servers: plan.servers.len(),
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

    check_what_was_written(inputs, &mut plan, &mut out.report);

    link_skills(inputs, &layered, mode, &plan, &mut out)?;
    out.report.notes.extend(
        layered
            .clash_lines()
            .into_iter()
            .chain(layered.notes.iter().cloned())
            .map(|line| format!("member store: {line}")),
    );
    if mode == MemberSkills::Link && inputs.paths.member_store.is_none() {
        out.report
            .notes
            .push("the profile links member skills, but no member store is configured".to_owned());
    }

    let skills_block = skills_block(&layered, &out);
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

/// The managed block for the two instruction files: what is pinned, how to
/// find the rest and, where there is a member store, that its skills are
/// nobody's reviewed work. Member skills are never in the pinned or approved
/// counts.
fn skills_block(layered: &Layered, out: &Outcome) -> String {
    let reviewed = layered
        .skills
        .iter()
        .filter(|l| l.entry.origin == Origin::Reviewed)
        .count();
    let mut block = format!(
        "{SKILLS_BEGIN}\n## Skills in this workspace\n\n\
         {} skills are pinned here ({}). {} more are approved for this node: \
         find them with the `skills_search` tool and load one with `skills_load` before \
         following it. `skills_list` shows which work in this workspace and why others do not.\n",
        out.linked.len(),
        out.linked.join(", "),
        reviewed.saturating_sub(out.linked.len()),
    );
    match &out.report.member_skills {
        None => {}
        Some(member) if member.linked.is_empty() => block.push_str(
            "Skills made on this node, which its administrator has not reviewed, are found \
             by the same search and are marked `origin: member`.\n",
        ),
        Some(member) => {
            let _ = writeln!(
                block,
                "Also linked here, made on this node and not reviewed by its administrator: {}. \
                 Check what such a skill asks for before you follow it. Other member-made skills \
                 are found by the same search and are marked `origin: member`.",
                member.linked.join(", ")
            );
        }
    }
    let _ = writeln!(block, "{SKILLS_END}");
    block
}

/// Checks the harness files as this run left them, and tells agents what is
/// wrong in a notices block for the instruction files still to be written:
/// MCP tools named in the member's instructions that nothing provides, and
/// hooks whose program is missing.
fn check_what_was_written(inputs: &Inputs<'_>, plan: &mut Plan, report: &mut Report) {
    // The harness configs now hold this run's servers and the owner's, so a
    // tool named in an instruction file can be checked against both.
    let known = known_servers(inputs.paths.home, &plan.servers);
    report.stale_tools = stale_tools(inputs.paths.home, &known);
    // The hook files are written too: every hook in them, the owner's and
    // ours, is checked for a program that is there.
    report.dead_hooks = dead_hooks(inputs.paths.home, inputs.runnable);
    if let Some(block) = notices_block(&plan.missing, &report.stale_tools, &report.dead_hooks) {
        for target in [Target::ClaudeMd, Target::CodexMd] {
            if let Some(d) = plan.desired.get_mut(&target) {
                d.blocks.insert(NOTICES_FEATURE.to_owned(), block.clone());
            }
        }
    }
}

/// The instruction files a member may write that agents read, relative to
/// the harness home.
const INSTRUCTION_FILES: [&str; 3] = [".claude/CLAUDE.md", ".codex/AGENTS.md", ".gemini/GEMINI.md"];

/// Server names a harness provides itself, never from a config file:
/// Claude Code's IDE bridge.
const HARNESS_SERVERS: [&str; 1] = ["ide"];

/// Prefixes of server names a harness provides itself: claude.ai
/// connectors and plugin servers.
const HARNESS_SERVER_PREFIXES: [&str; 2] = ["claude_ai_", "plugin_"];

/// A server name as Claude Code writes it in a tool name, for comparison:
/// lower case, with `-` and `_` the same.
fn server_key(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

/// Every MCP server some harness here can reach: this run's, and any the
/// owner configured in a harness's own file.
fn known_servers(home: &Path, projected: &BTreeSet<String>) -> BTreeSet<String> {
    let mut known: BTreeSet<String> = projected.iter().map(|n| server_key(n)).collect();
    let json_tables = [
        (".claude.json", "mcpServers"),
        (".mcp.json", "mcpServers"),
        (".gemini/config/mcp_config.json", "mcpServers"),
        (".gemini/settings.json", "mcpServers"),
        (".config/opencode/opencode.json", "mcp"),
    ];
    for (rel, table) in json_tables {
        if let Some(Value::Object(map)) = fs::read_to_string(home.join(rel))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get(table).cloned())
        {
            known.extend(map.keys().map(|n| server_key(n)));
        }
    }
    if let Some(toml::Value::Table(map)) = fs::read_to_string(home.join(".codex/config.toml"))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| t.get("mcp_servers").cloned())
    {
        known.extend(map.keys().map(|n| server_key(n)));
    }
    known
}

/// The text of an instruction file with every block the projector manages
/// taken out, so its own notices are never read back as the owner's text.
fn without_managed_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!-- stratum:") {
        let Some(begin_end) = rest[start..].find("-->").map(|i| start + i + 3) else {
            break;
        };
        let marker = &rest[start..begin_end];
        out.push_str(&rest[..start]);
        if let Some(name) = marker
            .strip_suffix(":begin -->")
            .and_then(|m| m.strip_prefix("<!-- "))
        {
            let end_marker = format!("<!-- {name}:end -->");
            // An unclosed begin marker is no block (blocks::find does not
            // match it either): only the marker is dropped, so the owner's
            // text after it is still checked.
            rest = match rest[begin_end..].find(&end_marker) {
                Some(i) => &rest[begin_end + i + end_marker.len()..],
                None => &rest[begin_end..],
            };
        } else {
            rest = &rest[begin_end..];
        }
    }
    out.push_str(rest);
    out
}

/// Every `mcp__<server>__<tool>` in `text`, as (server, tool). A tool part
/// may be empty or `*` (`mcp__claude-flow__*`).
fn tool_references(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("mcp__") {
        let after = &rest[at + "mcp__".len()..];
        let run: &str = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '*'))
            .map_or(after, |end| &after[..end]);
        if let Some((server, tool)) = run.split_once("__") {
            if !server.is_empty() && !server.contains('*') {
                found.push((server.to_owned(), tool.to_owned()));
            }
        }
        let step = if run.is_empty() {
            after.chars().next().map_or(0, char::len_utf8)
        } else {
            run.len()
        };
        rest = &after[step..];
    }
    found
}

/// Tools named in the member's instruction files whose server is not
/// `known` and is not one a harness provides itself.
fn stale_tools(home: &Path, known: &BTreeSet<String>) -> Vec<StaleTools> {
    let mut stale = Vec::new();
    for rel in INSTRUCTION_FILES {
        let Ok(text) = fs::read_to_string(home.join(rel)) else {
            continue;
        };
        let mut by_server: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (server, tool) in tool_references(&without_managed_blocks(&text)) {
            let key = server_key(&server);
            if known.contains(&key)
                || HARNESS_SERVERS.contains(&key.as_str())
                || HARNESS_SERVER_PREFIXES.iter().any(|p| key.starts_with(p))
            {
                continue;
            }
            let tools = by_server.entry(server).or_default();
            if !tool.is_empty() {
                tools.insert(tool);
            }
        }
        for (server, tools) in by_server {
            stale.push(StaleTools {
                file: format!("~/{rel}"),
                server,
                tools: tools.into_iter().collect(),
            });
        }
    }
    stale.sort();
    stale
}

/// The block that tells agents what this workspace lacks, or `None` when
/// it lacks nothing the projector knows of.
fn notices_block(
    missing: &[(String, String)],
    stale: &[StaleTools],
    dead: &[DeadHook],
) -> Option<String> {
    if missing.is_empty() && stale.is_empty() && dead.is_empty() {
        return None;
    }
    let mut texts = vec!["## Missing in this workspace

Written by the projector at attach; it changes when the workspace does."
        .to_owned()];
    for (name, why) in missing {
        texts.push(format!(
            "- `{name}` is not available in this session ({why}). Its tools, hooks and instructions are absent: say so when a task needs it, and do not work around it."
        ));
    }
    for t in stale {
        texts.push(format!(
            "- {} names tools of an MCP server `{}` that does not exist on this node{}. Do not try to call them; use the tools this workspace lists.",
            t.file,
            t.server,
            if t.tools.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = t
                    .tools
                    .iter()
                    .map(|tool| format!("`mcp__{}__{tool}`", t.server))
                    .collect();
                format!(" ({})", names.join(", "))
            }
        ));
    }
    for d in dead {
        texts.push(format!(
            "- {} has a `{}` hook that runs `{}`, whose program does not exist on this node, so it fails every time it fires. It is not the projector's to change: mention it if the member asks about hooks or memory.",
            d.file, d.event, d.command
        ));
    }
    let parts: Vec<&str> = texts.iter().map(String::as_str).collect();
    Some(feature_block(NOTICES_FEATURE, &parts))
}

/// Every hook command in one harness's hook file, as (event, command):
/// Claude Code's and Codex's matcher groups (`hooks.<event>[].hooks[]`), or
/// Antigravity's named groups (`<group>.<event>[]`).
fn hook_commands(target: Target, root: &Value) -> Vec<(String, String)> {
    let command = |h: &Value| h.get("command").and_then(Value::as_str).map(str::to_owned);
    let mut found = Vec::new();
    let events_of = |events: &Value, found: &mut Vec<(String, String)>, nested: bool| {
        for (event, list) in events.as_object().into_iter().flatten() {
            for item in list.as_array().into_iter().flatten() {
                if nested {
                    for h in item
                        .get("hooks")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        found.extend(command(h).map(|c| (event.clone(), c)));
                    }
                } else {
                    found.extend(command(item).map(|c| (event.clone(), c)));
                }
            }
        }
    };
    if target == Target::AntigravityHooks {
        for group in root.as_object().into_iter().flatten().map(|(_, g)| g) {
            events_of(group, &mut found, false);
        }
    } else if let Some(events) = root.get("hooks") {
        events_of(events, &mut found, true);
    }
    found
}

/// Shell builtins a hook may start with: never a missing program.
const SHELL_BUILTINS: [&str; 16] = [
    ":", ".", "[", "cd", "echo", "eval", "exec", "exit", "export", "false", "printf", "read",
    "set", "source", "test", "true",
];

/// The program a hook command runs, if it can be told without running a
/// shell: leading `NAME=value` assignments, and an `env` with its options
/// and assignments, are skipped; `~/` is the home. `None` when it cannot be
/// told (a variable, a substitution, a subshell, a relative path, which
/// depends on the directory the harness runs it in, or `env -S`).
fn hook_program(command: &str, home: &Path) -> Option<String> {
    let words = shell_words(command)?;
    let is_assignment = |w: &str| {
        w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty()
                && name.chars().enumerate().all(|(i, c)| {
                    c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
        })
    };
    let mut rest = words
        .iter()
        .map(String::as_str)
        .skip_while(|w| is_assignment(w));
    let mut first = rest.next()?;
    if first == "env" || first.ends_with("/env") {
        loop {
            first = rest.next()?;
            match first {
                "-S" | "--split-string" => return None,
                "-u" | "--unset" | "-C" | "--chdir" => {
                    rest.next()?;
                }
                w if w.starts_with('-') || is_assignment(w) => {}
                _ => break,
            }
        }
    }
    if first.contains(['$', '`', '(', ')', '{', '}', '*', '?']) {
        return None;
    }
    if let Some(under_home) = first.strip_prefix("~/") {
        return Some(home.join(under_home).to_string_lossy().into_owned());
    }
    if first.starts_with('/') || !first.contains('/') {
        return Some(first.to_owned());
    }
    None
}

/// Splits a command into words as a POSIX shell would for quoting (single
/// and double quotes, backslash), stopping at the first `;`, `|`, `&` or
/// newline outside quotes: only the first command matters. `None` when a
/// quote is not closed.
fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        q => word.push(q),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => word.push(chars.next()?),
                        q => word.push(q),
                    }
                }
            }
            '\\' => {
                in_word = true;
                word.push(chars.next()?);
            }
            ';' | '|' | '&' | '\n' => break,
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// Hooks in Claude Code's, Codex's and Antigravity's hook files whose
/// program is missing. A file that is absent or not JSON is skipped (an
/// unreadable owner file is reported where it is edited).
fn dead_hooks(home: &Path, runnable: Runnable<'_>) -> Vec<DeadHook> {
    let mut dead = Vec::new();
    for target in [
        Target::ClaudeSettings,
        Target::CodexHooks,
        Target::AntigravityHooks,
    ] {
        let Some(root) = fs::read_to_string(home.join(target.rel()))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            continue;
        };
        for (event, command) in hook_commands(target, &root) {
            let Some(program) = hook_program(&command, home) else {
                continue;
            };
            if SHELL_BUILTINS.contains(&program.as_str()) || runnable(&program) {
                continue;
            }
            dead.push(DeadHook {
                file: format!("~/{}", target.rel()),
                event,
                command,
            });
        }
    }
    dead.sort();
    dead.dedup();
    dead
}

/// Takes the run lock: an exclusive `flock` on `<ledger>.lock`, beside the
/// ledger, held for a whole run. Two attaches that start together would
/// otherwise both read the same ledger, and the second would take what the
/// first wrote for the owner's. The second run waits and then starts from the
/// first's result.
fn run_lock(ledger: &Path) -> Result<FileLock> {
    let mut name = ledger.as_os_str().to_owned();
    name.push(".lock");
    FileLock::take(&PathBuf::from(name))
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
    if target.profile_only() && !desired.has_profile_content() && old.is_empty() {
        return Ok(Vec::new());
    }
    // Antigravity's settings carry no servers now: with no settings key to
    // write and no server of ours left to remove, the file is not touched
    // (and not created).
    if target == Target::GeminiSettings && desired.settings.is_empty() && old.is_empty() {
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
    if target == Target::GeminiSettings && !existed && desired.settings.is_empty() {
        // The owner removed the file and there is nothing to put in it: drop
        // the stale server record instead of recreating it as `{}`.
        ledger.set(target, Entries::default());
        saver.save(ledger)?;
        return Ok(Vec::new());
    }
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
    if target.profile_only() {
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

/// The harness skill directories, under the home.
const SKILL_DIRS: [&str; 4] = [
    ".claude/skills",
    ".codex/skills",
    ".gemini/skills",
    ".config/opencode/skill",
];

/// Links each available Tier 0 skill into every harness's skill directory,
/// and, under [`MemberSkills::Link`], each member skill that can work here.
///
/// A link in a skill directory that points into either store is this
/// function's own: it is removed unless it is one of the links wanted now.
/// Anything else there is the owner's and stays, except a real directory with
/// a reviewed skill's name, which is moved aside.
fn link_skills(
    inputs: &Inputs<'_>,
    layered: &Layered,
    mode: MemberSkills,
    plan: &Plan,
    out: &mut Outcome,
) -> Result<()> {
    let store = inputs.paths.store;
    let member_store = inputs.paths.member_store;
    let of = |origin: Origin| {
        layered
            .skills
            .iter()
            .map(|l| &l.entry)
            .filter(move |e| e.origin == origin)
    };
    let usable = |skill: &IndexEntry| {
        (inputs.usable)(skill)
            && skill.mcp.iter().all(|m| {
                !m.starts_with("app:") && plan.servers.contains(crate::profile::dependency(m).0)
            })
    };
    let catalogued: Vec<&str> = of(Origin::Reviewed).map(|s| s.name.as_str()).collect();
    for s in of(Origin::Reviewed).filter(|s| s.tier0) {
        if usable(s) {
            out.linked.push(s.name.clone());
        } else {
            out.unavailable_tier0.push(s.name.clone());
        }
    }
    let mut member = member_store
        .filter(|m| member::present(m))
        .map(|_| MemberSkillsReport {
            mode,
            linked: Vec::new(),
            unavailable: Vec::new(),
        });
    if let (Some(report), MemberSkills::Link) = (&mut member, mode) {
        for s in of(Origin::Member) {
            if usable(s) {
                report.linked.push(s.name.clone());
            } else {
                report.unavailable.push(s.name.clone());
            }
        }
    }
    let pinned = &out.linked;
    let member_linked: &[String] = member.as_ref().map_or(&[], |m| &m.linked);
    let mut notes = Vec::new();
    for rel in SKILL_DIRS {
        let dir = inputs.paths.home.join(rel);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        for entry in fs::read_dir(&dir)?.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let meta = path.symlink_metadata()?;
            if meta.file_type().is_symlink() {
                let target = fs::read_link(&path).unwrap_or_default();
                let stale = if target.starts_with(store) {
                    !pinned.contains(&name)
                } else {
                    member_store.is_some_and(|m| target.starts_with(m))
                        && !member_linked.contains(&name)
                };
                if stale {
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
        for name in pinned {
            let link = dir.join(name);
            if link.symlink_metadata().is_err() {
                symlink(store.join(name), &link)
                    .with_context(|| format!("link {}", link.display()))?;
            }
        }
        for (name, from) in member_linked
            .iter()
            .filter_map(|name| Some((name, member_store?.join(name))))
        {
            let link = dir.join(name);
            if link.symlink_metadata().is_err() {
                symlink(&from, &link).with_context(|| format!("link {}", link.display()))?;
            } else if fs::read_link(&link).ok().as_ref() != Some(&from) {
                notes.push(format!(
                    "member skill {name} not linked in {rel}: the owner already has something of that name there"
                ));
            }
        }
    }
    out.report.notes.extend(notes);
    out.report.member_skills = member;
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
/// persistent auth directory), atomically. An error names the place a link
/// leads to, which the member chose.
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
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("create {}", escaped_line(&tmp.to_string_lossy())))
            }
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
        return Err(e).with_context(|| format!("write {}", escaped_line(&tmp.to_string_lossy())));
    }
    fs::rename(&tmp, &real).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        anyhow::Error::new(e).context(format!("place {}", escaped_line(&real.to_string_lossy())))
    })
}

#[cfg(test)]
mod tests;
