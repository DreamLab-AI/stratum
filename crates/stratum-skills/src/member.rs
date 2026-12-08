//! `stratum-skills add` and `remove`: the member store, written on a running
//! node.
//!
//! The member store has the reviewed store's layout (`sha256/<hex>/` trees, a
//! link per name, `index.json`) and no `egress-allowlist.txt`: a skill nobody
//! reviewed never widens what the workspace may reach. `add` takes one skill
//! directory through the same reading, rewriting and addressing as `build`
//! ([`crate::build::stage`]), under [`Intake::Member`], which refuses a link
//! that leaves the directory and a file over the build's size limit.
//!
//! **Requirements.** `build` does not derive requirements; it copies them
//! from the reviewed catalogue. `add` has no catalogue, so for each of
//! `requires_tools`, `requires_sidecars`, `requires_mcp` and
//! `requires_credentials` it takes the list stated in the `SKILL.md` front
//! matter (the form the store itself writes: `["a", "b"]`) and, where a key
//! is absent, the candidates `audit` finds (commands, MCP servers, credential
//! variables; it cannot find sidecars). The audit matches patterns and can
//! over-report, which makes a skill unavailable until the author states the
//! list, never available when it should not be.
//!
//! Every change is made under an exclusive `flock` on `<member>/.lock`, the
//! tree and the index are each put in place by a rename, and the order is
//! tree, link, index (the reverse on removal), so a reader that follows the
//! index always finds the files.

use std::fs;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};

use crate::audit;
use crate::build::{self, Intake};
use crate::catalogue::{check_name, Action, Entry, Index, IndexEntry};
use crate::lock::FileLock;

/// The class recorded for a skill added on a running node.
const MEMBER_CLASS: &str = "member";
/// The lock file inside the member store. No skill can take the name: a
/// skill name does not start with a dot.
const LOCK_FILE: &str = ".lock";
/// Longest single requirement (a command, sidecar, server or variable name).
const MAX_REQUIREMENT_BYTES: usize = 64;

/// The reviewed store and the member store layered over it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stores<'a> {
    /// Read to rule out a name clash; never written.
    pub(crate) reviewed: &'a Path,
    /// Written; created if absent.
    pub(crate) member: &'a Path,
}

/// What `add` did. Each digest is lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Added {
    /// The name was free.
    New { digest: String },
    /// The same content under the same name was already there; nothing was
    /// written, and the first `added` time stands.
    Unchanged { digest: String },
    /// The name held other content, which is gone.
    Replaced { digest: String, previous: String },
}

/// Adds the skill in `dir` to the member store, named `name` or, without
/// one, after the directory. `now` is recorded as when it was added.
///
/// # Errors
///
/// Refuses, writing nothing, when: the name is not a valid skill name; the
/// reviewed store has a skill of that name, or cannot be read; `dir` has no
/// `SKILL.md`; a link in it points outside it; a file in it is over
/// [`build::MAX_FILE_BYTES`]; a stated requirement list cannot be read; or
/// `dir` cannot be walked. Also fails when the member store cannot be
/// written or its index is not valid.
pub(crate) fn add(stores: &Stores<'_>, dir: &Path, name: Option<&str>, now: &str) -> Result<Added> {
    let dir = fs::canonicalize(dir).with_context(|| format!("resolve {}", dir.display()))?;
    let name = match name {
        Some(name) => name.to_owned(),
        None => dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    check_name(&name).map_err(|why| anyhow!("{name:?}: not a valid skill name ({why})"))?;
    let reviewed = Index::read(stores.reviewed)
        .context("the reviewed store must be readable to rule out a name clash")?;
    if reviewed.skills.iter().any(|s| s.name == name) {
        bail!("{name}: the reviewed store has a skill of this name, and a member skill cannot replace it");
    }
    if !dir.join("SKILL.md").is_file() {
        bail!("{name}: no SKILL.md under {}", dir.display());
    }
    let entry = requirements(&dir, &name)?;
    let reviewed_names: Vec<&str> = reviewed.skills.iter().map(|s| s.name.as_str()).collect();
    let staged = build::stage(&dir, &entry, &reviewed_names, Intake::Member)?;

    let _lock = FileLock::take(&stores.member.join(LOCK_FILE))?;
    fs::create_dir_all(stores.member.join("sha256"))
        .with_context(|| format!("create {}", stores.member.display()))?;
    let mut skills = read_index(stores.member)?;
    let mut fresh = build::index_entry(&entry, &staged, Intake::Member);
    fresh.added = Some(now.to_owned());
    let at = skills.iter().position(|s| s.name == name);
    let previous = at.map(|i| skills[i].clone());
    if let Some(old) = &previous {
        fresh.added.clone_from(&old.added);
        if *old == fresh && stores.member.join(&name).join("SKILL.md").is_file() {
            return Ok(Added::Unchanged {
                digest: staged.digest,
            });
        }
        if old.digest != fresh.digest || fresh.added.is_none() {
            fresh.added = Some(now.to_owned());
        }
    }
    build::place(stores.member, &name, &staged)?;
    match at {
        Some(i) => skills[i] = fresh,
        None => skills.push(fresh),
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    let digest = staged.digest;
    match previous {
        None => {
            build::write_index(stores.member, skills)?;
            Ok(Added::New { digest })
        }
        Some(old) => {
            let orphan = orphaned(&old, &skills);
            build::write_index(stores.member, skills)?;
            if let Some(hex) = &orphan {
                build::remove_tree(stores.member, hex)?;
            }
            Ok(Added::Replaced {
                digest,
                previous: old.digest,
            })
        }
    }
}

/// Removes the skill `name` from the member store: its index entry, its
/// link, and its tree when no other entry uses it.
///
/// # Errors
///
/// When `name` is not a valid skill name, the member store has no skill of
/// that name, or the store cannot be written.
pub(crate) fn remove(member: &Path, name: &str) -> Result<()> {
    check_name(name).map_err(|why| anyhow!("{name:?}: not a valid skill name ({why})"))?;
    if !member.join("index.json").is_file() {
        bail!(
            "no member skill named {name}: there is no member store at {}",
            member.display()
        );
    }
    let _lock = FileLock::take(&member.join(LOCK_FILE))?;
    let mut skills = read_index(member)?;
    let Some(at) = skills.iter().position(|s| s.name == name) else {
        bail!("no member skill named {name} in {}", member.display());
    };
    let old = skills.remove(at);
    let orphan = orphaned(&old, &skills);
    build::write_index(member, skills)?;
    let link = member.join(name);
    if link.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        fs::remove_file(&link).with_context(|| format!("remove {}", link.display()))?;
    }
    if let Some(hex) = &orphan {
        build::remove_tree(member, hex)?;
    }
    Ok(())
}

/// The member store's skills; none when it has no index yet.
fn read_index(member: &Path) -> Result<Vec<IndexEntry>> {
    if !member.join("index.json").exists() {
        return Ok(Vec::new());
    }
    Ok(Index::read(member)
        .context("the member store's index is not valid; repair or delete it")?
        .skills)
}

/// The tree of `old` (as hex), if no entry in `kept` still uses it. A digest
/// that is not 64 hex digits is never returned: the index is a file a member
/// can write, and its digest becomes a path to delete.
fn orphaned(old: &IndexEntry, kept: &[IndexEntry]) -> Option<String> {
    let hex = old.digest.strip_prefix("sha256:")?;
    let plain = hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (plain && !kept.iter().any(|s| s.digest == old.digest)).then(|| hex.to_owned())
}

/// The catalogue entry `build` would have been given for this skill: stated
/// requirements where the front matter has them, the audit's candidates
/// where it does not.
fn requirements(dir: &Path, name: &str) -> Result<Entry> {
    let found = audit::audit_skill(dir)?;
    let text = fs::read_to_string(dir.join("SKILL.md"))
        .with_context(|| format!("read {}", dir.join("SKILL.md").display()))?;
    let front = audit::frontmatter(&text);
    let pick = |key: &str, derived: Vec<String>| -> Result<Vec<String>> {
        match front.get(key) {
            Some(value) => stated(name, key, value),
            None => Ok(derived.into_iter().filter(|r| plain(r)).collect()),
        }
    };
    Ok(Entry {
        name: name.to_owned(),
        action: Action::Keep,
        merge_into: String::new(),
        class: MEMBER_CLASS.to_owned(),
        tier0: false,
        commands: pick("requires_tools", found.commands.into_iter().collect())?,
        sidecars: pick("requires_sidecars", Vec::new())?,
        mcp: pick("requires_mcp", found.mcp_servers.into_iter().collect())?,
        credentials: pick(
            "requires_credentials",
            found.credential_vars.into_iter().collect(),
        )?,
        egress_hosts: found
            .public_hosts
            .into_iter()
            .filter(|h| plain(h))
            .collect(),
        rewrites: Vec::new(),
    })
}

/// A stated requirement list: `["a", "b"]`, sorted, without repeats.
fn stated(name: &str, key: &str, value: &str) -> Result<Vec<String>> {
    let mut list: Vec<String> = serde_json::from_str(value).map_err(|_| {
        anyhow!("{name}: {key} must be a list such as [\"a\", \"b\"] on one line, found {value:?}")
    })?;
    if let Some(bad) = list.iter().find(|r| !plain(r)) {
        bail!("{name}: {key} names {bad:?}, which is not a plain name");
    }
    list.sort();
    list.dedup();
    Ok(list)
}

/// Whether a requirement is a plain name: it is written into the stored
/// front matter and shown in tool results, so no quotes, spaces or newlines.
fn plain(requirement: &str) -> bool {
    !requirement.is_empty()
        && requirement.len() <= MAX_REQUIREMENT_BYTES
        && requirement
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

#[cfg(test)]
mod tests;
