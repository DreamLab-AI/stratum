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

use crate::catalogue::{Action, Entry, Index, IndexEntry, Origin};

/// Where the store is mounted inside a workspace.
pub(crate) const STORE_MOUNT: &str = "/run/skills";
/// Largest file copied; anything bigger is a data blob a skill should fetch.
pub(crate) const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// What a build does with a catalogue entry it cannot carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Broken {
    /// Leave it out, report it, and build the rest.
    Skip,
    /// Fail at the first one, writing no index (`--strict`).
    Stop,
}

/// Whose skill directory is being read, which decides how far it is trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intake {
    /// The administrator's reviewed source: links are followed and a file
    /// over [`MAX_FILE_BYTES`] is left out.
    Reviewed,
    /// A directory a member hands to `add`: a link that leaves the
    /// directory or a file over [`MAX_FILE_BYTES`] refuses the whole skill,
    /// and the provenance and requirement keys it wrote itself are replaced.
    Member,
}

impl Intake {
    fn origin(self) -> Origin {
        match self {
            Self::Reviewed => Origin::Reviewed,
            Self::Member => Origin::Member,
        }
    }

    /// The `provenance` qualifier of a skill taken in this way.
    fn qualifier(self) -> &'static str {
        match self {
            Self::Reviewed => "node",
            Self::Member => "member",
        }
    }
}

/// What one build did.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) carried: Vec<(String, String, usize)>,
    /// Entries the catalogue says are merged or dropped.
    pub(crate) skipped: Vec<(String, &'static str)>,
    /// Merged names whose target is an `overlay` slot that no module and no
    /// overlay fills, each with that target: the store has neither.
    pub(crate) unfilled: Vec<(String, String)>,
    /// Entries that should have been carried and could not be, with why.
    pub(crate) failed: Vec<(String, String)>,
}

/// One skill read, rewritten and addressed, not yet written anywhere.
#[derive(Debug)]
pub(crate) struct Staged {
    files: Files,
    /// Lowercase hex SHA-256 of the tree.
    pub(crate) digest: String,
    /// Agentbox references rewritten.
    pub(crate) rewrites: usize,
}

impl Staged {
    /// The bytes its tree takes when written: the lengths of its files.
    pub(crate) fn bytes(&self) -> u64 {
        self.files
            .values()
            .map(|(bytes, _)| u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add)
    }
}

/// What a build adds to the base catalogue and its source.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Layers<'a> {
    /// A project's reviewed replacements (`--overlay`).
    pub(crate) overlay: Option<&'a Path>,
    /// Skill modules (`--module`), each a directory with its own
    /// catalogue.toml and one complete directory per skill.
    pub(crate) modules: &'a [PathBuf],
}

/// Builds the store at `out` from `source` and `entries`, with an optional
/// project overlay and no modules.
///
/// # Errors
///
/// As [`build_layers`].
#[cfg(test)]
pub(crate) fn build(
    source: &Path,
    entries: &[Entry],
    out: &Path,
    broken: Broken,
    overlay: Option<&Path>,
    bindings: Option<&crate::bindings::Bindings>,
) -> Result<Report> {
    let layers = Layers {
        overlay,
        modules: &[],
    };
    build_layers(source, entries, out, broken, layers, bindings)
}

/// A skill a module or the overlay supplies: the directory it is read
/// from, and its entry.
type Supplied<'a> = BTreeMap<String, (&'a Path, Entry)>;

/// Reads the modules and the overlay in `layers` against the base
/// catalogue: the skills they supply, and an `overlay` slot for each name
/// only a module has.
fn resolve_layers<'a>(
    entries: &[Entry],
    layers: Layers<'a>,
    bindings: Option<&crate::bindings::Bindings>,
) -> Result<(Supplied<'a>, Vec<Entry>)> {
    let reuses_binding = |e: &Entry| {
        bindings.is_some_and(|b| {
            b.entries
                .iter()
                .any(|app| e.mcp.iter().any(|server| app.mcp.contains(server)))
        })
    };
    let mut replacements: Supplied<'a> = BTreeMap::new();
    // Names only a module supplies: slots the base catalogue does not have.
    let mut slots: Vec<Entry> = Vec::new();
    for dir in layers.modules {
        for e in crate::catalogue::load(&dir.join("catalogue.toml"))? {
            if e.action != Action::Keep {
                bail!(
                    "{}: a module entry must use action = \"keep\" ({})",
                    e.name,
                    dir.display()
                );
            }
            match entries.iter().find(|base| base.name == e.name) {
                None => slots.push(Entry {
                    action: Action::Overlay,
                    ..e.clone()
                }),
                Some(base) if base.action.available() => {}
                Some(_) => bail!(
                    "{}: module {} offers a skill the catalogue merges or drops",
                    e.name,
                    dir.display()
                ),
            }
            if reuses_binding(&e) {
                bail!("{}: module skill reuses a bound installation", e.name);
            }
            if let Some((other, _)) = replacements.get(&e.name) {
                bail!(
                    "{}: offered by two modules, {} and {}",
                    e.name,
                    other.display(),
                    dir.display()
                );
            }
            replacements.insert(e.name.clone(), (dir.as_path(), e));
        }
    }
    if let Some(dir) = layers.overlay {
        for e in crate::catalogue::load(&dir.join("catalogue.toml"))? {
            let base = entries.iter().find(|base| base.name == e.name);
            if let Some(base) = base.filter(|base| base.action == Action::Merge) {
                bail!(
                    "{}: the catalogue merges it into {}, so an overlay cannot supply it",
                    e.name,
                    base.merge_into
                );
            }
            if e.action != Action::Keep
                || !(replacements.contains_key(&e.name)
                    || base.is_some_and(|base| base.action.available()))
            {
                bail!(
                    "{}: replacements must keep an existing carried skill or declared overlay slot",
                    e.name
                );
            }
            if reuses_binding(&e) {
                bail!("{}: replacement reuses a bound installation", e.name);
            }
            replacements.insert(e.name.clone(), (dir, e));
        }
    }
    Ok((replacements, slots))
}

/// Builds the store at `out` from `source` and `entries`, then the modules
/// and the overlay in `layers`.
///
/// A module supplies whole skills: a name the base catalogue does not
/// mention, one it marks `overlay`, or one it carries, which the module
/// then replaces as an overlay would. It may not offer a name the base
/// catalogue merges or drops, nor one another module offers. The overlay
/// may replace a carried skill, fill an `overlay` slot or replace a
/// module's skill, and wins over the module.
///
/// # Errors
///
/// When the store cannot be written, when a module or the overlay breaks
/// one of the rules above or holds a skill that cannot be read; and, under
/// [`Broken::Stop`], when a carried skill is missing from `source` or
/// cannot be read. Under [`Broken::Skip`] such a base skill is listed in
/// [`Report::failed`] instead.
pub(crate) fn build_layers(
    source: &Path,
    entries: &[Entry],
    out: &Path,
    broken: Broken,
    layers: Layers<'_>,
    bindings: Option<&crate::bindings::Bindings>,
) -> Result<Report> {
    let (replacements, slots) = resolve_layers(entries, layers, bindings)?;
    let bound = bindings.map_or(&[][..], |b| b.entries.as_slice());
    let all = entries.iter().chain(&slots).chain(bound);
    fs::create_dir_all(out.join("sha256")).with_context(|| format!("create {}", out.display()))?;
    let carried_names: Vec<&str> = all
        .clone()
        .filter(|e| e.action.carried() || replacements.contains_key(&e.name))
        .map(|e| e.name.as_str())
        .collect();
    let mut report = Report::default();
    let mut index = Vec::new();
    for entry in all {
        if !entry.action.carried() && !replacements.contains_key(&entry.name) {
            if entry.action == Action::Merge && !carried_names.contains(&entry.merge_into.as_str())
            {
                report
                    .unfilled
                    .push((entry.name.clone(), entry.merge_into.clone()));
            }
            report.skipped.push((
                entry.name.clone(),
                match entry.action {
                    Action::Overlay => "no project replacement",
                    Action::Merge => "merged",
                    _ => "dropped",
                },
            ));
            continue;
        }
        // Replace both text and declared requirements. Never mix legacy
        // references or tools into a native port, even on a partial build.
        let replacement = replacements.get(&entry.name);
        let (root, entry) = replacement.map_or((source, entry), |(root, e)| (*root, e));
        let resolved;
        let entry = if entry.mcp.iter().any(|m| m.starts_with("app:")) {
            resolved = resolve_applications(entry.clone(), bindings)?;
            &resolved
        } else {
            entry
        };
        let binding = bindings.filter(|b| b.entries.iter().any(|e| e.name == entry.name));
        let root = binding.map_or(root, |b| b.source.as_path());
        let staged = match stage(
            &root.join(&entry.name),
            entry,
            &carried_names,
            Intake::Reviewed,
        ) {
            Ok(staged) => staged,
            Err(e) if broken == Broken::Skip && replacement.is_none() && binding.is_none() => {
                let why = format!("{e:#}");
                let why = why
                    .strip_prefix(&format!("{}: ", entry.name))
                    .map_or(why.clone(), str::to_owned);
                report.failed.push((entry.name.clone(), why));
                continue;
            }
            Err(e) => return Err(e),
        };
        place(out, &entry.name, &staged)?;
        index.push(index_entry(entry, &staged, Intake::Reviewed));
        report
            .carried
            .push((entry.name.clone(), staged.digest, staged.rewrites));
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
    write_index(out, index)?;
    Ok(report)
}

fn resolve_applications(
    mut entry: Entry,
    bindings: Option<&crate::bindings::Bindings>,
) -> Result<Entry> {
    // Only a validated member binding can satisfy a named application.
    // Preserve unresolved requirements so diagnostics can explain the omission.
    for server in &mut entry.mcp {
        if let Some(spec) = server.strip_prefix("app:") {
            let (name, suffix) = spec.split_at(spec.find('/').unwrap_or(spec.len()));
            if let Some(tool) = suffix.strip_prefix('/') {
                crate::catalogue::check_name(tool).map_err(|why| {
                    anyhow::anyhow!("{}: invalid application tool {tool:?}: {why}", entry.name)
                })?;
            }
            crate::catalogue::check_name(name).map_err(|why| {
                anyhow::anyhow!("{}: invalid application {name:?}: {why}", entry.name)
            })?;
            if let Some(app) = bindings.and_then(|b| b.entries.iter().find(|a| a.name == name)) {
                *server = format!("{}{suffix}", app.mcp[0]);
            }
        }
    }
    Ok(entry)
}

/// Reads the skill in `dir` as `entry` describes it and addresses the result.
///
/// # Errors
///
/// When `dir` has no `SKILL.md`, cannot be walked or read, or (for
/// [`Intake::Member`]) holds a link that leaves it or a file over
/// [`MAX_FILE_BYTES`]. The message starts with the skill's name.
pub(crate) fn stage(dir: &Path, entry: &Entry, carried: &[&str], intake: Intake) -> Result<Staged> {
    if !dir.join("SKILL.md").is_file() {
        bail!("{}: no SKILL.md under {}", entry.name, dir.display());
    }
    let (files, rewrites) =
        read_skill(dir, entry, carried, intake).with_context(|| entry.name.clone())?;
    Ok(Staged {
        digest: tree_digest(&files),
        files,
        rewrites,
    })
}

/// Writes `staged` under `store/sha256/` (unless that tree is already there)
/// and points `store/<name>` at it. The link is swapped by a rename, so a
/// reader sees the old tree or the new one.
///
/// # Errors
///
/// When the store cannot be written.
pub(crate) fn place(store: &Path, name: &str, staged: &Staged) -> Result<()> {
    let target = store.join("sha256").join(&staged.digest);
    if !target.exists() {
        write_tree(&target, &staged.files)?;
    }
    let link = store.join(name);
    let tmp = store.join(format!(".{name}.link"));
    if tmp.symlink_metadata().is_ok() {
        fs::remove_file(&tmp).with_context(|| format!("clear {}", tmp.display()))?;
    }
    symlink(Path::new("sha256").join(&staged.digest), &tmp)
        .with_context(|| format!("link {}", tmp.display()))?;
    fs::rename(&tmp, &link).with_context(|| format!("replace {}", link.display()))?;
    Ok(())
}

/// The index entry for `staged`, with `entry`'s requirements.
pub(crate) fn index_entry(entry: &Entry, staged: &Staged, intake: Intake) -> IndexEntry {
    let skill_md = &staged.files["SKILL.md"].0;
    IndexEntry {
        name: entry.name.clone(),
        digest: format!("sha256:{}", staged.digest),
        provenance: format!("{}:{}", intake.qualifier(), entry.name),
        origin: intake.origin(),
        added: None,
        class: entry.class.clone(),
        tier0: entry.tier0,
        description: description(&String::from_utf8_lossy(skill_md)),
        commands: entry.commands.clone(),
        sidecars: entry.sidecars.clone(),
        mcp: entry.mcp.clone(),
        credentials: entry.credentials.clone(),
        egress_hosts: entry.egress_hosts.clone(),
        skill_md_bytes: u64::try_from(skill_md.len()).unwrap_or(u64::MAX),
    }
}

/// Replaces `store/index.json` by a rename.
///
/// # Errors
///
/// When the file cannot be written.
pub(crate) fn write_index(store: &Path, skills: Vec<IndexEntry>) -> Result<()> {
    let json = serde_json::to_string_pretty(&Index { version: 1, skills })?;
    let tmp = store.join(".index.json.tmp");
    fs::write(&tmp, json).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, store.join("index.json"))
        .with_context(|| format!("replace {}", store.join("index.json").display()))?;
    Ok(())
}

/// Removes the tree `store/sha256/<digest>` (its files are read-only).
///
/// # Errors
///
/// When it cannot be removed.
pub(crate) fn remove_tree(store: &Path, digest: &str) -> Result<()> {
    let target = store.join("sha256").join(digest);
    if target.exists() {
        make_writable(&target)?;
        fs::remove_dir_all(&target).with_context(|| format!("remove {}", target.display()))?;
    }
    Ok(())
}

/// `path` in quotes with its control characters escaped. A skill's author
/// chooses the names of its files, and a terminal would act on a raw one.
pub(crate) fn quoted(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

/// What stopped a walk of `dir`. The message of `walkdir` has the path as it
/// is, so only the cause behind it is kept.
pub(crate) fn walk_error(doing: &str, dir: &Path, e: walkdir::Error) -> anyhow::Error {
    let what = format!("{doing} {}", quoted(e.path().unwrap_or(dir)));
    match e.into_io_error() {
        Some(io) => anyhow::Error::new(io).context(what),
        None => anyhow::anyhow!("{what}: a link leads back to a directory above it"),
    }
}

type Files = BTreeMap<String, (Vec<u8>, u32)>;

/// The skill's files after rewriting, keyed by relative path, with modes.
fn read_skill(
    dir: &Path,
    entry: &Entry,
    carried: &[&str],
    intake: Intake,
) -> Result<(Files, usize)> {
    let root = match intake {
        Intake::Reviewed => None,
        Intake::Member => {
            Some(fs::canonicalize(dir).with_context(|| format!("resolve {}", dir.display()))?)
        }
    };
    let mut files = Files::new();
    let mut rewrites = 0usize;
    // Prune generated directories before descending. A local build can otherwise
    // add gigabytes of dependency files and change an unchanged skill's digest.
    let walk = WalkDir::new(dir)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|item| {
            if item.depth() == 0 || !item.file_type().is_dir() {
                return true;
            }
            let name = item.file_name().to_string_lossy();
            !name.starts_with('.')
                && !matches!(name.as_ref(), "target" | "node_modules" | "__pycache__")
        });
    for item in walk {
        let item = item.map_err(|e| walk_error("walk", dir, e))?;
        let rel = item.path().strip_prefix(dir).unwrap_or(item.path());
        if rel.as_os_str().is_empty() {
            continue;
        }
        let rel_s = rel.to_string_lossy().into_owned();
        if let Some(root) = &root {
            if item.path_is_symlink() {
                let to = fs::canonicalize(item.path())
                    .with_context(|| format!("resolve the link {rel_s:?}"))?;
                if !to.starts_with(root) {
                    bail!("the link {rel_s:?} points outside the skill directory");
                }
            }
        }
        if rel.components().any(|c| {
            let c = c.as_os_str().to_string_lossy();
            c.starts_with('.') || c == "__pycache__"
        }) || !item.file_type().is_file()
        {
            continue;
        }
        let meta = item.metadata().map_err(|e| walk_error("read", dir, e))?;
        if meta.len() > MAX_FILE_BYTES {
            if intake == Intake::Member {
                bail!(
                    "{rel_s:?} is {} bytes; the largest file a skill may carry is {MAX_FILE_BYTES}",
                    meta.len()
                );
            }
            continue;
        }
        let mut bytes =
            fs::read(item.path()).with_context(|| format!("read {}", quoted(item.path())))?;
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
    let text = match intake {
        Intake::Reviewed => text,
        Intake::Member => without_store_keys(&text),
    };
    skill.0 = annotate(&text, entry, intake).into_bytes();
    Ok((files, rewrites))
}

/// The front-matter keys the store writes itself.
pub(crate) const STORE_KEYS: [&str; 5] = [
    "provenance",
    "requires_tools",
    "requires_sidecars",
    "requires_mcp",
    "requires_credentials",
];

/// `text` without the [`STORE_KEYS`] in its front matter (each with its
/// indented continuation lines), so that the copy [`annotate`] adds is the
/// only one. A member's `SKILL.md` cannot keep a `provenance` of its own.
fn without_store_keys(text: &str) -> String {
    let Some(rest) = text.strip_prefix("---\n") else {
        return text.to_owned();
    };
    let Some(end) = rest.find("\n---") else {
        return text.to_owned();
    };
    let mut out = String::from("---\n");
    let mut dropping = false;
    for line in rest[..end].lines() {
        let top = !line.starts_with(' ') && !line.starts_with('\t');
        if top {
            dropping = line
                .split_once(':')
                .is_some_and(|(k, _)| STORE_KEYS.contains(&k.trim()));
        }
        if !dropping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&rest[end + 1..]);
    out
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
fn annotate(text: &str, entry: &Entry, intake: Intake) -> String {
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
        "provenance: {}:{}\nrequires_tools: {}\nrequires_sidecars: {}\nrequires_mcp: {}\nrequires_credentials: {}\n",
        intake.qualifier(),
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
pub(crate) fn description(text: &str) -> String {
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
        fs::write(&path, bytes).with_context(|| format!("write {}", quoted(&path)))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(*mode))?;
    }
    for item in WalkDir::new(&tmp).contents_first(true) {
        let item = item.map_err(|e| walk_error("walk", &tmp, e))?;
        if item.file_type().is_dir() {
            fs::set_permissions(item.path(), fs::Permissions::from_mode(0o555))?;
        }
    }
    fs::rename(&tmp, target).with_context(|| format!("place {}", target.display()))?;
    Ok(())
}

fn make_writable(dir: &Path) -> Result<()> {
    for item in WalkDir::new(dir) {
        let item = item.map_err(|e| walk_error("walk", dir, e))?;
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
        let kept = annotate(src, &entry(Action::Keep), Intake::Reviewed);
        assert!(kept.starts_with("---\nname: demo\ndescription: d\nprovenance: node:demo\nrequires_tools: [\"ffmpeg\"]\n"));
        assert!(kept.contains("\n---\n# Body"));
        assert!(!kept.contains("Running in Stratum"));
        let adapted = annotate(src, &entry(Action::Adapt), Intake::Reviewed);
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

    fn carried(name: &str) -> Entry {
        Entry {
            name: name.into(),
            action: Action::Keep,
            merge_into: String::new(),
            class: "prompt".into(),
            tier0: false,
            commands: vec![],
            sidecars: vec![],
            mcp: vec![],
            credentials: vec![],
            egress_hosts: vec![],
            rewrites: vec![],
        }
    }

    #[test]
    fn generated_trees_do_not_change_the_skill_digest() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        fs::write(root.join("SKILL.md"), "guide").expect("skill");
        fs::write(root.join("target"), "a legitimate file").expect("fixture");
        let input = carried("demo");
        let build = || {
            stage(root, &input, &["demo"], Intake::Reviewed)
                .expect("stage")
                .digest
        };
        let before = build();
        for folder in ["tools/target", "node_modules", "pkg/__pycache__", ".cache"] {
            fs::create_dir_all(root.join(folder)).expect("mkdir");
            fs::write(root.join(folder).join("output"), "compiled").expect("write");
            symlink(
                "/nonexistent/stratum-test",
                root.join(folder).join("broken"),
            )
            .expect("symlink");
        }
        assert_eq!(
            before,
            build(),
            "skip generated trees before following their links"
        );
        fs::write(root.join("target"), "changed").expect("edit");
        assert_ne!(before, build(), "ordinary files remain part of the digest");
    }

    /// A source with one good skill and three broken ones.
    fn mixed_source() -> (tempfile::TempDir, Vec<Entry>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("good")).expect("mkdir");
        fs::write(
            src.join("good/SKILL.md"),
            "---\nname: good\ndescription: d\n---\n",
        )
        .expect("write");
        fs::create_dir_all(src.join("no-md")).expect("mkdir");
        fs::write(src.join("no-md/README.md"), "x").expect("write");
        fs::create_dir_all(src.join("dangling")).expect("mkdir");
        fs::write(src.join("dangling/SKILL.md"), "x").expect("write");
        symlink("/nonexistent/stratum-test", src.join("dangling/link")).expect("symlink");
        let entries = vec![
            carried("absent"),
            carried("no-md"),
            carried("good"),
            carried("dangling"),
        ];
        (tmp, entries)
    }

    #[test]
    fn a_broken_entry_is_skipped_and_reported_and_the_rest_is_built() {
        let (tmp, entries) = mixed_source();
        let out = tmp.path().join("store");
        let report = build(
            &tmp.path().join("src"),
            &entries,
            &out,
            Broken::Skip,
            None,
            None,
        )
        .expect("a tolerant build succeeds");
        let carried: Vec<&str> = report.carried.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(carried, ["good"]);
        let failed: Vec<&str> = report.failed.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(failed, ["absent", "no-md", "dangling"]);
        assert!(
            report.failed[0].1.starts_with("no SKILL.md"),
            "reason: {}",
            report.failed[0].1
        );
        assert!(
            report.failed[2].1.starts_with("walk "),
            "reason: {}",
            report.failed[2].1
        );
        let index = Index::read(&out).expect("index");
        let names: Vec<&str> = index.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["good"], "only the good skill is indexed");
        assert!(out.join("good/SKILL.md").is_file());
        assert!(out.join("absent").symlink_metadata().is_err());
    }

    #[test]
    fn a_strict_build_stops_at_the_first_broken_entry() {
        let (tmp, entries) = mixed_source();
        let out = tmp.path().join("store");
        let err = build(
            &tmp.path().join("src"),
            &entries,
            &out,
            Broken::Stop,
            None,
            None,
        )
        .expect_err("a strict build fails");
        assert!(format!("{err:#}").contains("absent"), "error: {err:#}");
        assert!(!out.join("index.json").exists(), "no index is written");
    }
}
