//! Private sequential handoffs. The caller chooses who or what performs each step.
mod session;
use anyhow::{ensure, Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use stratum_safe_io::outln;

const LIMIT: usize = 1024 * 1024;
const STATE_LIMIT: usize = 40 * LIMIT;

#[derive(Parser)]
#[command(version)]
enum Action {
    /// Track a single coding session across restarts in a Git checkout.
    Session(session::Args),
    /// Create a new private run. The input and all results are UTF-8.
    Start {
        workflow: PathBuf,
        input: PathBuf,
        state: PathBuf,
    },
    /// List progress and the current checkpoint without disclosing the payload.
    Status { state: PathBuf },
    /// Reserve the next step and emit its complete packet.
    Take {
        state: PathBuf,
        #[arg(long)]
        checkpoint: String,
        #[arg(long)]
        worker: String,
    },
    /// Commit one reviewed result. Use - for stdin.
    Finish {
        state: PathBuf,
        #[arg(long)]
        ticket: String,
        output: PathBuf,
    },
    /// Release an interrupted reservation after reconciling any effects.
    Recover {
        state: PathBuf,
        #[arg(long)]
        ticket: String,
        #[arg(long)]
        reason: String,
    },
    /// Return one previously accepted output verbatim, or the final result.
    Read {
        state: PathBuf,
        #[arg(long)]
        step: Option<String>,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow {
    name: String,
    steps: Vec<Step>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    id: String,
    task: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    worker: String,
    ticket: String,
    output: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recovery {
    index: usize,
    worker: String,
    ticket: String,
    reason: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    run: String,
    workflow: Workflow,
    input: String,
    results: Vec<Record>,
    active: Option<String>,
    recoveries: Vec<Recovery>,
}

fn label(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn text(reader: impl Read, limit: usize) -> Result<String> {
    let mut s = String::new();
    reader.take(limit as u64 + 1).read_to_string(&mut s)?;
    ensure!(
        s.len() <= limit && !s.trim().is_empty() && !s.contains('\0'),
        "empty, binary or oversized input"
    );
    Ok(s)
}
fn regular(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .with_context(|| path.display().to_string())?;
    ensure!(file.metadata()?.is_file(), "regular file required");
    Ok(file)
}
fn payload(path: &Path) -> Result<String> {
    if path == Path::new("-") {
        text(io::stdin().lock(), LIMIT)
    } else {
        text(regular(path)?, LIMIT)
    }
}
impl State {
    fn check(&self) -> Result<()> {
        let mut ids = HashSet::new();
        ensure!(
            self.version == 1 && label(&self.run) && label(&self.workflow.name),
            "invalid workflow or version"
        );
        ensure!(
            (1..=32).contains(&self.workflow.steps.len())
                && self.results.len() <= self.workflow.steps.len()
                && self.recoveries.len() <= 128,
            "invalid history length"
        );
        for step in &self.workflow.steps {
            ensure!(
                label(&step.id)
                    && ids.insert(&step.id)
                    && !step.task.trim().is_empty()
                    && step.task.len() <= 4096,
                "duplicate or invalid step"
            );
        }
        ensure!(
            self.active
                .as_ref()
                .is_none_or(|w| label(w) && self.next().is_some()),
            "invalid reservation"
        );
        Ok(())
    }
    fn next(&self) -> Option<&Step> {
        self.workflow.steps.get(self.results.len())
    }
    fn previous(&self) -> &str {
        self.results.last().map_or(&self.input, |r| &r.output)
    }
    fn digest(&self) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
    fn status(&self) -> Result<Value> {
        Ok(
            json!({"run":self.run,"workflow":self.workflow.name,"completed":self.results.len(),
            "next":self.next().map(|s|&s.id),"worker":self.active,"checkpoint":self.digest()?,
            "recoveries":self.recoveries}),
        )
    }
    fn release(&mut self, ticket: &str) -> Result<String> {
        ensure!(ticket == self.digest()?, "stale or mismatched ticket");
        self.active.take().context("no reserved step")
    }
    fn save(&self, path: &Path, new: bool) -> Result<()> {
        self.check()?;
        save_private(self, path, new)
    }
}
fn save_private(value: &impl Serialize, path: &Path, new: bool) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= STATE_LIMIT, "checkpoint exceeds 40 MiB");
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    if new {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn read_private(path: &Path) -> Result<(File, String)> {
    // Lock the containing directory across read-modify-rename, not the replaced inode.
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let guard = stratum_safe_io::open_dir(parent)?;
    guard.lock()?;
    let f = regular(path)?;
    let meta = f.metadata()?;
    ensure!(
        meta.mode() & 0o077 == 0
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.nlink() == 1,
        "need a private, owned checkpoint"
    );
    Ok((guard, text(f, STATE_LIMIT)?))
}
fn load(path: &Path) -> Result<(File, State)> {
    let (guard, raw) = read_private(path)?;
    let s: State = serde_json::from_str(&raw)?;
    s.check()?;
    Ok((guard, s))
}

fn main() -> Result<()> {
    let action = Action::parse();
    if let Action::Session(args) = action {
        outln!("{}", session::run(args)?)?;
        return Ok(());
    }
    let path = match &action {
        Action::Session(_) => unreachable!(),
        Action::Start {
            workflow,
            input,
            state,
        } => {
            let mut random = [0; 16];
            getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("{e}"))?;
            let s = State {
                version: 1,
                run: format!("{:032x}", u128::from_be_bytes(random)),
                workflow: serde_json::from_str(&text(regular(workflow)?, 256 * 1024)?)?,
                input: payload(input)?,
                results: vec![],
                active: None,
                recoveries: vec![],
            };
            s.save(state, true)?;
            outln!("{}", s.status()?)?;
            return Ok(());
        }
        Action::Status { state }
        | Action::Take { state, .. }
        | Action::Finish { state, .. }
        | Action::Recover { state, .. }
        | Action::Read { state, .. } => state.clone(),
    };
    // Read potentially slow producer output before locking. Recheck the ticket under lock.
    let output = if let Action::Finish { output, .. } = &action {
        Some(payload(output)?)
    } else {
        None
    };
    let (guard, mut s) = load(&path)?;
    let reply = match action {
        Action::Status { .. } => s.status()?,
        Action::Take {
            checkpoint, worker, ..
        } => {
            ensure!(checkpoint == s.digest()?, "stale checkpoint");
            ensure!(
                s.active.is_none() && label(&worker),
                "already reserved or invalid worker"
            );
            let index = s.results.len();
            ensure!(s.next().is_some(), "already complete");
            s.active = Some(worker);
            s.save(&path, false)?;
            json!({"run":s.run,"workflow":s.workflow.name,"index":index,"step":s.next(),"worker":s.active,"ticket":s.digest()?,"input":s.previous()})
        }
        Action::Finish { ticket, .. } => {
            let worker = s.release(&ticket)?;
            s.results.push(Record {
                worker,
                ticket,
                output: output.context("missing output")?,
            });
            s.save(&path, false)?;
            s.status()?
        }
        Action::Recover { ticket, reason, .. } => {
            ensure!(
                !reason.trim().is_empty()
                    && reason.len() <= 512
                    && !reason.chars().any(char::is_control),
                "give a short recovery reason"
            );
            let worker = s.release(&ticket)?;
            s.recoveries.push(Recovery {
                index: s.results.len(),
                worker,
                ticket,
                reason,
            });
            s.save(&path, false)?;
            s.status()?
        }
        Action::Read { step, .. } => {
            let value = if let Some(id) = step {
                let index = s
                    .workflow
                    .steps
                    .iter()
                    .position(|s| s.id == id)
                    .context("unknown step")?;
                &s.results.get(index).context("step unfinished")?.output
            } else {
                ensure!(s.next().is_none(), "workflow incomplete");
                s.previous()
            };
            drop(guard);
            // Standard output keeps back what follows the last newline, and at
            // exit it drops an error: `out!` flushes and reports one.
            stratum_safe_io::out!("{value}")?;
            return Ok(());
        }
        Action::Start { .. } | Action::Session(_) => unreachable!(),
    };
    drop(guard);
    outln!("{reply}")?;
    Ok(())
}
