//! Frozen, replicated skill comparisons. Only training trajectories go to the author.
use anyhow::{ensure, Context, Result};
use clap::Parser;
use pairwise_gate::{Evidence, Outcome, Pairing, Policy, SignTest, Verdict};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Read, Seek, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Parser)]
enum Action {
    /// Freeze the seed, target program and three disjoint panels.
    Freeze {
        spec: PathBuf,
        target: PathBuf,
        dir: PathBuf,
    },
    /// Measure the seed and write a training-only author packet.
    Train {
        dir: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Bind one or two proposed edits to the same training evidence.
    Stage { dir: PathBuf, edits: PathBuf },
    /// Compare on validation items and prepare the held-out review plans.
    Validate {
        dir: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Run the frozen held-out panel once for all variants.
    Test {
        dir: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Recompute the held-out comparison from the retained observations.
    Report {
        dir: PathBuf,
        #[arg(long)]
        receipt: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    input: Value,
    expected: BTreeMap<String, Value>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    series: String,
    seed: String,
    replicates: usize,
    timeout_seconds: u64,
    max_calls: usize,
    train: Vec<Item>,
    validation: Vec<Item>,
    test: Vec<Item>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    spec: Spec,
    target: PathBuf,
    program_sha256: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    answer: BTreeMap<String, Value>,
    trace: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: String,
    hypothesis: String,
    allocation: String,
    anchor: Option<String>,
    replacement: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edits {
    packet: String,
    edits: Vec<Edit>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    plan: String,
    proposal: Edits,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    validation: String,
    stage: String,
    selected: String,
    plans: Vec<Value>,
}
type Variants = BTreeMap<String, String>;
type Observations = BTreeMap<String, Vec<Vec<Option<Attempt>>>>;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    run: String,
    observations: Observations,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "regular files only");
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "file too large");
    Ok(bytes)
}
fn write(path: &Path, bytes: &[u8], mode: u32) -> Result<String> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(hash(bytes))
}
fn save(dir: &Path, file: &str, body: &impl Serialize) -> Result<String> {
    write(&dir.join(file), &serde_json::to_vec_pretty(body)?, 0o600)
}
fn load<T: serde::de::DeserializeOwned>(dir: &Path, file: &str, digest: &str) -> Result<T> {
    let bytes = read(&dir.join(file), 64 << 20)?;
    ensure!(hash(&bytes) == digest, "changed {file}");
    Ok(serde_json::from_slice(&bytes)?)
}
fn word(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
}
fn prose(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 240 && !s.chars().any(char::is_control)
}
fn check(s: &Spec) -> Result<()> {
    ensure!(
        word(&s.series) && !s.seed.trim().is_empty() && s.seed.len() <= 65536,
        "invalid series or seed"
    );
    ensure!(
        matches!(s.replicates, 3 | 5 | 7 | 9) && (1..=600).contains(&s.timeout_seconds),
        "use 3, 5, 7 or 9 trials and a timeout of 1 to 600 seconds"
    );
    let mut ids = HashSet::new();
    let mut items = HashSet::new();
    for split in [&s.train, &s.validation, &s.test] {
        ensure!(
            (1..=24).contains(&split.len()),
            "each split needs 1 to 24 items"
        );
        for item in split {
            ensure!(
                word(&item.id)
                    && ids.insert(&item.id)
                    && items.insert(serde_json::to_vec(&item.input)?),
                "overlapping id or input"
            );
            ensure!(
                (1..=64).contains(&item.expected.len()),
                "each item needs 1 to 64 scored fields"
            );
        }
    }
    budget(s, 2)
}
fn budget(s: &Spec, arms: usize) -> Result<()> {
    let n = s.replicates * (s.train.len() + arms * (s.validation.len() + s.test.len()));
    ensure!(
        n <= s.max_calls,
        "need {n} calls, exceeding the approved maximum"
    );
    Ok(())
}
fn target(plan: &Plan) -> Result<Vec<u8>> {
    check(&plan.spec)?;
    let bytes = read(&plan.target, 64 << 20)?;
    ensure!(hash(&bytes) == plan.program_sha256, "target changed");
    Ok(bytes)
}
fn apply(s: &Spec, e: &Edits) -> Result<Variants> {
    ensure!(
        (1..=2).contains(&e.edits.len()),
        "expected one or two proposals"
    );
    let mut variants = BTreeMap::from([("seed".to_string(), s.seed.clone())]);
    for edit in &e.edits {
        ensure!(
            word(&edit.id) && prose(&edit.hypothesis) && prose(&edit.allocation),
            "invalid proposal identity"
        );
        let skill = if let Some(a) = &edit.anchor {
            ensure!(
                !a.is_empty() && s.seed.matches(a).count() == 1,
                "anchor must be unique"
            );
            s.seed.replacen(a, &edit.replacement, 1)
        } else {
            edit.replacement.clone()
        };
        ensure!(
            !skill.trim().is_empty()
                && skill.len() <= 65536
                && !variants.values().any(|old| old == &skill),
            "duplicate or invalid skill"
        );
        ensure!(
            variants.insert(edit.id.clone(), skill).is_none(),
            "duplicate arm"
        );
    }
    budget(s, variants.len())?;
    Ok(variants)
}

// Each trusted target sees one skill and one task, never the checker or solution.
fn attempt(exe: &Path, skill: &str, item: &Item, rep: usize, timeout: u64) -> Result<Attempt> {
    let work = tempfile::tempdir()?;
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(
        &mut input,
        &json!({"skill":skill,"input":item.input,"replicate":rep}),
    )?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new(exe)
        .current_dir(work.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").context("missing PATH")?)
        .env("HOME", work.path())
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "target failed");
            break;
        }
        if Instant::now() >= deadline || output.metadata()?.len() > 16384 {
            if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            child.wait()?;
            anyhow::bail!("time or output limit")
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    output.rewind()?;
    let mut data = Vec::new();
    output.take(16385).read_to_end(&mut data)?;
    ensure!(data.len() <= 16384, "output too large");
    let a: Attempt = serde_json::from_slice(&data)?;
    ensure!(!a.trace.trim().is_empty(), "no trajectory");
    Ok(a)
}
fn measure(
    dir: &Path,
    phase: &str,
    plan: &Plan,
    variants: &Variants,
    items: &[Item],
) -> Result<Observations> {
    let program = target(plan)?;
    let tmp = tempfile::tempdir()?;
    // Checked before the phase log exists, so a refused start spends nothing.
    ensure!(
        !rustix::fs::statvfs(tmp.path())?
            .f_flag
            .contains(rustix::fs::StatVfsMountFlags::NOEXEC),
        "temporary storage {} is mounted noexec: set TMPDIR to a directory that permits execution",
        tmp.path().display()
    );
    let exe = tmp.path().join("target");
    write(&exe, &program, 0o500)?;
    let mut log = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join(format!("{phase}.jsonl")))?;
    let mut out: Observations = variants
        .keys()
        .map(|id| (id.clone(), (0..items.len()).map(|_| vec![]).collect()))
        .collect();
    let arms: Vec<_> = variants.iter().collect();
    for (i, item) in items.iter().enumerate() {
        for r in 0..plan.spec.replicates {
            for offset in 0..arms.len() {
                let (id, skill) = arms[(i + r + offset) % arms.len()];
                let trial = attempt(&exe, skill, item, r, plan.spec.timeout_seconds);
                let error = trial.as_ref().err().map(ToString::to_string);
                let a = trial.ok();
                writeln!(
                    log,
                    "{}",
                    json!({"item":item.id,"arm":id,"replicate":r,"error":error,"outcome":a})
                )?;
                log.sync_data()?;
                out.get_mut(id).context("missing arm")?[i].push(a);
            }
        }
    }
    Ok(out)
}

#[derive(Serialize)]
struct Score {
    hard_acc: f64,
    soft_acc: f64,
    items: Vec<Row>,
}
#[derive(Serialize)]
struct Row {
    id: String,
    mark: &'static str,
    passes: usize,
    faults: usize,
    soft_acc: f64,
}
fn score(items: &[Item], obs: &[Vec<Option<Attempt>>], reps: usize) -> Result<Score> {
    ensure!(obs.len() == items.len(), "item count");
    let mut rows = vec![];
    for (item, trials) in items.iter().zip(obs) {
        ensure!(trials.len() == reps, "replicate count");
        let faults = trials.iter().filter(|a| a.is_none()).count();
        let mut passes = 0;
        let mut hits = 0;
        for a in trials.iter().flatten() {
            let correct = item
                .expected
                .iter()
                .filter(|(k, v)| a.answer.get(*k) == Some(*v))
                .count();
            hits += correct;
            passes += usize::from(correct == item.expected.len());
        }
        let mark = if faults > 0 {
            "fault"
        } else if passes > reps / 2 {
            "pass"
        } else {
            "fail"
        };
        rows.push(Row {
            id: item.id.clone(),
            mark,
            passes,
            faults,
            soft_acc: hits as f64 / (reps * item.expected.len()) as f64,
        });
    }
    Ok(Score {
        hard_acc: rows.iter().map(|r| r.passes).sum::<usize>() as f64 / (items.len() * reps) as f64,
        soft_acc: rows.iter().map(|r| r.soft_acc).sum::<f64>() / items.len() as f64,
        items: rows,
    })
}
type Scores = BTreeMap<String, Score>;
fn scores(items: &[Item], obs: &Observations, variants: &Variants, reps: usize) -> Result<Scores> {
    ensure!(obs.keys().eq(variants.keys()), "arm mismatch");
    obs.iter()
        .map(|(id, o)| Ok((id.clone(), score(items, o, reps)?)))
        .collect()
}
fn better(a: &Score, b: &Score) -> bool {
    a.items
        .iter()
        .zip(&b.items)
        .all(|(x, y)| x.faults + y.faults == 0 && x.passes >= y.passes)
        && a.soft_acc >= b.soft_acc
        && (a.hard_acc > b.hard_acc || a.soft_acc > b.soft_acc)
}
fn outcome(mark: &str) -> Outcome {
    match mark {
        "fault" => Outcome::fault("infrastructure"),
        _ => Outcome::score(if mark == "pass" { 1.0 } else { 0.0 }).expect("finite"),
    }
}
fn report(run: &Run, results: Scores, digest: &str) -> Value {
    let seed = &results["seed"];
    let mut comparisons = vec![];
    for plan in &run.plans {
        let id = plan["plan"]["id"].as_str().unwrap();
        let candidate = &results[id];
        let mut marks = vec![];
        let pairs = seed
            .items
            .iter()
            .zip(&candidate.items)
            .map(|(b, c)| {
                marks.push([b.mark, c.mark]);
                Pairing::new(b.id.clone(), outcome(b.mark), outcome(c.mark))
            })
            .collect::<Vec<_>>();
        let decision = SignTest::new(0.05)
            .expect("fixed threshold")
            .decide(&Evidence::new(&pairs));
        let m = decision.metrics;
        let verdict = if m.losses > 0 {
            "regression"
        } else if m.faults > 0 {
            "blocked"
        } else if decision.verdict == Verdict::Select {
            "improved"
        } else {
            "unproven"
        };
        let evidence = json!({"receipt":digest,"id":id,"pairs":marks});
        let arm_receipt = hash(evidence.to_string().as_bytes());
        comparisons.push(json!({"id":id,"verdict":verdict,"wins":m.wins,"losses":m.losses,"faults":m.faults,"ties":m.ties,"p":m.p_value,
            "review":run.selected==id&&verdict=="improved"&&better(candidate,seed),
            "evidence":evidence,"dream_result":{"series":plan["series"],"id":id,"report":{"receipt":arm_receipt,"pairs":marks}}}));
    }
    json!({"receipt":digest,"selected":run.selected,"scores":results,"comparisons":comparisons})
}
fn prepared(dir: &Path, digest: &str) -> Result<(Plan, Stage, Variants)> {
    let stage: Stage = load(dir, "stage.json", digest)?;
    let plan: Plan = load(dir, "plan.json", &stage.plan)?;
    check(&plan.spec)?;
    let packet: Value = load(dir, "packet.json", &stage.proposal.packet)?;
    ensure!(packet["plan"] == stage.plan, "training plan changed");
    let variants = apply(&plan.spec, &stage.proposal)?;
    Ok((plan, stage, variants))
}
fn decide(
    stage: &Stage,
    plan: &Plan,
    variants: &Variants,
    validation: &Observations,
    stage_id: String,
    val_id: String,
) -> Result<Run> {
    let s = &plan.spec;
    let metrics = scores(&s.validation, validation, variants, s.replicates)?;
    let mut selected = "seed";
    let mut plans = vec![];
    for edit in &stage.proposal.edits {
        let a = &metrics[&edit.id];
        if better(a, &metrics["seed"]) && better(a, &metrics[selected]) {
            selected = &edit.id;
        }
        plans.push(json!({"series":s.series,"plan":{"id":edit.id,"hypothesis":edit.hypothesis,"baseline":hash(s.seed.as_bytes()),
          "candidate":hash(variants[&edit.id].as_bytes()),"evaluator":hash(format!("exact-majority-v1/{}",stage.plan).as_bytes()),
          "tasks":s.test.iter().map(|i|&i.id).collect::<Vec<_>>()}}));
    }
    Ok(Run {
        validation: val_id,
        stage: stage_id,
        selected: selected.to_string(),
        plans,
    })
}
fn main() -> Result<()> {
    match Action::parse() {
        Action::Freeze { spec, target, dir } => {
            let spec: Spec = serde_json::from_slice(&read(&spec, 1 << 20)?)?;
            check(&spec)?;
            let plan = Plan {
                spec,
                program_sha256: hash(&read(&target, 64 << 20)?),
                target: target.canonicalize()?,
            };
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            println!("{}", save(&dir, "plan.json", &plan)?);
        }
        Action::Train { dir, approve } => {
            let plan: Plan = load(&dir, "plan.json", &approve)?;
            let s = &plan.spec;
            let variants = BTreeMap::from([("seed".to_owned(), s.seed.clone())]);
            let obs = measure(&dir, "train", &plan, &variants, &s.train)?;
            let metrics = score(&s.train, &obs["seed"], s.replicates)?;
            ensure!(
                metrics.items.iter().all(|r| r.faults == 0),
                "training fault"
            );
            if !(0.3..=0.8).contains(&metrics.hard_acc) {
                eprintln!(
                    "Training accuracy outside 30–80%. Check panel difficulty before staging."
                );
            }
            let packet = json!({"plan":approve,"seed":s.seed,"inputs":s.train.iter().map(|i|&i.input).collect::<Vec<_>>(),"trials":obs["seed"],"scores":metrics});
            println!("{}", save(&dir, "packet.json", &packet)?);
        }
        Action::Stage { dir, edits } => {
            let proposal: Edits = serde_json::from_slice(&read(&edits, 1 << 20)?)?;
            let packet: Value = load(&dir, "packet.json", &proposal.packet)?;
            let id = packet["plan"].as_str().context("plan")?.to_string();
            let plan: Plan = load(&dir, "plan.json", &id)?;
            check(&plan.spec)?;
            apply(&plan.spec, &proposal)?;
            println!(
                "{}",
                save(&dir, "stage.json", &Stage { plan: id, proposal })?
            );
        }
        Action::Validate { dir, approve } => {
            let (plan, stage, arms) = prepared(&dir, &approve)?;
            let obs = measure(&dir, "validation", &plan, &arms, &plan.spec.validation)?;
            let val = save(&dir, "validation.json", &obs)?;
            let run = decide(&stage, &plan, &arms, &obs, approve, val)?;
            eprintln!(
                "{}",
                serde_json::to_string(&scores(
                    &plan.spec.validation,
                    &obs,
                    &arms,
                    plan.spec.replicates
                )?)?
            );
            println!("{}", save(&dir, "run.json", &run)?);
        }
        action => {
            let (dir, approve, stored) = match action {
                Action::Test { dir, approve } => (dir, approve, None),
                Action::Report { dir, receipt } => {
                    let data: Receipt = load(&dir, "receipt.json", &receipt)?;
                    (dir, data.run, Some((receipt, data.observations)))
                }
                _ => unreachable!(),
            };
            let run: Run = load(&dir, "run.json", &approve)?;
            let (plan, stage, arms) = prepared(&dir, &run.stage)?;
            let validation = load(&dir, "validation.json", &run.validation)?;
            let replay = decide(
                &stage,
                &plan,
                &arms,
                &validation,
                run.stage.clone(),
                run.validation.clone(),
            )?;
            ensure!(
                serde_json::to_value(&run)? == serde_json::to_value(replay)?,
                "selection changed"
            );
            let (digest, obs) = if let Some(pair) = stored {
                pair
            } else {
                let observations = measure(&dir, "test", &plan, &arms, &plan.spec.test)?;
                let receipt = Receipt {
                    run: approve,
                    observations,
                };
                (save(&dir, "receipt.json", &receipt)?, receipt.observations)
            };
            let result = report(
                &run,
                scores(&plan.spec.test, &obs, &arms, plan.spec.replicates)?,
                &digest,
            );
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
    }
    Ok(())
}
