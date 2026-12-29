//! Bind a local research artefact, source snapshots and a claim ledger to a Markdown record.
use anyhow::{ensure, Context, Result};
use chrono::NaiveDate;
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use stratum_safe_io::outln;

#[derive(Parser)]
struct Args {
    action: Action,
    artifact: PathBuf,
    /// Reviewed JSON ledger. Snapshot paths are relative to this file.
    ledger: PathBuf,
    /// Override the adjacent .provenance.md file.
    #[arg(long)]
    record: Option<PathBuf>,
}
#[derive(Clone, ValueEnum)]
enum Action {
    Record,
    Check,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    title: String,
    date: NaiveDate,
    author: String,
    method: String,
    confidence: String,
    sources: Vec<Source>,
    claims: Vec<Claim>,
    limitations: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    id: String,
    title: String,
    location: String,
    accessed: NaiveDate,
    kind: String,
    status: String,
    confidence: String,
    snapshot: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    claim: String,
    sources: Vec<String>,
    method: String,
    status: String,
}

fn hash(path: &Path) -> Result<String> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "expected a regular file"
    );
    let mut digest = Sha256::new();
    std::io::copy(&mut stratum_safe_io::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}
fn field(s: &str) -> Result<String> {
    ensure!(
        !s.trim().is_empty() && !s.chars().any(char::is_control),
        "expected nonempty single-line text"
    );
    let mut out = String::new();
    for c in s.chars() {
        if "\\|*[]`_<>!&#".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}
fn confidence(s: &str) -> Result<&str> {
    ensure!(
        matches!(s, "high" | "medium" | "low"),
        "unsupported confidence"
    );
    Ok(s)
}
fn render(artifact: &Path, ledger: &Path) -> Result<String> {
    let raw = stratum_safe_io::read(ledger)?;
    let data: Ledger = serde_json::from_slice(&raw)?;
    let root = ledger
        .canonicalize()?
        .parent()
        .context("ledger directory")?
        .to_owned();
    ensure!(
        !data.sources.is_empty() && !data.claims.is_empty(),
        "need sources and claims"
    );
    let mut text=format!("# Provenance for {}\n\nRecorded on {} by {}\n\nMethod — {}\n\nOverall confidence — {}\n\nArtefact — {}\n\nArtefact SHA-256 `{}`\n\nLedger SHA-256 `{:x}`\n\n",field(&data.title)?,data.date,field(&data.author)?,field(&data.method)?,confidence(&data.confidence)?,field(artifact.file_name().and_then(|n|n.to_str()).context("artefact name")?)?,hash(artifact)?,Sha256::digest(&raw));
    text.push_str("## Source chain\n\n| ID | Source | Location | Accessed | Kind | Status | Confidence | Snapshot | SHA-256 |\n|---|---|---|---|---|---|---|---|---|\n");
    let mut sources = BTreeMap::new();
    let mut counts = BTreeMap::new();
    for s in &data.sources {
        ensure!(
            s.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !s.id.is_empty()
                && sources.insert(&s.id, s).is_none(),
            "invalid or duplicate source ID"
        );
        ensure!(s.accessed <= data.date, "access after record date");
        ensure!(
            matches!(s.kind.as_str(), "primary" | "secondary" | "self-reported"),
            "unknown source kind"
        );
        ensure!(
            matches!(
                s.status.as_str(),
                "verified" | "archived" | "dead" | "redirect" | "rejected" | "unverified"
            ),
            "unknown source status"
        );
        let (path, digest) = if let Some(file) = &s.snapshot {
            ensure!(
                file.components().all(|c| matches!(c, Component::Normal(_))),
                "snapshot must be relative to the ledger"
            );
            let path = root.join(file);
            ensure!(
                path.canonicalize()?.starts_with(&root),
                "snapshot leaves the ledger directory"
            );
            (
                field(file.to_str().context("snapshot name")?)?,
                hash(&path)?,
            )
        } else {
            ("none".into(), "none".into())
        };
        let group = match s.status.as_str() {
            "rejected" | "dead" => "rejected",
            "redirect" | "unverified" => "unresolved",
            _ => s.kind.as_str(),
        };
        *counts.entry(group).or_insert(0usize) += 1;
        writeln!(
            text,
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            s.id,
            field(&s.title)?,
            field(&s.location)?,
            s.accessed,
            s.kind,
            s.status,
            confidence(&s.confidence)?,
            path,
            digest
        )?;
    }
    text.push_str(
        "\n## Verification log\n\n| Claim | Sources | Method | Status |\n|---|---|---|---|\n",
    );
    for c in &data.claims {
        ensure!(
            matches!(c.status.as_str(), "PASS" | "CAUTION" | "FAIL"),
            "unknown claim status"
        );
        ensure!(
            !c.sources.is_empty()
                && c.sources.iter().collect::<BTreeSet<_>>().len() == c.sources.len(),
            "missing or repeated claim sources"
        );
        for id in &c.sources {
            let src = sources.get(id).context("unknown claim source")?;
            ensure!(
                c.status != "PASS" || matches!(src.status.as_str(), "verified" | "archived"),
                "passing claim cites unresolved or rejected evidence"
            );
        }
        writeln!(
            text,
            "| {} | {} | {} | {} |",
            field(&c.claim)?,
            c.sources.join(", "),
            field(&c.method)?,
            c.status
        )?;
    }
    text.push_str("\n## Evidence quality\n\n");
    for group in [
        "primary",
        "secondary",
        "self-reported",
        "rejected",
        "unresolved",
    ] {
        writeln!(text, "- {group} — {}", counts.get(group).unwrap_or(&0))?;
    }
    writeln!(text,"\n## Limitations\n\n{}\n\nSource judgements come from the reviewer. This record checks local integrity only.",field(&data.limitations)?)?;
    Ok(text)
}
fn main() -> Result<()> {
    let args = Args::parse();
    let record = args
        .record
        .unwrap_or_else(|| args.artifact.with_extension("provenance.md"));
    let text = render(&args.artifact, &args.ledger)?;
    match args.action {
        Action::Record => {
            let mut tmp =
                tempfile::NamedTempFile::new_in(record.parent().context("record directory")?)?;
            tmp.write_all(text.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&record)?;
        }
        Action::Check => ensure!(
            stratum_safe_io::read_to_string(&record)? == text,
            "record differs from the current artefact, ledger or source snapshots"
        ),
    }
    outln!("{}", record.display())?;
    Ok(())
}
