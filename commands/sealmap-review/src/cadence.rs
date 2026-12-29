//! Offline review rotation. Only a digest-bound disposition advances the ledger.
use super::*;
use std::{collections::BTreeMap, io::Read, os::unix::fs::PermissionsExt};
use stratum_safe_io::outln;

#[derive(Args)]
pub(super) struct Queue {
    /// Trusted corpus directory or its full local index report.
    corpus: PathBuf,
    /// Existing private directory dedicated to this corpus.
    ledger: PathBuf,
    /// Permit evidence from another checked-out repository.
    #[arg(long)]
    allow_root: Vec<PathBuf>,
    /// Digest printed for the first topic after review.
    #[arg(long, requires_all=["outcome","notes"])]
    complete: Option<String>,
    #[arg(long, requires = "complete", value_enum)]
    outcome: Option<Outcome>,
    /// Local review notes or findings to bind by digest.
    #[arg(long, requires = "complete")]
    notes: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Clone, Copy, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Confirmed,
    Contradicted,
    Inconclusive,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    repo_root: PathBuf,
    root: PathBuf,
    partial: bool,
    errors: Vec<String>,
    topics: Vec<Topic>,
}
#[derive(Deserialize)]
struct Topic {
    file: PathBuf,
    sha256: String,
    sources: Vec<String>,
    governing: Vec<String>,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    topic: PathBuf,
    sha256: String,
    evidence: BTreeMap<PathBuf, String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    round: u64,
    previous: String,
    corpus: PathBuf,
    snapshot: Snapshot,
    outcome: Outcome,
    notes: PathBuf,
    notes_sha256: String,
    completed_unix: u64,
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "expected bounded file {}",
        path.display()
    );
    let mut bytes = Vec::new();
    stratum_safe_io::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "file grew during read");
    Ok(bytes)
}

fn snapshot(
    t: Topic,
    root: &Path,
    roots: &[PathBuf],
    cache: &mut BTreeMap<PathBuf, String>,
) -> Result<Snapshot> {
    ensure!(t.file.is_relative(), "absolute topic");
    let topic = root.join(t.file).canonicalize()?;
    ensure!(topic.starts_with(root), "topic outside corpus");
    ensure!(
        hash(read(&topic, 4 << 20)?) == t.sha256,
        "stale index for {}",
        topic.display()
    );
    let mut evidence = BTreeMap::new();
    for name in t
        .sources
        .iter()
        .map(|s| s.split(':').next().unwrap())
        .chain(t.governing.iter().map(|s| s.split('#').next().unwrap()))
    {
        ensure!(Path::new(name).is_relative(), "absolute evidence path");
        let file = roots[0]
            .join(name)
            .canonicalize()
            .with_context(|| format!("resolve {name}"))?;
        ensure!(
            roots.iter().any(|r| file.starts_with(r)),
            "outside approved roots: {name}"
        );
        if !cache.contains_key(&file) {
            cache.insert(file.clone(), hash(read(&file, 32 << 20)?));
        }
        evidence.insert(file.clone(), cache[&file].clone());
    }
    Ok(Snapshot {
        topic,
        sha256: t.sha256,
        evidence,
    })
}

fn load(input: &Path) -> Result<Report> {
    let input = input.canonicalize()?;
    if !input.is_dir() {
        return Ok(serde_json::from_slice(&read(&input, 32 << 20)?)?);
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("index.json");
    let status = Command::new("stratum-diagram-index")
        .arg(&input)
        .args(["--check", "--report"])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .context("run stratum-diagram-index")?;
    ensure!(status.success(), "diagram index failed");
    let report: Report = serde_json::from_slice(&read(&path, 32 << 20)?)?;
    ensure!(report.root == input, "wrong corpus in index");
    Ok(report)
}

pub(super) fn run(q: Queue) -> Result<()> {
    let report = load(&q.corpus)?;
    ensure!(
        !report.partial && report.errors.is_empty() && (1..=4096).contains(&report.topics.len()),
        "require a complete, error-free index"
    );
    let root = report.root.canonicalize()?;
    let mut roots = vec![report.repo_root.canonicalize()?];
    ensure!(root.starts_with(&roots[0]), "corpus outside repository");
    for extra in q.allow_root {
        roots.push(extra.canonicalize()?);
    }
    let meta = fs::symlink_metadata(&q.ledger)?;
    ensure!(
        meta.is_dir() && meta.permissions().mode() & 0o077 == 0,
        "use a private ledger directory"
    );
    let lock = stratum_safe_io::open_dir(&q.ledger)?;
    lock.try_lock().context("review ledger busy")?;
    let mut files = fs::read_dir(&q.ledger)?
        .map(|e| e.map(|f| f.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    let round = files.len() as u64 + 1;
    let mut latest = BTreeMap::new();
    let mut previous = String::new();
    for (i, path) in files.iter().enumerate() {
        let n = i as u64 + 1;
        ensure!(
            *path == q.ledger.join(format!("{n:012}.json")),
            "unexpected file or gap in ledger"
        );
        let bytes = read(path, 8 << 20)?;
        let receipt: Receipt = serde_json::from_slice(&bytes)?;
        ensure!(
            receipt.round == n && receipt.previous == previous && receipt.corpus == root,
            "invalid receipt chain"
        );
        previous = hash(bytes);
        latest.insert(receipt.snapshot.topic.clone(), receipt);
    }
    let mut cache = BTreeMap::new();
    let mut ranked = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for t in report.topics {
        let s = snapshot(t, &root, &roots, &mut cache)?;
        ensure!(seen.insert(s.topic.clone()), "duplicate topic");
        let old = latest.get(&s.topic);
        let mut changed = vec![];
        if let Some(last) = old {
            let before = &last.snapshot;
            if before.sha256 != s.sha256 {
                changed.push(s.topic.clone());
            }
            for file in before.evidence.keys().chain(s.evidence.keys()) {
                if before.evidence.get(file) != s.evidence.get(file) {
                    changed.push(file.clone());
                }
            }
            changed.sort();
            changed.dedup();
        }
        let reason = if old.is_none() {
            "new"
        } else if !changed.is_empty() {
            "changed"
        } else {
            "rotation"
        };
        // Reserve every third slot for oldest-first coverage under sustained churn.
        let rank = if round.is_multiple_of(3) || reason == "changed" {
            0
        } else {
            1
        };
        let last = old.map_or(0, |r| r.round);
        ranked.insert((rank,last,s.topic.clone()),(s,json!({"reason":reason,"last_round":last,"changed":changed,"last_outcome":old.map(|r|r.outcome)})));
    }
    let (first, _) = ranked.first_key_value().unwrap().1;
    let digest = hash(serde_json::to_vec(&(
        "sealmap-review-v1",
        round,
        &previous,
        &root,
        first,
    ))?);
    if let Some(approved) = q.complete {
        ensure!(
            approved == digest,
            "queue or evidence changed, review again"
        );
        let notes = q.notes.context("missing notes")?.canonicalize()?;
        let content = read(&notes, 4 << 20)?;
        ensure!(
            !std::str::from_utf8(&content)?.trim().is_empty(),
            "empty review notes"
        );
        let receipt = Receipt {
            round,
            previous,
            corpus: root,
            snapshot: ranked.pop_first().unwrap().1 .0,
            outcome: q.outcome.context("missing outcome")?,
            notes,
            notes_sha256: hash(content),
            completed_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        };
        let bytes = serde_json::to_vec_pretty(&receipt)?;
        ensure!(bytes.len() <= 8 << 20, "receipt too large");
        let mut tmp = tempfile::NamedTempFile::new_in(&q.ledger)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(q.ledger.join(format!("{round:012}.json")))?;
        lock.sync_all()?;
        outln!("{}", json!({"recorded":round,"sha256":hash(bytes)}))?;
    } else {
        let queue: Vec<_> = ranked
            .iter()
            .map(|((_, _, topic), (_, info))| json!({"topic":topic,"review":info}))
            .collect();
        outln!(
            "{}",
            serde_json::to_string_pretty(
                &json!({"round":round,"digest":digest,"next":first,"queue":queue})
            )?
        )?;
    }
    Ok(())
}
