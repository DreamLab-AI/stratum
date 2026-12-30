//! Create and check a project-local requirements and decision graph.
use anyhow::{bail, ensure, Context, Result};
use chrono::{NaiveDate, Utc};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use stratum_safe_io::outln;

#[derive(Parser)]
struct Args {
    /// Dedicated planning tree, independent of the installed skill store.
    #[arg(long, default_value = "docs/planning")]
    root: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Create a new tree. Never adopts or rewrites an existing directory.
    Init {
        project: String,
        #[arg(long)]
        stack: String,
        #[arg(long)]
        description: String,
    },
    /// Add a numbered draft. Parent order is PRD -> SPEC -> TASK, with ADRs under SPEC.
    New {
        #[arg(value_parser=["prd","spec","task","adr","model-selection","prompt-strategy","agent-orchestration","sprint","guardrails"])]
        kind: String,
        title: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        sprint: Option<String>,
        #[arg(long)]
        review_trigger: Option<String>,
    },
    /// Validate identities, references, readiness and task ordering.
    Check {
        #[arg(long)]
        strict: bool,
    },
}

macro_rules! template {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../skills/engineering/bhil-methodology/templates/",
            $name
        ))
    };
}

fn write_new(file: &Path, text: &str) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().unwrap())?;
    tmp.write_all(text.as_bytes())?;
    tmp.persist_noclobber(file)?;
    Ok(())
}

fn init(root: &Path, title: &str, stack: &str, description: &str) -> Result<()> {
    ensure!(
        [title, stack, description]
            .iter()
            .all(|s| !s.trim().is_empty()),
        "empty project detail"
    );
    if let Some(p) = root.parent() {
        fs::create_dir_all(p)?;
    }
    fs::create_dir(root)?;
    for name in [
        "specs",
        "adr",
        "sprints",
        "context",
        "progress",
        "prompts/v1",
        "evals/golden",
        "evals/results",
    ] {
        fs::create_dir_all(root.join(name))?;
    }
    write_new(
        &root.join("context/architecture.md"),
        &format!("# {title}\n\n{description}\n\n## Technology\n\n{stack}\n"),
    )?;
    write_new(
        &root.join("prompts/PROMPT-REGISTRY.md"),
        template!("PROMPT-REGISTRY.md"),
    )?;
    write_new(
        &root.join("evals/suite.yaml"),
        template!("EVAL-SUITE-TEMPLATE.yaml"),
    )?;
    Ok(())
}

fn ident(id: &str) -> Result<(&str, u64)> {
    let (kind, n) = id
        .split_once('-')
        .context("expected a numbered identifier")?;
    ensure!(
        matches!(kind, "PRD" | "SPEC" | "TASK" | "ADR" | "S" | "GUARDRAILS")
            && n.len() >= if kind == "S" { 2 } else { 3 }
            && n.bytes().all(|b| b.is_ascii_digit()),
        "invalid ID {id}"
    );
    let num: u64 = n.parse()?;
    ensure!(
        num > 0 && n == format!("{num:0width$}", width = if kind == "S" { 2 } else { 3 }),
        "noncanonical ID {id}"
    );
    Ok((kind, num))
}
struct Doc {
    meta: Value,
    body: String,
    path: PathBuf,
}
type Graph = BTreeMap<String, Doc>;

/// The most bytes of front matter that are parsed: ten times the largest in this repository.
/// The time to refuse deep nesting grows with the square of the size.
const FRONT_MATTER: usize = 16 * 1024;

/// The names after a sign: `&` before an anchor, `*` before an alias. Some of these may be inside
/// a quoted text. A sign after a letter, a digit or one of `*_-./` is always part of a text.
fn names(yaml: &str, sign: char) -> BTreeSet<&str> {
    let name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    yaml.match_indices(sign)
        .filter(|(at, _)| {
            let before = yaml[..*at].chars().next_back();
            !before.is_some_and(|c| name(c) || matches!(c, '*' | '.' | '/'))
        })
        .map(|(at, _)| {
            let rest = &yaml[at + 1..];
            &rest[..rest.find(|c| !name(c)).unwrap_or(rest.len())]
        })
        .filter(|name| !name.is_empty())
        .collect()
}

/// Refuse front matter that could take long to parse, before it is parsed.
fn bounded(yaml: &str, path: &Path) -> Result<()> {
    let path = path.display();
    let size = yaml.len();
    ensure!(
        size <= FRONT_MATTER,
        "{path}: front matter has {size} bytes, over the limit of {FRONT_MATTER}"
    );
    if let Some(name) = names(yaml, '&').intersection(&names(yaml, '*')).next() {
        bail!("{path}: front matter has an anchor `&{name}` and its alias `*{name}`; write the value out in each place");
    }
    Ok(())
}

fn read_docs(root: &Path, docs: &mut Graph) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_docs(&path, docs)?;
            continue;
        }
        let file = entry.file_name();
        let name = file.to_string_lossy();
        if !name.ends_with(".md")
            || !["PRD-", "SPEC-", "TASK-", "ADR-", "S-", "GUARDRAILS-"]
                .iter()
                .any(|s| name.starts_with(s))
        {
            continue;
        }
        ensure!(kind.is_file(), "invalid planning file {}", path.display());
        let text = stratum_safe_io::read_to_string(&path)?.replace("\r\n", "\n");
        let (yaml, body) = text
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .with_context(|| format!("missing frontmatter in {}", path.display()))?;
        bounded(yaml, &path)?;
        let meta: Value =
            serde_yaml_ng::from_str(yaml).with_context(|| path.display().to_string())?;
        let id = meta["id"].as_str().context("missing id")?.to_owned();
        ident(&id)?;
        ensure!(
            name == format!("{id}.md") || name.starts_with(&format!("{id}-")),
            "filename disagrees with {id}"
        );
        ensure!(
            docs.insert(
                id.clone(),
                Doc {
                    meta,
                    body: body.to_string(),
                    path
                }
            )
            .is_none(),
            "duplicate {id}"
        );
    }
    Ok(())
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("{} needs {key}", v["id"]))
}
fn references<'a>(v: &'a Value, key: &str) -> Result<Vec<&'a str>> {
    match v.get(key) {
        None => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| x.as_str().with_context(|| format!("invalid {key}")))
            .collect(),
        _ => bail!("{} needs an array for {key}", v["id"]),
    }
}
fn target<'a>(docs: &'a Graph, id: &str, kind: &str) -> Result<&'a Value> {
    ensure!(ident(id)?.0 == kind, "expected {kind}, got {id}");
    Ok(&docs.get(id).with_context(|| format!("missing {id}"))?.meta)
}

fn check(docs: &Graph, strict: bool) -> Result<()> {
    ensure!(!docs.is_empty(), "no planning documents");
    let placeholder = regex::Regex::new(r"\b(?:PRD|TASK|SPEC|ADR)-NNN\b|YYYY-MM-DD|\[TODO\]")?;
    let mut warnings = vec![];
    let mut pending = BTreeMap::new();
    for (id, doc) in docs {
        let v = &doc.meta;
        let kind = ident(id)?.0;
        let status = field(v, "status")?;
        field(v, "title")?;
        let statuses: &[_] = match kind {
            "S" => &["planning", "active", "complete"],
            "ADR" => &["proposed", "accepted", "deprecated", "superseded"],
            "TASK" => &["draft", "ready", "in-progress", "complete", "blocked"],
            _ => &["draft", "in-review", "approved", "complete"],
        };
        ensure!(statuses.contains(&status), "{id} invalid status {status}");
        let date = |k: &str| -> Result<NaiveDate> {
            field(v, k)?
                .parse()
                .with_context(|| format!("{id} invalid {k}"))
        };
        if kind == "S" {
            ensure!(date("start")? <= date("end")?, "{id} reversed sprint dates");
        } else if kind != "TASK" || v.get("date").is_some() {
            date("date")?;
        }
        if v.get("sprint").is_some() {
            target(docs, field(v, "sprint")?, "S")?;
        }
        let mut warn = |msg: &str| warnings.push(format!("{}: {msg}", doc.path.display()));
        if doc.body.trim().is_empty()
            || placeholder.is_match(&doc.body)
            || doc.body.contains("<!-- DRAFT -->")
        {
            ensure!(
                !matches!(status, "approved" | "complete" | "accepted"),
                "{id} incomplete final document"
            );
            warn("unfinished draft");
        }
        match kind {
            "PRD" => {
                if !doc.body.to_lowercase().contains("shall") {
                    warn("missing EARS story");
                }
                for child in references(v, "children")? {
                    ensure!(
                        field(target(docs, child, "SPEC")?, "parent")? == id,
                        "{child} belongs to another PRD"
                    );
                }
            }
            "SPEC" => {
                let parent = target(docs, field(v, "parent")?, "PRD")?;
                for adr in references(v, "adrs")? {
                    if !references(target(docs, adr, "ADR")?, "related_specs")?
                        .contains(&id.as_str())
                    {
                        warn("missing SPEC in decision");
                    }
                }
                if !references(parent, "children")?.contains(&id.as_str()) {
                    warn("missing PRD backlink");
                }
                ensure!(
                    doc.body
                        .lines()
                        .any(|s| s.trim().eq_ignore_ascii_case("## Acceptance criteria")),
                    "{id} missing acceptance criteria"
                );
                if v["ai_native"] == true && !doc.body.to_lowercase().contains("probabilistic") {
                    warn("missing probabilistic criteria");
                }
                for child in references(v, "tasks")? {
                    ensure!(
                        field(target(docs, child, "TASK")?, "spec")? == id,
                        "{child} belongs to another SPEC"
                    );
                }
            }
            "TASK" => {
                let spec = target(docs, field(v, "spec")?, "SPEC")?;
                if !references(spec, "tasks")?.contains(&id.as_str()) {
                    warn("missing SPEC backlink");
                }
                if !doc.body.contains("## Definition of done") {
                    warn("missing definition of done");
                }
                let mut deps = BTreeSet::new();
                for dep in references(v, "depends_on")? {
                    let other = target(docs, dep, "TASK")?;
                    ensure!(
                        status != "complete" || other["status"] == "complete",
                        "{id} incomplete dependency {dep}"
                    );
                    deps.insert(dep);
                }
                pending.insert(id.as_str(), deps);
            }
            "ADR" => {
                if v["type"] == "model-selection" {
                    field(v, "review_trigger")?;
                }
                if status == "accepted"
                    && !["alternatives", "rejected"]
                        .iter()
                        .any(|s| doc.body.to_lowercase().contains(s))
                {
                    warn("missing alternatives");
                }
                for spec in references(v, "related_specs")? {
                    let record = target(docs, spec, "SPEC")?;
                    let prds = references(v, "related_prds")?;
                    ensure!(
                        prds.is_empty() || prds.contains(&field(record, "parent")?),
                        "{id} does not cover the parent of {spec}"
                    );
                    if !references(record, "adrs")?.contains(&id.as_str()) {
                        warn("missing ADR backlink");
                    }
                }
            }
            "GUARDRAILS" => {
                target(docs, field(v, "spec")?, "SPEC")?;
            }
            _ => {}
        }
        for (key, prefix) in [
            ("adrs", "ADR"),
            ("related_adrs", "ADR"),
            ("related_prds", "PRD"),
            ("related_specs", "SPEC"),
        ] {
            for link in references(v, key)? {
                target(docs, link, prefix)?;
            }
        }
    }
    let mut order = vec![];
    while !pending.is_empty() {
        let next = *pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .context("task dependency cycle")?
            .0;
        pending.remove(next);
        for deps in pending.values_mut() {
            deps.remove(next);
        }
        order.push(next);
    }
    outln!(
        "{}",
        json!({"documents":docs.len(),"task_order":order,"warnings":warnings})
    )?;
    ensure!(
        !strict || warnings.is_empty(),
        "strict validation found warnings"
    );
    Ok(())
}

fn main() -> Result<()> {
    let Args { root, action } = Args::parse();
    if let Action::Init {
        project,
        stack,
        description,
    } = action
    {
        return init(&root, &project, &stack, &description);
    }
    let lock = stratum_safe_io::open_dir(&root)?;
    if matches!(action, Action::New { .. }) {
        lock.lock()?;
    } else {
        lock.lock_shared()?;
    }
    let mut docs = Graph::new();
    read_docs(&root, &mut docs)?;
    let Action::New {
        kind,
        title,
        parent,
        sprint,
        review_trigger,
    } = action
    else {
        if let Action::Check { strict } = action {
            return check(&docs, strict);
        }
        unreachable!()
    };
    ensure!(
        !title.trim().is_empty() && !title.contains(['\n', '\r']),
        "invalid title"
    );
    let (prefix, dir, text) = match kind.as_str() {
        "prd" => ("PRD", "specs", template!("PRD-TEMPLATE.md")),
        "spec" => ("SPEC", "specs", template!("SPEC-TEMPLATE.md")),
        "task" => ("TASK", "specs", template!("TASK-TEMPLATE.md")),
        "sprint" => ("S", "sprints", template!("SPRINT-PLAN-TEMPLATE.md")),
        "guardrails" => (
            "GUARDRAILS",
            "specs",
            template!("GUARDRAILS-SPEC-TEMPLATE.md"),
        ),
        "model-selection" => ("ADR", "adr", template!("ADR-MODEL-SELECTION.md")),
        "prompt-strategy" => ("ADR", "adr", template!("ADR-PROMPT-STRATEGY.md")),
        "agent-orchestration" => ("ADR", "adr", template!("ADR-AGENT-ORCHESTRATION.md")),
        _ => (
            "ADR",
            "adr",
            "## Context\n\n## Alternatives\n\n## Decision\n\n## Consequences\n\n## Revisit when\n",
        ),
    };
    let n = docs
        .keys()
        .filter_map(|id| ident(id).ok())
        .filter(|(k, _)| *k == prefix)
        .map(|(_, n)| n)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .context("ID overflow")?;
    let id = if prefix == "S" {
        format!("S-{n:02}")
    } else {
        format!("{prefix}-{n:03}")
    };
    let today = Utc::now().date_naive().to_string();
    let mut v = json!({"id":id,"title":title,"date":today,"status":"draft"});
    if let Some(s) = sprint {
        ensure!(prefix != "S", "sprint cannot reference itself");
        target(&docs, &s, "S")?;
        v["sprint"] = json!(s);
    }
    if let Some(s) = review_trigger {
        ensure!(
            kind == "model-selection" && !s.trim().is_empty(),
            "expected a model review trigger"
        );
        v["review_trigger"] = json!(s);
    }
    if matches!(prefix, "S" | "PRD") {
        ensure!(parent.is_none(), "unexpected parent");
    }
    if matches!(prefix, "SPEC" | "TASK" | "GUARDRAILS") {
        ensure!(parent.is_some(), "{kind} requires --parent");
    }
    let parent = parent.as_deref().unwrap_or("");
    match prefix {
        "S" => {
            v["start"] = json!(today);
            v["end"] = json!(today);
            v["status"] = json!("planning");
        }
        "PRD" => v["children"] = json!([]),
        "SPEC" => {
            target(&docs, parent, "PRD")?;
            v["parent"] = json!(parent);
            v["tasks"] = json!([]);
            v["adrs"] = json!([]);
        }
        "ADR" => {
            v["status"] = json!("proposed");
            v["type"] = json!(if kind == "adr" { "standard" } else { &kind });
            if kind == "model-selection" {
                field(&v, "review_trigger")?;
            }
            if !parent.is_empty() {
                let spec = target(&docs, parent, "SPEC")?;
                v["related_specs"] = json!([parent]);
                v["related_prds"] = json!([field(spec, "parent")?]);
            }
        }
        _ => {
            target(&docs, parent, "SPEC")?;
            v["spec"] = json!(parent);
            if prefix == "TASK" {
                v["depends_on"] = json!([]);
                v["adrs"] = json!([]);
            }
        }
    }
    let body = text.split_once("\n---\n").map_or(text, |(_, s)| s);
    let body = body
        .trim_start()
        .strip_prefix("# ")
        .and_then(|s| s.split_once('\n'))
        .map_or(body, |(_, s)| s);
    let mut body = body
        .replace(&format!("{prefix}-NNN"), &id)
        .replace(&format!("{prefix}-[NNN]"), &id);
    if !parent.is_empty() {
        body = body.replace(
            if prefix == "SPEC" {
                "PRD-NNN"
            } else {
                "SPEC-NNN"
            },
            parent,
        );
    }
    let folder = root.join(dir);
    ensure!(
        folder.canonicalize()?.parent() == Some(root.canonicalize()?.as_path())
            && !folder.is_symlink(),
        "invalid planning directory"
    );
    let file = folder.join(format!("{id}.md"));
    let yaml = serde_yaml_ng::to_string(&v)?;
    bounded(yaml.trim_end(), &file)?;
    write_new(
        &file,
        &format!("---\n{yaml}---\n\n# {id} {title}\n\n<!-- DRAFT -->\n\n{body}"),
    )?;
    outln!("{id}")?;
    Ok(())
}
