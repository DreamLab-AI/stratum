//! Local ontology evidence, citation labels and approved member-host refreshes.
mod published;
mod refresh;
use anyhow::{anyhow, ensure, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use stratum_safe_io::outln;
use tokio::{io::AsyncReadExt, process::Command};

#[derive(Parser)]
#[command(
    version,
    about = "Read ontology evidence, label graph replies or refresh approved class suggestions"
)]
struct Options {
    /// Explicit corpus root for queries against the working tree.
    #[arg(long)]
    repo: Option<PathBuf>,
    /// Last published build marker, separate from the working tree.
    #[arg(long)]
    generation: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Find up to five seeds and expand authored relations one hop.
    Ask {
        #[arg(allow_hyphen_values = true)]
        query: String,
    },
    Search {
        #[arg(allow_hyphen_values = true)]
        query: String,
        #[arg(long)]
        fuzzy: bool,
    },
    Get {
        id: String,
    },
    /// Preview one private shared_chat request. No network or vault writes.
    Condense {
        build: PathBuf,
        iri: String,
        #[arg(long)]
        revision: u64,
    },
    /// Preview a limited refresh for a private member directory.
    RefreshPlan(refresh::Options),
    /// Run one approved refresh or recheck its completed receipts without signing.
    Refresh {
        state: PathBuf,
        #[arg(long, conflicts_with = "check", required_unless_present = "check")]
        approve: Option<String>,
        #[arg(long)]
        check: Option<String>,
    },
    /// Preview selected suggestions as expiring team notes. No signing.
    TeamPlan(refresh::team::Selection),
    /// Share a separately approved selection or check its receipts offline.
    TeamShare {
        state: PathBuf,
        #[arg(long, conflicts_with = "check", required_unless_present = "check")]
        approve: Option<String>,
        #[arg(long)]
        check: Option<String>,
    },
    /// List a page of classes from a published build index.
    Classes {
        build: PathBuf,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Filter by published title, label, IRI or reviewed synonym.
        #[arg(long)]
        query: Option<String>,
        /// Include a saved shared_chat response, repeat for more classes.
        #[arg(long, requires = "revision")]
        reply: Vec<PathBuf>,
        #[arg(long, requires = "reply")]
        revision: Option<u64>,
    },
    /// List direct asserted children. No inferred edges.
    Tree {
        id: String,
    },
    Ground {
        #[arg(num_args=1..=25,required=true)]
        names: Vec<String>,
    },
    Validate,
    /// Label an ontology-tools reply, with or without the CLI output wrapper.
    Label {
        file: PathBuf,
    },
    /// Resolve a call-id:label against the original saved envelope.
    Resolve {
        file: PathBuf,
        reference: String,
    },
}

const MAX: u64 = 1_048_576;

fn load(path: &Path) -> Result<Value> {
    load_within(path, MAX)
}

/// Read a JSON file of at most `max` bytes. A build's generation marker
/// lists every artefact, so it needs a larger allowance than a reply does.
fn load_within(path: &Path, max: u64) -> Result<Value> {
    let f = stratum_safe_io::open(path)?;
    ensure!(
        f.metadata()?.is_file() && f.metadata()?.len() <= max,
        "expected small file"
    );
    // Read the whole file first: parsing straight from the file costs one
    // system call for every byte.
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(f, max + 1), &mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "expected small file");
    Ok(serde_json::from_slice(&bytes)?)
}

async fn run(mut cmd: Command) -> Result<(bool, Vec<u8>)> {
    let mut child = cmd
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = vec![];
    child
        .stdout
        .take()
        .unwrap()
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() <= MAX as usize, "output limit exceeded");
    Ok((child.wait().await?.success(), bytes))
}

async fn query(root: &Path, args: &[&str]) -> Result<Value> {
    let mut cmd = Command::new("ontomark");
    cmd.arg("--repo").arg(root).arg("--json").args(args);
    let (success, bytes) = run(cmd).await?;
    let v: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        success || (args[0] == "validate" && v["knowledge"].is_object()),
        "ontomark failed"
    );
    Ok(v)
}

fn entities(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| anyhow!("expected records"))
}

async fn local(root: &Path, action: &Action) -> Result<(&'static str, Value)> {
    let (v, has) = match action {
        Action::Search { query: term, fuzzy } => {
            // One argument, so a term that starts with a dash is still a term.
            let term = format!("--query={term}");
            let mut args = vec!["find", &term, "--limit", "12"];
            if *fuzzy {
                args.push("--fuzzy");
            }
            let v = query(root, &args).await?;
            let has = !entities(&v)?.is_empty();
            (v, has)
        }
        Action::Ask { query: term } => {
            let seed_query = format!("--query={term}");
            let seeds = query(root, &["find", &seed_query, "--limit", "5"]).await?;
            let ids = entities(&seeds)?
                .iter()
                .map(|r| r["id"].as_str().ok_or_else(|| anyhow!("missing seed")))
                .collect::<Result<Vec<_>>>()?;
            if ids.is_empty() {
                return Ok(("silent", json!({"seeds":[],"expanded":[]})));
            }
            ensure!(ids.len() <= 5, "too many seeds");
            let budget = (12 - ids.len()).to_string();
            let mut args = vec![
                "retrieve",
                "--expand",
                "is-a=1,requires=1,enables=1,part-of=1",
                "--max-documents",
                &budget,
                "--",
            ];
            args.extend(ids);
            let v = query(root, &args).await?;
            ensure!(
                entities(&v["seeds"])?.len() + entities(&v["expanded"])?.len() <= 12,
                "document budget exceeded"
            );
            let has = !entities(&v["seeds"])?.is_empty();
            (v, has)
        }
        Action::Get { id } => {
            let v = query(root, &["retrieve", "--max-documents", "11", "--", id]).await?;
            let has = !entities(&v["seeds"])?.is_empty();
            (v, has)
        }
        Action::Tree { id } => {
            let mut v = query(root, &["tree", "--depth", "1", "--", id]).await?;
            ensure!(v["id"].is_string(), "missing root");
            let mut has = false;
            if let Some(children) = v["children"].as_array_mut() {
                has = !children.is_empty();
                if children.len() > 25 {
                    children.truncate(25);
                    v["truncated"] = json!(true);
                }
            }
            (v, has)
        }
        Action::Ground { names } => {
            let mut args = vec!["ground", "--"];
            args.extend(names.iter().map(String::as_str));
            let v = query(root, &args).await?;
            let has = !entities(&v["grounded"])?.is_empty();
            (v, has)
        }
        Action::Validate => {
            let v = query(root, &["validate"]).await?;
            ensure!(v["knowledge"].is_object(), "missing validation report");
            (v, true)
        }
        _ => unreachable!(),
    };
    Ok((if has { "answered" } else { "silent" }, v))
}

fn references(v: &Value) -> Vec<Value> {
    let mut refs = vec![];
    let mut add = |kind: &str, item: &Value, via: &str| {
        let id = item
            .as_str()
            .or_else(|| item["id"].as_str())
            .or_else(|| item["iri"].as_str());
        if let Some(id) = id {
            let label = format!("{kind}{}", refs.len() + 1);
            refs.push(json!({"label":label,"id":id,"via":item["via"].as_str().unwrap_or(via)}));
        }
    };
    for row in v.as_array().into_iter().flatten() {
        add("E", row, "match");
    }
    for (key, kind, via) in [
        ("seeds", "E", "seed"),
        ("expanded", "E", "expanded"),
        ("grounded", "E", "grounded"),
        ("candidates", "E", "candidate"),
        ("children", "N", "child"),
        ("is_a", "N", "is-a"),
        ("ancestors", "N", "ancestor"),
        ("backlinks", "N", "backlink"),
        ("path", "P", "step"),
    ] {
        for item in v[key].as_array().into_iter().flatten() {
            add(kind, item, via);
        }
    }
    for relation in v["relations"].as_array().into_iter().flatten() {
        for target in relation["targets"].as_array().into_iter().flatten() {
            add(
                "N",
                target,
                relation["predicate"].as_str().unwrap_or("related"),
            );
        }
    }
    for row in v["rows"].as_array().into_iter().flatten() {
        for cell in row.as_array().into_iter().flatten() {
            if cell.as_str().is_some_and(|s| {
                s.starts_with("urn:") || s.starts_with("http://") || s.starts_with("https://")
            }) {
                add("S", cell, "row");
            }
        }
    }
    refs
}

fn label(mut envelope: Value) -> Result<Value> {
    ensure!(
        envelope["source"].is_string()
            && envelope.get("result").is_some()
            && matches!(
                envelope["grounding"].as_str(),
                Some("answered" | "silent" | "degraded" | "contradicted")
            ),
        "invalid evidence"
    );
    let mut refs = references(&envelope["result"]);
    envelope["refs_truncated"] = json!(refs.len() > 25);
    refs.truncate(25);
    envelope["refs"] = json!(refs);
    envelope.as_object_mut().unwrap().remove("call_id");
    let hash = Sha256::digest(serde_json::to_vec(&envelope)?);
    envelope["call_id"] = json!(format!("c-{}", &format!("{hash:x}")[..24]));
    Ok(envelope)
}

async fn read_local(root: &Path, opt: &Options) -> Result<Value> {
    let root = root.canonicalize()?;
    ensure!(root.is_dir(), "missing vault");
    let (state, v) = local(&root, &opt.action).await?;
    let mut git = Command::new("git");
    git.arg("-C").arg(&root).args(["rev-parse", "HEAD"]);
    let commit = run(git)
        .await
        .ok()
        .filter(|r| r.0)
        .map(|r| String::from_utf8_lossy(&r.1).trim().to_owned());
    let marker = opt
        .generation
        .as_deref()
        .map(|path| load_within(path, 64 * MAX))
        .transpose()?
        .unwrap_or(Value::Null);
    let version = marker["version_iri"]
        .as_str()
        .or_else(|| marker["versionIRI"].as_str());
    let generation = json!({"basis":"working tree, possibly modified","working_tree_commit":commit,"last_build":{"id":marker["id"],"content_digest":marker["content_digest"],"version_iri":version,"ontology_digest":marker["ontology_digest"]}});
    label(json!({"source":"ontomark","grounding":state,"generation":generation,"result":v}))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let opt = Options::parse();
    let out = match &opt.action {
        Action::TeamPlan(selection) => selection.preview().await?,
        Action::TeamShare {
            state,
            approve,
            check,
        } => refresh::team::share(state, approve.as_deref(), check.as_deref()).await?,
        Action::RefreshPlan(options) => options.preview()?,
        Action::Refresh {
            state,
            approve,
            check,
        } => refresh::tick(state, approve.as_deref(), check.as_deref()).await?,
        Action::Condense {
            build,
            iri,
            revision,
        } => published::Index::open(build)?.preview(iri, *revision)?,
        Action::Classes {
            build,
            offset,
            query,
            reply,
            revision,
        } => published::Index::open(build)?.page(*offset, query.as_deref(), reply, *revision)?,
        Action::Label { file } => {
            let v = load(file)?;
            label(v.get("output").cloned().unwrap_or(v))?
        }
        Action::Resolve { file, reference } => {
            // Accept the saved reply with or without the CLI wrapper, as `label` does.
            let v = load(file)?;
            let v = label(v.get("output").cloned().unwrap_or(v))?;
            let (call, key) = reference
                .split_once(':')
                .ok_or_else(|| anyhow!("expected call-id:label"))?;
            ensure!(
                v["call_id"] == call,
                "reference belongs to a different result"
            );
            let item = entities(&v["refs"])?
                .iter()
                .find(|r| r["label"] == key)
                .ok_or_else(|| anyhow!("unknown label"))?;
            let id = item["id"]
                .as_str()
                .ok_or_else(|| anyhow!("invalid evidence"))?;
            ensure!(!id.chars().any(char::is_control), "unprintable id");
            outln!("{id}")?;
            return Ok(());
        }
        _ => {
            let root = opt
                .repo
                .as_deref()
                .ok_or_else(|| anyhow!("supply --repo"))?;
            let result =
                tokio::time::timeout(Duration::from_secs(15), read_local(root, &opt)).await;
            match result {
                Ok(Ok(e)) if serde_json::to_vec(&e)?.len() <= MAX as usize => e,
                _ => {
                    json!({"grounding":"degraded","source":"ontomark","generation":null,"result":null,"note":"Check the vault, tool version, arguments, 15 second deadline and 1 MiB output limit."})
                }
            }
        }
    };
    outln!("{out}")?;
    Ok(())
}
