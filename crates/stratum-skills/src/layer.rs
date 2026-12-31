//! The two skill stores a workspace can read, as one list.
//!
//! The **reviewed** store is the one `build` makes from the catalogue and the
//! workspace mounts read-only. The optional **member** store has the same
//! layout and is written by `add` on a running node. Reading both:
//!
//! - a name in both stores is the reviewed skill; the member one is hidden
//!   and the name is reported as a clash;
//! - a skill's [`Origin`] is the store it was read from, whatever its index
//!   entry says, and a member skill is never Tier 0;
//! - a member entry whose name is not a skill name, or that names a
//!   requirement which is not a plain name, is left out and noted: the index
//!   is a file a member can write, and these strings go on to probes and
//!   into reports;
//! - a member index that is missing means no member skills; one that cannot
//!   be read or parsed is noted and otherwise ignored, so a file a member can
//!   write cannot take the reviewed skills out of discovery.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::catalogue::{check_name, Index, IndexEntry, Origin};
use crate::member::plain;
use crate::text::escaped_line;

/// One skill and the store that holds its files.
#[derive(Debug, Clone)]
pub(crate) struct Layer {
    pub(crate) entry: IndexEntry,
    /// The store directory; the skill's files are under `<store>/<name>/`.
    pub(crate) store: PathBuf,
}

/// Both stores read together.
#[derive(Debug, Clone, Default)]
pub(crate) struct Layered {
    /// Reviewed skills in index order, then member skills in index order.
    pub(crate) skills: Vec<Layer>,
    /// Names the member store also has; the reviewed skill is the one listed.
    pub(crate) clashes: Vec<String>,
    /// Anything else about the member store worth telling its owner.
    pub(crate) notes: Vec<String>,
}

impl Layered {
    /// One line per member skill hidden by a reviewed skill of its name, as
    /// every reader words it.
    pub(crate) fn clash_lines(&self) -> Vec<String> {
        self.clashes
            .iter()
            .map(|name| {
                format!("{name}: the member store also has a skill of this name; the reviewed one is used")
            })
            .collect()
    }
}

/// Reads the reviewed store and, when given, the member store over it.
///
/// # Errors
///
/// When the reviewed index cannot be read or parsed. The member store never
/// fails the read.
pub(crate) fn read(reviewed: &Path, member: Option<&Path>) -> Result<Layered> {
    let mut out = Layered::default();
    let mut names = BTreeSet::new();
    for mut entry in Index::read(reviewed)?.skills {
        entry.origin = Origin::Reviewed;
        entry.added = None;
        names.insert(entry.name.clone());
        out.skills.push(Layer {
            entry,
            store: reviewed.to_path_buf(),
        });
    }
    let Some(member) = member else {
        return Ok(out);
    };
    let path = member.join("index.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => {
            out.notes.push(format!(
                "member store ignored: read {}: {e}",
                path.display()
            ));
            return Ok(out);
        }
    };
    let index: Index = match serde_json::from_str(&text) {
        Ok(index) => index,
        Err(e) => {
            out.notes.push(format!(
                "member store ignored: parse {}: {}",
                path.display(),
                escaped_line(&e.to_string())
            ));
            return Ok(out);
        }
    };
    let reviewed_names = names.clone();
    for mut entry in index.skills {
        if let Err(why) = check_name(&entry.name) {
            out.notes.push(format!(
                "member skill {:?} left out: not a valid skill name ({why})",
                entry.name
            ));
            continue;
        }
        if reviewed_names.contains(&entry.name) {
            out.clashes.push(entry.name);
            continue;
        }
        let requirements = [
            &entry.commands,
            &entry.sidecars,
            &entry.mcp,
            &entry.credentials,
        ];
        if requirements.into_iter().flatten().any(|r| !plain(r)) {
            out.notes.push(format!(
                "member skill {} left out: it names a requirement that is not a plain name",
                entry.name
            ));
            continue;
        }
        if !names.insert(entry.name.clone()) {
            out.notes.push(format!(
                "member skill {} is listed twice; the first is used",
                entry.name
            ));
            continue;
        }
        entry.origin = Origin::Member;
        entry.tier0 = false;
        out.skills.push(Layer {
            entry,
            store: member.to_path_buf(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
