//! Repeat a trusted benchmark and record comparable observations without changing source files.
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use stratum_safe_io::outln;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "outputs/autoresearch.jsonl")]
    journal: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// First invocation establishes the baseline. Repeat the same contract for each trial.
    Run {
        #[command(flatten)]
        config: Config,
        #[arg(long)]
        label: String,
        /// Explicit command and arguments. Only the digest is recorded.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    Status,
    Stop,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum Goal {
    Lower,
    Higher,
}
#[derive(Clone, Debug, Parser, PartialEq, Serialize, Deserialize)]
struct Config {
    #[arg(long)]
    metric: String,
    #[arg(long)]
    unit: String,
    #[arg(long, value_enum)]
    goal: Goal,
    #[arg(long,default_value="3",value_parser=clap::value_parser!(u32).range(1..=101))]
    samples: u32,
    #[arg(long,default_value="20",value_parser=clap::value_parser!(u32).range(1..=10000))]
    limit: u32,
    #[arg(long,default_value="120",value_parser=clap::value_parser!(u32).range(1..=86400))]
    seconds: u32,
    /// Track exact input bytes. Repeat for each in-scope file.
    #[arg(long = "file", required = true)]
    files: Vec<PathBuf>,
}
#[derive(Debug, Serialize, Deserialize)]
struct Trial {
    time: String,
    label: String,
    revision: String,
    inputs: String,
    values: Vec<f64>,
    median: f64,
    improved: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Event {
    Start {
        config: Config,
        command_hash: String,
        workspace: PathBuf,
    },
    Measurement(Trial),
    Stop {
        time: String,
    },
}
fn inputs(config: &Config) -> Result<(String, String)> {
    let revision = Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    ensure!(
        revision.status.success(),
        "benchmark requires a Git checkout with a base commit"
    );
    let mut hash = Sha256::new();
    for path in &config.files {
        ensure!(path.is_file(), "missing input {}", path.display());
        let mut digest = Sha256::new();
        std::io::copy(&mut stratum_safe_io::open(path)?, &mut digest)?;
        hash.update(digest.finalize());
    }
    Ok((
        String::from_utf8(revision.stdout)?.trim().to_string(),
        format!("{:x}", hash.finalize()),
    ))
}
fn sample(config: &Config, command: &[String]) -> Result<f64> {
    let mut stdout = tempfile::tempfile()?;
    let status = Command::new("timeout")
        .args(["--kill-after=5s", "--", &format!("{}s", config.seconds)])
        .args(command)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .status()?;
    ensure!(
        status.success(),
        "benchmark failed ({status}), no measurement recorded"
    );
    ensure!(
        stdout.metadata()?.len() <= 65536,
        "expected one short JSON object on stdout"
    );
    use std::io::Seek;
    stdout.rewind()?;
    let mut data = String::new();
    stdout.read_to_string(&mut data)?;
    let v: Value = serde_json::from_str(&data)?;
    v.get(&config.metric)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .context("missing or non-numeric metric")
}

#[derive(Default)]
struct State<'a> {
    best: Option<&'a Trial>,
    trials: u32,
    quiet: u32,
    stopped: bool,
}
impl<'a> State<'a> {
    fn observe(&mut self, t: &'a Trial, goal: Goal) -> Result<()> {
        ensure!(!self.stopped, "event after stop");
        let improved = improvement(self.best, t.median, goal);
        ensure!(improved == t.improved, "inconsistent trial decision");
        if let Some(best) = self.best {
            self.trials += 1;
            if !improved || (best.median - t.median).abs() < best.median.abs() * 0.01 {
                self.quiet += 1;
            } else {
                self.quiet = 0;
            }
        }
        if improved {
            self.best = Some(t);
        }
        Ok(())
    }
    fn reason(&self, limit: u32) -> Option<&'static str> {
        if self.stopped {
            Some("operator")
        } else if self.trials >= limit {
            Some("limit")
        } else if self.quiet >= 3 {
            Some("converged")
        } else {
            None
        }
    }
}
fn improvement(best: Option<&Trial>, value: f64, goal: Goal) -> bool {
    best.is_none_or(|b| match goal {
        Goal::Higher => value > b.median,
        Goal::Lower => value < b.median,
    })
}
fn median(values: &[f64]) -> f64 {
    let mut ordered = values.to_owned();
    ordered.sort_by(f64::total_cmp);
    let i = ordered.len() / 2;
    ordered[i].midpoint(ordered[(ordered.len() - 1) / 2])
}
fn state(events: &[Event]) -> Result<(&Config, State<'_>)> {
    let Some(Event::Start { config, .. }) = events.first() else {
        anyhow::bail!("missing journal header")
    };
    let mut state = State::default();
    for event in &events[1..] {
        match event {
            Event::Measurement(t) => {
                ensure!(
                    !t.values.is_empty()
                        && t.values.len() == config.samples as usize
                        && median(&t.values) == t.median,
                    "invalid sample set"
                );
                state.observe(t, config.goal)?;
            }
            Event::Stop { .. } => state.stopped = true,
            _ => anyhow::bail!("duplicate header"),
        }
    }
    Ok((config, state))
}

fn save(path: &Path, dir: &Path, events: &[Event]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    for event in events {
        serde_json::to_writer(&mut file, event)?;
        writeln!(file)?;
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
fn main() -> Result<()> {
    let Args { journal, action } = Args::parse();
    let dir = journal
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if matches!(action, Action::Run { .. }) {
        fs::create_dir_all(dir)?;
    }
    let lock = stratum_safe_io::open_dir(dir)?;
    // Keep the lock out of child processes. A nested or concurrent writer must not race us.
    lock.try_lock()
        .context("another experiment is active in this directory")?;
    ensure!(!journal.is_symlink(), "journal must not be a symlink");
    let exists = journal.try_exists()?;
    let mut events: Vec<Event> = if exists {
        let text = stratum_safe_io::read_to_string(&journal)?;
        ensure!(text.ends_with('\n'), "truncated journal");
        text.lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?
    } else {
        vec![]
    };
    let now = || Utc::now().to_rfc3339();
    match action {
        Action::Run {
            config,
            label,
            command,
        } => {
            ensure!(
                !label.trim().is_empty()
                    && !config.metric.trim().is_empty()
                    && !config.unit.trim().is_empty(),
                "labels, metrics and units must be named"
            );
            let workspace = std::env::current_dir()?;
            let command_hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&command)?));
            if !exists {
                events.push(Event::Start {
                    config: config.clone(),
                    command_hash: command_hash.clone(),
                    workspace: workspace.clone(),
                });
            }
            ensure!(
                matches!(events.first(),Some(Event::Start{config:c,command_hash:h,workspace:w}) if *c==config&&*h==command_hash&&*w==workspace),
                "benchmark contract changed or missing header"
            );
            let (_, previous) = state(&events)?;
            ensure!(
                previous.reason(config.limit).is_none(),
                "experiment already stopped"
            );
            let before = inputs(&config)?;
            let values = (0..config.samples)
                .map(|_| sample(&config, &command))
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                inputs(&config)? == before,
                "source changed during benchmark"
            );
            let median = median(&values);
            let improved = improvement(previous.best, median, config.goal);
            events.push(Event::Measurement(Trial {
                time: now(),
                label,
                revision: before.0,
                inputs: before.1,
                values,
                median,
                improved,
            }));
            save(&journal, dir, &events)?;
        }
        Action::Stop => {
            let (config, current) = state(&events)?;
            if current.reason(config.limit).is_none() {
                events.push(Event::Stop { time: now() });
                save(&journal, dir, &events)?;
            }
        }
        Action::Status => {}
    }
    let (config, current) = state(&events)?;
    outln!(
        "{}",
        json!({"metric":config.metric,"unit":config.unit,"iterations":current.trials,"best":current.best,"latest":events.iter().rev().find(|e|matches!(e,Event::Measurement(_))),"stopped":current.reason(config.limit)})
    )?;
    Ok(())
}
