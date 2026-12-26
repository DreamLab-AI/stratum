//! Single-agent sprint plans. Only an explicit check runs an external validator.
use super::*;
use std::process::{Command, Stdio};
mod tree;
use tree::Tree;

#[derive(clap::Args)]
pub(super) struct Args {
    state: PathBuf,
    /// Latest checkpoint from resume. Required for changes to an existing plan.
    #[arg(long, global = true)]
    at: Option<String>,
    #[command(subcommand)]
    op: Op,
}
#[derive(clap::Subcommand)]
enum Op {
    /// Parse Markdown sections and tasks. Preview writes nothing.
    Init {
        plan: PathBuf,
        #[arg(long, default_value = "add-feature")]
        blueprint: Blueprint,
        #[arg(long)]
        preview: bool,
    },
    /// Show phases, Git drift, next action and recent decisions.
    Resume,
    /// Locate a literal symbol in tracked files. Print paths only.
    Gather {
        symbol: String,
    },
    /// Show the full event journal and sprint scorecard.
    History,
    /// Save a private immutable-by-convention copy at a fresh path.
    Snapshot {
        destination: PathBuf,
    },
    Begin,
    Finish {
        note: String,
    },
    Block {
        reason: String,
    },
    /// Reconcile interrupted work, failed checks or a changed branch.
    Recover {
        reason: String,
    },
    Add {
        task: String,
    },
    Remove {
        id: u32,
        reason: String,
    },
    Journal {
        note: String,
    },
    /// Run one explicitly supplied validation command from the checkout root.
    Check {
        gate: Gate,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    Advance {
        note: String,
    },
}

#[derive(clap::ValueEnum, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
enum Blueprint {
    FixBug,
    AddFeature,
    Experiment,
    ReviewCode,
    Improve,
}
#[derive(clap::ValueEnum, Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Gate {
    Tests,
    Security,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: u32,
    phase: String,
    task: String,
    done: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sprint {
    title: String,
    tasks: Vec<Task>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    time: u64,
    sprint: usize,
    task: Option<u32>,
    action: String,
    note: String,
    tree: String,
    head: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u8,
    run: String,
    blueprint: Blueprint,
    tree: Tree,
    sprints: Vec<Sprint>,
    current: usize,
    serial: u32,
    active: bool,
    blocked: bool,
    checking: Option<Gate>,
    passed: Vec<Gate>,
    failures: u8,
    events: Vec<Event>,
}
fn valid(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
}

fn parse(raw: &str, b: Blueprint) -> Result<(Vec<Sprint>, u32)> {
    let mut sprints = Vec::new();
    let mut id = 0;
    let mut section = None;
    let mut fence = None;
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if let Some(mark) = fence {
            if trimmed.trim_end() == mark {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(&trimmed[..3]);
            continue;
        }
        if let Some(title) = line.strip_prefix("## ") {
            ensure!(
                valid(title) && sprints.len() < 32,
                "invalid sprint heading or more than 32 sprints"
            );
            section = Some(sprints.len());
            sprints.push(Sprint {
                title: title.into(),
                tasks: vec![],
            });
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let sprint = &mut sprints[section.context("place every bullet under a ## heading")?];
            let task = item.strip_prefix("[ ] ").unwrap_or(item);
            ensure!(
                valid(task) && !task.starts_with("[x] ") && !task.starts_with("[X] "),
                "expected a pending task"
            );
            let phase = match b {
                Blueprint::ReviewCode => "review",
                Blueprint::Experiment => "experiment",
                _ => "implement",
            };
            sprint.tasks.push(Task {
                id: 0,
                phase: phase.into(),
                task: task.into(),
                done: false,
            });
        }
    }
    ensure!(
        fence.is_none() && !sprints.is_empty(),
        "expected a structured Markdown plan"
    );
    let planning = match b {
        Blueprint::FixBug => "Reproduce the failure and identify a regression test.",
        Blueprint::AddFeature => "Map the interfaces and agree acceptance tests.",
        Blueprint::Experiment => "Freeze a baseline, metric and stopping rule.",
        Blueprint::ReviewCode => "Identify the comparison revision and affected callers.",
        Blueprint::Improve => "Measure current behaviour and define the invariant to preserve.",
    };
    for s in &mut sprints {
        ensure!(!s.tasks.is_empty(), "each sprint needs a bullet");
        for (phase, title) in [
            ("plan", planning),
            (
                "read",
                "Inspect instructions, recent changes and relevant symbols.",
            ),
        ] {
            s.tasks.insert(
                0,
                Task {
                    id: 0,
                    phase: phase.into(),
                    task: title.into(),
                    done: false,
                },
            );
        }
        for t in &mut s.tasks {
            id += 1;
            t.id = id;
        }
    }
    ensure!(id <= 512, "too many tasks");
    Ok((sprints, id))
}

impl Plan {
    fn next(&self) -> Option<&Task> {
        self.sprints
            .get(self.current)?
            .tasks
            .iter()
            .find(|t| !t.done)
    }
    fn checkpoint(&self) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }
    fn event(&mut self, action: &str, note: &str) -> Result<()> {
        ensure!(
            valid(note) && self.events.len() < 4096,
            "invalid note or event limit reached"
        );
        self.events.push(Event {
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs(),
            sprint: self.current + 1,
            task: self.next().map(|t| t.id),
            action: action.into(),
            note: note.into(),
            tree: self.tree.digest.clone(),
            head: self.tree.head.clone(),
        });
        Ok(())
    }
    fn report(&self, now: &Tree, history: bool) -> Result<Value> {
        let drift = now != &self.tree;
        let complete = self.current == self.sprints.len();
        let next = if complete {
            "complete"
        } else if self.checking.is_some() {
            "inspect check"
        } else if now.branch != self.tree.branch || self.blocked || self.failures >= 3 {
            "recover"
        } else if self.active {
            "continue"
        } else if self.next().is_some() {
            "begin"
        } else if drift || !self.passed.contains(&Gate::Tests) {
            "check tests"
        } else if !self.passed.contains(&Gate::Security) {
            "check security"
        } else {
            "advance"
        };
        let mut out = json!({
            "run":self.run,"checkpoint":self.checkpoint()?,"blueprint":self.blueprint,
            "tree":now,"changed":drift,"saved_head":self.tree.head,"saved_branch":self.tree.branch,
            "completed":self.current,"total":self.sprints.len(),"sprint":self.sprints.get(self.current),
            "active":self.active,"blocked":self.blocked,"checking":self.checking,
            "task":self.next(),"next":next,"validations_current":!drift&&self.passed.len()==2,
            "failures":self.failures,"events":&self.events[self.events.len().saturating_sub(5)..]});
        if history {
            let mut scores = vec![];
            for (i, s) in self.sprints.iter().enumerate() {
                let events: Vec<_> = self.events.iter().filter(|e| e.sprint == i + 1).collect();
                let failures = events.iter().filter(|e| e.action == "failed").count();
                let checks = events.iter().filter(|e| e.action == "check").count();
                let elapsed = events
                    .first()
                    .zip(events.last())
                    .map(|(a, b)| b.time.saturating_sub(a.time));
                scores.push(json!({"title":s.title,"checks":checks,"failed":failures,"first_pass":i<self.current&&failures==0&&checks==2,"elapsed_seconds":elapsed}));
            }
            out["scorecard"] = json!(scores);
            out["events"] = json!(self.events);
            out["plan"] = json!(self.sprints);
        }
        Ok(out)
    }
}

fn load_plan(path: &Path, at: Option<&str>) -> Result<(File, Plan)> {
    let (lock, raw) = read_private(path)?;
    let p: Plan = serde_json::from_str(&raw)?;
    ensure!(
        p.version == 1
            && label(&p.run)
            && p.current <= p.sprints.len()
            && p.serial <= 512
            && p.events.len() <= 4096,
        "invalid session"
    );
    if let Some(expected) = at {
        ensure!(expected == p.checkpoint()?, "stale checkpoint");
    }
    Ok((lock, p))
}

pub(super) fn run(args: Args) -> Result<Value> {
    let Args { state, op, at } = args;
    if let Op::Init {
        plan,
        blueprint,
        preview,
    } = op
    {
        let (sprints, serial) = parse(&payload(&plan)?, blueprint)?;
        if preview {
            return Ok(json!({"blueprint":blueprint,"sprints":sprints}));
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut p = Plan {
            version: 1,
            run: format!("{:032x}", u128::from_be_bytes(bytes)),
            tree: tree::current(&state)?,
            blueprint,
            sprints,
            serial,
            current: 0,
            active: false,
            blocked: false,
            checking: None,
            passed: vec![],
            failures: 0,
            events: vec![],
        };
        p.event("init", "Created plan")?;
        save_private(&p, &state, true)?;
        return p.report(&p.tree, false);
    }
    let reading = matches!(
        op,
        Op::Resume | Op::Gather { .. } | Op::History | Op::Snapshot { .. }
    );
    ensure!(reading || at.is_some(), "supply --at from resume");
    let (lock, mut p) = load_plan(&state, at.as_deref())?;
    let now = tree::current(&state)?;
    ensure!(now.root == p.tree.root, "wrong checkout");
    if let Op::Gather { symbol } = op {
        return tree::gather(&symbol);
    }
    if reading {
        let mut out = p.report(&now, matches!(op, Op::History))?;
        if let Op::Snapshot { destination } = op {
            ensure!(
                tree::current(&destination)? == now,
                "checkout changed during snapshot"
            );
            save_private(&p, &destination, true)?;
        }
        out["git"] = tree::context()?;
        return Ok(out);
    }
    ensure!(p.current < p.sprints.len(), "session complete");
    let recover = matches!(op, Op::Recover { .. });
    ensure!(
        recover || (p.checking.is_none() && !p.blocked && p.failures < 3),
        "reconcile with recover"
    );
    ensure!(
        recover || now.branch == p.tree.branch,
        "branch changed, reconcile with recover"
    );
    if now != p.tree {
        p.passed.clear();
    }
    p.tree = now;
    match op {
        Op::Begin => {
            ensure!(
                !p.active && p.next().is_some(),
                "no pending task or already active"
            );
            p.event("begin", "Started task")?;
            p.active = true;
        }
        Op::Finish { note } => {
            ensure!(p.active, "no active task");
            p.event("finish", &note)?;
            p.sprints[p.current]
                .tasks
                .iter_mut()
                .find(|t| !t.done)
                .context("missing task")?
                .done = true;
            p.active = false;
        }
        Op::Block { reason } => {
            ensure!(p.active, "no active task");
            p.event("block", &reason)?;
            p.blocked = true;
        }
        Op::Recover { reason } => {
            p.event("recover", &reason)?;
            p.active = false;
            p.blocked = false;
            p.checking = None;
            p.passed.clear();
            p.failures = 0;
        }
        Op::Add { task } => {
            ensure!(p.serial < 512, "task limit reached");
            p.event("add", &task)?;
            p.serial += 1;
            p.sprints[p.current].tasks.push(Task {
                id: p.serial,
                phase: "follow-up".into(),
                task,
                done: false,
            });
            p.passed.clear();
        }
        Op::Remove { id, reason } => {
            ensure!(!p.active, "finish or recover the active task");
            let tasks = &mut p.sprints[p.current].tasks;
            let index = tasks
                .iter()
                .position(|t| t.id == id && !t.done)
                .context("unknown or completed task")?;
            ensure!(
                index >= 2 && tasks.len() > 3,
                "keep preparation and at least one task"
            );
            let old = tasks.remove(index);
            p.event("remove", &format!("{} {} ({reason})", old.id, old.task))?;
        }
        Op::Journal { note } => p.event("journal", &note)?,
        Op::Advance { note } => {
            ensure!(
                p.next().is_none()
                    && p.passed.contains(&Gate::Tests)
                    && p.passed.contains(&Gate::Security),
                "finish tasks and pass both checks on this tree"
            );
            p.event("advance", &note)?;
            p.current += 1;
            p.passed.clear();
            p.failures = 0;
        }
        Op::Check { gate, command } => {
            ensure!(p.next().is_none(), "finish all tasks before validation");
            let title = format!(
                "{} {}",
                match gate {
                    Gate::Tests => "tests",
                    Gate::Security => "security",
                },
                command.first().context("missing command")?
            );
            let title = format!(
                "{title} argv-sha256={:x}",
                Sha256::digest(serde_json::to_vec(&command)?)
            );
            ensure!(title.len() <= 3800, "command name too long");
            p.passed.retain(|g| g != &gate);
            p.event("check", &title)?;
            p.checking = Some(gate);
            let ticket = p.checkpoint()?;
            save_private(&p, &state, false)?;
            drop(lock);
            // Never execute plan text. The caller supplies a direct argv for this invocation.
            let status = Command::new(&command[0])
                .args(&command[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::from(io::stderr()))
                .status();
            let (_guard, mut p) = load_plan(&state, Some(&ticket))?;
            let stable = tree::current(&state)? == p.tree;
            p.checking = None;
            let ok = status.as_ref().is_ok_and(|s| s.success()) && stable;
            if ok {
                p.passed.push(gate);
            } else {
                p.failures += 1;
                if !stable {
                    p.passed.clear();
                }
            }
            let outcome = status.map_or_else(|_| "start error".to_owned(), |s| s.to_string());
            p.event(
                if ok { "passed" } else { "failed" },
                &format!("{title} {outcome} unchanged={stable}"),
            )?;
            save_private(&p, &state, false)?;
            ensure!(ok, "validation failed or checkout changed, inspect resume");
            return p.report(&p.tree, false);
        }
        _ => unreachable!(),
    }
    save_private(&p, &state, false)?;
    p.report(&p.tree, false)
}
