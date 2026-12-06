//! `stratum-skills build`: make the content-addressed skill store from a
//! source directory and the reviewed catalogue.
//!
//! Layout of the store (mounted read-only at `/run/skills` in a workspace):
//!
//! ```text
//! sha256/<hex>/        one skill's tree, files 0444 (0555 if executable)
//! <name> -> sha256/<hex>   a relative link per carried skill
//! index.json           name, digest, requirements, description
//! egress-allowlist.txt the public hosts the carried skills need, for the
//!                      egress proxy's `--allowlist-file`
//! ```
//!
//! Each carried skill is copied without dotfiles or `.git`, its text is
//! rewritten for Stratum (memory tools, skill paths), its requirements are
//! recorded in the `SKILL.md` front matter, and an adapted skill gains a
//! short "Running in Stratum" section. The digest is SHA-256 over the
//! rewritten tree (sorted paths, each with its mode and length), so the same
//! input always gives the same address and an edited skill never shadows an
//! approved one.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use regex::Regex;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::catalogue::{Action, Entry, Index, IndexEntry};

/// Where the store is mounted inside a workspace.
pub(crate) const STORE_MOUNT: &str = "/run/skills";
/// Largest file copied; anything bigger is a data blob a skill should fetch.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// What one build did.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) carried: Vec<(String, String, usize)>,
    pub(crate) skipped: Vec<(String, &'static str)>,
}

/// Builds the store at `out` from `source` and `entries`.
///
/// # Errors
///
/// When a carried skill is missing from `source`, a file cannot be read, or
/// the store cannot be written.
pub(crate) fn build(source: &Path, entries: &[Entry], out: &Path) -> Result<Report> {
    fs::create_dir_all(out.join("sha256")).with_context(|| format!("create {}", out.display()))?;
    let carried_names: Vec<&str> = entries
        .iter()
        .filter(|e| e.action.carried())
        .map(|e| e.name.as_str())
        .collect();
    let mut report = Report::default();
    let mut index = Vec::new();
    for entry in entries {
        if !entry.action.carried() {
            report.skipped.push((
                entry.name.clone(),
                if entry.action == Action::Merge {
                    "merged"
                } else {
                    "dropped"
                },
            ));
            continue;
        }
        let dir = source.join(&entry.name);
        if !dir.join("SKILL.md").is_file() {
            bail!("{}: no SKILL.md under {}", entry.name, dir.display());
        }
        let (files, rewrites) = read_skill(&dir, entry, &carried_names)?;
        let digest = tree_digest(&files);
        let target = out.join("sha256").join(&digest);
        if !target.exists() {
            write_tree(&target, &files)?;
        }
        let link = out.join(&entry.name);
        if link.symlink_metadata().is_ok() {
            fs::remove_file(&link).with_context(|| format!("replace {}", link.display()))?;
        }
        symlink(Path::new("sha256").join(&digest), &link)
            .with_context(|| format!("link {}", link.display()))?;
        let skill_md = &files["SKILL.md"].0;
        index.push(IndexEntry {
            name: entry.name.clone(),
            digest: format!("sha256:{digest}"),
            provenance: format!("node:{}", entry.name),
            class: entry.class.clone(),
            tier0: entry.tier0,
            description: description(&String::from_utf8_lossy(skill_md)),
            commands: entry.commands.clone(),
            sidecars: entry.sidecars.clone(),
            mcp: entry.mcp.clone(),
            credentials: entry.credentials.clone(),
            egress_hosts: entry.egress_hosts.clone(),
            skill_md_bytes: u64::try_from(skill_md.len()).unwrap_or(u64::MAX),
        });
        report.carried.push((entry.name.clone(), digest, rewrites));
    }
    let hosts: std::collections::BTreeSet<&str> = index
        .iter()
        .flat_map(|e| e.egress_hosts.iter().map(String::as_str))
        .collect();
    let mut allow = String::from(
        "# Public hosts the carried skills need (stratum-skills build); for\n\
         # stratum-egress-proxy --allowlist-file, on top of its defaults.\n",
    );
    for h in hosts {
        allow.push_str(h);
        allow.push('\n');
    }
    fs::write(out.join("egress-allowlist.txt"), allow)?;
    let json = serde_json::to_string_pretty(&Index {
        version: 1,
        skills: index,
    })?;
    let tmp = out.join(".index.json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(&tmp, out.join("index.json"))?;
    Ok(report)
}

type Files = BTreeMap<String, (Vec<u8>, u32)>;

/// The skill's files after rewriting, keyed by relative path, with modes.
fn read_skill(dir: &Path, entry: &Entry, carried: &[&str]) -> Result<(Files, usize)> {
    let mut files = Files::new();
    let mut rewrites = 0usize;
    for item in WalkDir::new(dir).follow_links(true).sort_by_file_name() {
        let item = item.with_context(|| format!("walk {}", dir.display()))?;
        let rel = item.path().strip_prefix(dir).unwrap_or(item.path());
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel_s = rel.to_string_lossy().into_owned();
        if rel.components().any(|c| {
            let c = c.as_os_str().to_string_lossy();
            c.starts_with('.') || c == "__pycache__"
        }) || !item.file_type().is_file()
        {
            continue;
        }
        let meta = item.metadata()?;
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let mut bytes =
            fs::read(item.path()).with_context(|| format!("read {}", item.path().display()))?;
        let exec = meta.permissions().mode() & 0o111 != 0;
        if is_text(&rel_s) {
            if let Ok(text) = String::from_utf8(bytes.clone()) {
                let (new, n) = rewrite(&text, carried);
                rewrites += n;
                bytes = new.into_bytes();
            }
        }
        files.insert(rel_s, (bytes, if exec { 0o555 } else { 0o444 }));
    }
    let skill = files.get_mut("SKILL.md").context("SKILL.md vanished")?;
    let text = String::from_utf8_lossy(&skill.0).into_owned();
    skill.0 = annotate(&text, entry).into_bytes();
    Ok((files, rewrites))
}

fn is_text(rel: &str) -> bool {
    const EXT: &[&str] = &[
        ".md", ".txt", ".sh", ".bash", ".py", ".js", ".mjs", ".cjs", ".ts", ".tsx", ".json",
        ".toml", ".yaml", ".yml", ".html", ".css", ".tmpl", ".tex", ".sty", ".rs", ".csv",
    ];
    !rel.contains("node_modules/") && EXT.iter().any(|e| rel.ends_with(e))
}

static MEMORY_TOOL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"mcp__claude-flow__memory_(store|search|retrieve|list|delete)").expect("regex")
});
static SKILL_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/opt/agentbox/skills|~/\.claude/skills|\$HOME/\.claude/skills|\$\{HOME\}/\.claude/skills|/home/devuser/\.claude/skills)/([A-Za-z0-9][A-Za-z0-9._-]*)").expect("regex")
});

/// Rewrites Agentbox-only references that have one exact Stratum
/// equivalent, and counts them.
fn rewrite(text: &str, carried: &[&str]) -> (String, usize) {
    let mut n = 0;
    let step = MEMORY_TOOL.replace_all(text, |c: &regex::Captures<'_>| {
        n += 1;
        format!("mcp__stratum-memory__memory_{}", &c[1])
    });
    let step = SKILL_PATH.replace_all(&step, |c: &regex::Captures<'_>| {
        let name = &c[1];
        if carried.contains(&name) {
            n += 1;
            format!("{STORE_MOUNT}/{name}")
        } else {
            c[0].to_owned()
        }
    });
    (step.into_owned(), n)
}

/// Adds the requirement keys to the front matter and, for an adapted skill,
/// the "Running in Stratum" section.
fn annotate(text: &str, entry: &Entry) -> String {
    let list = |v: &[String]| -> String {
        if v.is_empty() {
            "[]".to_owned()
        } else {
            format!(
                "[{}]",
                v.iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };
    let keys = format!(
        "provenance: node:{}\nrequires_tools: {}\nrequires_sidecars: {}\nrequires_mcp: {}\nrequires_credentials: {}\n",
        entry.name,
        list(&entry.commands),
        list(&entry.sidecars),
        list(&entry.mcp),
        list(&entry.credentials),
    );
    let mut out = match text.strip_prefix("---\n") {
        Some(rest) => match rest.find("\n---") {
            Some(end) => format!("---\n{}\n{keys}{}", &rest[..end], &rest[end + 1..]),
            None => format!("---\n{keys}---\n{text}"),
        },
        None => format!("---\nname: {}\n{keys}---\n{text}", entry.name),
    };
    if entry.action == Action::Adapt {
        out.push_str(&stratum_section(entry));
    }
    out
}

fn stratum_section(entry: &Entry) -> String {
    let mut s = String::from(
        "\n\n## Running in Stratum\n\n\
         This skill came from Agentbox. In a Stratum workspace: project files live in \
         `/workspace`, caches and build output in `/cache`, and this skill's own files in \
         `/run/skills/",
    );
    s.push_str(&entry.name);
    s.push_str(
        "/`. Memory tools are `mcp__stratum-memory__*`. There is no Docker socket, sudo, \
         supervisorctl or `agentbox.sh`; sidecars are reached by name (",
    );
    if entry.sidecars.is_empty() {
        s.push_str("none needed here");
    } else {
        s.push_str(
            &entry
                .sidecars
                .iter()
                .map(|x| format!("`{x}`"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    s.push_str("), and the public internet only through the workspace's allowlisting proxy.\n");
    if !entry.rewrites.is_empty() {
        s.push_str("\nWhere this file says otherwise, these differences apply:\n\n");
        for r in &entry.rewrites {
            s.push_str("- ");
            s.push_str(r);
            s.push('\n');
        }
    }
    s
}

/// The front matter's `description`, folded onto one line.
fn description(text: &str) -> String {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return String::new();
    }
    let mut out = String::new();
    let mut inside = false;
    for line in lines {
        if line == "---" {
            break;
        }
        if let Some(v) = line.strip_prefix("description:") {
            inside = true;
            let v = v.trim();
            if !matches!(v, ">" | "|" | ">-" | "|-") {
                out.push_str(v.trim_matches(['"', '\'']));
            }
        } else if inside && (line.starts_with(' ') || line.starts_with('\t')) {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(line.trim());
        } else {
            inside = false;
        }
    }
    out
}

/// SHA-256 over sorted `(path, mode, length, bytes)`, as lowercase hex.
fn tree_digest(files: &Files) -> String {
    let mut h = Sha256::new();
    for (path, (bytes, mode)) in files {
        h.update(path.as_bytes());
        h.update([0]);
        h.update(format!("{mode:o}").as_bytes());
        h.update([0]);
        h.update(u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_be_bytes());
        h.update(bytes);
    }
    hex::encode(h.finalize())
}

fn write_tree(target: &Path, files: &Files) -> Result<()> {
    let tmp: PathBuf = target.with_extension("tmp");
    if tmp.exists() {
        make_writable(&tmp)?;
        fs::remove_dir_all(&tmp)?;
    }
    for (rel, (bytes, mode)) in files {
        let path = tmp.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(*mode))?;
    }
    for item in WalkDir::new(&tmp).contents_first(true) {
        let item = item?;
        if item.file_type().is_dir() {
            fs::set_permissions(item.path(), fs::Permissions::from_mode(0o555))?;
        }
    }
    fs::rename(&tmp, target).with_context(|| format!("place {}", target.display()))?;
    Ok(())
}

fn make_writable(dir: &Path) -> Result<()> {
    for item in WalkDir::new(dir) {
        let item = item?;
        let mode = if item.file_type().is_dir() {
            0o755
        } else {
            0o644
        };
        fs::set_permissions(item.path(), fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(action: Action) -> Entry {
        Entry {
            name: "demo".into(),
            action,
            merge_into: String::new(),
            class: "prompt".into(),
            tier0: false,
            commands: vec!["ffmpeg".into()],
            sidecars: vec!["comfyui".into()],
            mcp: vec![],
            credentials: vec![],
            egress_hosts: vec![],
            rewrites: vec!["drop the docker section".into()],
        }
    }

    #[test]
    fn rewrites_memory_tools_and_carried_skill_paths_only() {
        let (out, n) = rewrite(
            "use mcp__claude-flow__memory_store; see /opt/agentbox/skills/demo/x.md and ~/.claude/skills/gone/y",
            &["demo"],
        );
        assert_eq!(n, 2);
        assert!(out.contains("mcp__stratum-memory__memory_store"));
        assert!(out.contains("/run/skills/demo/x.md"));
        assert!(
            out.contains("~/.claude/skills/gone/y"),
            "a skill not carried is left alone"
        );
    }

    #[test]
    fn annotate_extends_front_matter_and_notes_adapted_skills() {
        let src = "---\nname: demo\ndescription: d\n---\n# Body\n";
        let kept = annotate(src, &entry(Action::Keep));
        assert!(kept.starts_with("---\nname: demo\ndescription: d\nprovenance: node:demo\nrequires_tools: [\"ffmpeg\"]\n"));
        assert!(kept.contains("\n---\n# Body"));
        assert!(!kept.contains("Running in Stratum"));
        let adapted = annotate(src, &entry(Action::Adapt));
        assert!(adapted.contains("## Running in Stratum"));
        assert!(adapted.contains("- drop the docker section"));
        assert!(adapted.contains("`comfyui`"));
    }

    #[test]
    fn the_digest_depends_on_content_mode_and_path() {
        let mut a = Files::new();
        a.insert("SKILL.md".into(), (b"x".to_vec(), 0o444));
        let mut b = a.clone();
        assert_eq!(tree_digest(&a), tree_digest(&b));
        b.insert("SKILL.md".into(), (b"x".to_vec(), 0o555));
        assert_ne!(tree_digest(&a), tree_digest(&b));
    }

    #[test]
    fn description_folds_block_values() {
        assert_eq!(
            description("---\nname: n\ndescription: >\n  one\n  two\nother: 1\n---\n"),
            "one two"
        );
    }
}
