//! Single-use candidate generation and separately reviewed Python execution.
mod helper;
mod lesson;
mod member;
use anyhow::{ensure, Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use stratum_safe_io::outln;

#[derive(Parser)]
enum Action {
    /// Extract and review member-private lessons from completed work.
    #[command(subcommand)]
    Lesson(lesson::Action),
    /// Verify and reuse reviewed Python helpers through private member memory.
    #[command(subcommand)]
    Helper(helper::Action),
    /// Prepare a new run. No network access or Python execution.
    Plan { spec: PathBuf, directory: PathBuf },
    /// Collect local sources or send the exact reviewed model requests.
    Collect {
        directory: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Run only the reviewed sources against local JSON cases.
    Score {
        directory: PathBuf,
        #[arg(long)]
        reviewed: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    input: Value,
    expected: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    origin: String,
    installation: String,
    revision: u64,
    data_class: String,
    cost_bound_microusd: u64,
    branches: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    task: String,
    cases: Vec<Case>,
    timeout_seconds: u64,
    cap_microusd: u64,
    #[serde(default)]
    local: Vec<String>,
    model: Option<Model>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    operation: String,
    body: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    spec: Spec,
    stamp: u128,
    calls: Vec<Call>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    plan: Plan,
    candidates: Vec<String>,
    reserved_microusd: u64,
    halted: Option<String>,
}

fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn read(path: &Path) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a regular file");
    let mut bytes = Vec::new();
    file.take(1_048_577).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1_048_576, "file exceeds 1 MiB");
    Ok(bytes)
}
fn save(path: &Path, value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec_pretty(value)?;
    ensure!(bytes.len() <= 1_048_576, "record exceeds 1 MiB");
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(hash(&bytes))
}
fn private(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}
fn checked<T: serde::de::DeserializeOwned>(path: &Path, digest: &str) -> Result<T> {
    let bytes = read(path)?;
    ensure!(hash(&bytes) == digest, "review digest mismatch");
    Ok(serde_json::from_slice(&bytes)?)
}

const LENSES: [&str; 5] = [
    "direct algorithm",
    "boundary cases first",
    "simple reference implementation",
    "different data representation",
    "invariants first",
];
fn source_ok(code: &str) -> bool {
    !code.trim().is_empty() && code.len() <= 16384 && !code.contains('\0')
}
fn validate_model(m: &Model) -> Result<()> {
    ensure!(
        m.revision > 0
            && m.installation.len() == 32
            && m.installation.bytes().all(|c| c.is_ascii_hexdigit())
            && (1..=32).contains(&m.data_class.len())
            && m.data_class
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c == b'-')
            && m.origin
                .strip_prefix("https://")
                .is_some_and(|h| !h.is_empty()
                    && h.len() <= 256
                    && h.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c))),
        "invalid member target or policy"
    );
    Ok(())
}
fn prepare(spec: Spec, stamp: u128) -> Result<Plan> {
    ensure!(
        !spec.task.trim().is_empty()
            && spec.task.len() <= 4096
            && (1..=60).contains(&spec.timeout_seconds),
        "invalid task or timeout"
    );
    ensure!((1..=64).contains(&spec.cases.len()), "supply 1 to 64 cases");
    let mut inputs = HashSet::new();
    for case in &spec.cases {
        ensure!(
            inputs.insert(serde_json::to_vec(&case.input)?),
            "duplicate test input"
        );
    }
    let mut calls = Vec::new();
    if let Some(m) = &spec.model {
        ensure!(
            spec.local.is_empty()
                && (2..=5).contains(&m.branches)
                && m.cost_bound_microusd > 0
                && spec.cap_microusd > 0,
            "specify a positive cap, a per-call bound and 2 to 5 branches"
        );
        validate_model(m)?;
        for lens in LENSES.iter().take(m.branches) {
            let input=format!("Return only Python source for def solve(x) taking one JSON value and returning one JSON value. Pure function, no I/O, no imports, no Markdown. Approach: {lens}.\n{}",spec.task);
            let body = json!({"stratum_provider":{"revision":m.revision,"data_class":m.data_class,"input":input}});
            ensure!(
                serde_json::to_vec(&body)?.len() <= 8192,
                "request too large"
            );
            let id = hash(&serde_json::to_vec(&(stamp, &m.installation, &body))?);
            calls.push(Call {
                operation: format!("op-{}", &id[..32]),
                body,
            });
        }
    } else {
        ensure!(
            spec.cap_microusd == 0
                && (2..=5).contains(&spec.local.len())
                && spec.local.iter().all(|s| source_ok(s)),
            "supply 2 to 5 local sources and cap zero"
        );
    }
    ensure!(
        serde_json::to_vec_pretty(&spec)?.len() < 256 * 1024,
        "spec exceeds 256 KiB"
    );
    Ok(Plan { spec, stamp, calls })
}

// Keep stdout off the scoring channel until the child has finished. A private
// temporary file also avoids a full pipe deadlocking the deadline loop.
fn execute(cmd: &mut Command, data: &[u8], until: Instant) -> Result<Option<Vec<u8>>> {
    let mut input = tempfile::tempfile()?;
    input.write_all(data)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    ensure!(Instant::now() < until, "deadline expired");
    let mut child = cmd
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let group = rustix::process::Pid::from_raw(child.id() as i32).context("invalid child pid")?;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "child failed");
            break;
        }
        if Instant::now() >= until {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let mut result = Vec::new();
    output.rewind()?;
    output.take(65537).read_to_end(&mut result)?;
    ensure!(result.len() <= 65536, "response too large");
    Ok(Some(result))
}
fn invoke(model: &Model, call: &Call, seconds: u64) -> Result<String> {
    let mut cmd = Command::new("stratum");
    cmd.args([
        "--json",
        "app",
        "invoke",
        &model.installation,
        "shared_chat",
        "--yes",
        "--origin",
        &model.origin,
        "--operation-id",
        &call.operation,
    ])
    .env_remove("STRATUM_CONNECT");
    let reply = execute(
        &mut cmd,
        &serde_json::to_vec(&call.body)?,
        Instant::now() + Duration::from_secs(seconds),
    )?
    .context("model timeout")?;
    let response: Value = serde_json::from_slice(&reply)?;
    ensure!(
        response["failed"] == false && response["operation_id"] == call.operation,
        "unconfirmed operation"
    );
    let code = response["output"]["text"].as_str().context("no code")?;
    ensure!(source_ok(code), "invalid candidate");
    Ok(code.to_string())
}

fn collect(dir: &Path, approve: &str) -> Result<()> {
    let preview: Plan = checked(&dir.join("plan.json"), approve)?;
    let plan = prepare(preview.spec, preview.stamp)?;
    ensure!(
        hash(&serde_json::to_vec_pretty(&plan)?) == approve,
        "plan inconsistent"
    );
    let dispatch = dir.join("dispatch");
    private(&dispatch).context("run already claimed or inaccessible")?;
    let mut candidates = plan.spec.local.clone();
    let mut reserved = 0u64;
    let mut halted = None;
    if let Some(model) = &plan.spec.model {
        for call in &plan.calls {
            if model.cost_bound_microusd > plan.spec.cap_microusd - reserved {
                halted = Some("spend_cap".into());
                break;
            }
            reserved += model.cost_bound_microusd;
            save(
                &dispatch.join(format!("{}.start.json", call.operation)),
                &json!({"operation":call.operation,"reserved_total_microusd":reserved}),
            )?;
            fs::File::open(&dispatch)?.sync_all()?;
            let Ok(code) = invoke(model, call, plan.spec.timeout_seconds) else {
                halted = Some("unconfirmed_call".into());
                break;
            };
            save(
                &dispatch.join(format!("{}.reply.json", call.operation)),
                &code,
            )?;
            candidates.push(code);
        }
    }
    let review = Review {
        plan,
        candidates,
        reserved_microusd: reserved,
        halted,
    };
    let digest = save(&dir.join("review.json"), &review)?;
    outln!(
        "{}",
        json!({"review":digest,"count":review.candidates.len(),"reserved_microusd":reserved,"halted":review.halted})
    )?;
    if review.halted.is_some() {
        std::process::exit(3)
    }
    Ok(())
}

// This is for reviewed, trusted code only. A fresh interpreter isolates
// Python state, not filesystem or network access.
const DRIVER: &str = r#"
import json, resource, sys
resource.setrlimit(resource.RLIMIT_FSIZE, (65536,65536))
resource.setrlimit(resource.RLIMIT_AS, (256<<20,256<<20))
job=json.load(sys.stdin)
scope={}
exec(compile(job["code"], "<candidate>", "exec"),scope)
result=scope["solve"](job["input"])
print(json.dumps(result,allow_nan=False,separators=(",",":")))
"#;

fn score(dir: &Path, digest: &str) -> Result<()> {
    let review: Review = checked(&dir.join("review.json"), digest)?;
    let spec = &review.plan.spec;
    ensure!(
        !review.candidates.is_empty(),
        "no candidates were collected"
    );
    let original = read(&dir.join("plan.json"))?;
    ensure!(
        serde_json::to_vec_pretty(&review.plan)? == original,
        "plan changed"
    );
    let preview: Plan = serde_json::from_slice(&original)?;
    ensure!(
        serde_json::to_vec_pretty(&prepare(preview.spec, preview.stamp)?)? == original,
        "invalid plan"
    );
    if let Some(m) = &spec.model {
        ensure!(review.candidates.len() <= m.branches, "too many candidates");
        for (source, call) in review.candidates.iter().zip(&review.plan.calls) {
            let saved: String = serde_json::from_slice(&read(
                &dir.join("dispatch")
                    .join(format!("{}.reply.json", call.operation)),
            )?)?;
            ensure!(saved == *source && source_ok(source), "candidate changed");
        }
    } else {
        ensure!(review.candidates == spec.local, "local candidates changed")
    }
    let mut rows = Vec::new();
    let mut order = Vec::new();
    let mut trace = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join("trace.jsonl"))?;
    for (index, code) in review.candidates.iter().enumerate() {
        let until = Instant::now() + Duration::from_secs(spec.timeout_seconds);
        let mut cases = Vec::new();
        let mut passed = 0;
        let mut errors = 0;
        for case in &spec.cases {
            if Instant::now() >= until {
                cases.push("timeout");
                errors += 1;
                break;
            }
            let cwd = tempfile::tempdir()?;
            let mut cmd = Command::new("python3");
            cmd.current_dir(cwd.path())
                .env_clear()
                .env("PATH", std::env::var_os("PATH").context("no PATH")?)
                .args(["-I", "-S", "-B", "-c", DRIVER]);
            let input = serde_json::to_vec(&json!({"code":code,"input":case.input}))?;
            let output = match execute(&mut cmd, &input, until) {
                Ok(Some(out)) => out,
                Ok(None) => {
                    cases.push("timeout");
                    errors += 1;
                    break;
                }
                Err(e) if e.is::<std::io::Error>() => return Err(e),
                Err(_) => {
                    cases.push("exception");
                    errors += 1;
                    continue;
                }
            };
            match serde_json::from_slice::<Value>(&output) {
                Ok(v) if v == case.expected => {
                    passed += 1;
                    cases.push("pass")
                }
                Ok(_) => cases.push("wrong"),
                Err(_) => {
                    cases.push("invalid_output");
                    errors += 1
                }
            }
        }
        let lines = code.lines().count();
        let row = json!({"branch":index+1,"sha256":hash(code.as_bytes()),"lines":lines,
            "cases":cases,"passed":passed,"errors":errors,"total":spec.cases.len()});
        writeln!(trace, "{row}")?;
        trace.sync_data()?;
        rows.push(row);
        order.push((std::cmp::Reverse(passed), errors, lines, index));
    }
    order.sort();
    let (std::cmp::Reverse(passed), _, _, index) = order[0];
    let best = (passed > 0).then_some(index + 1);
    let result = json!({"review":digest,"branches":rows,"best":best,
        "all_passed":passed==spec.cases.len(),"equal_pass_counts":order.iter().all(|x|x.0.0==passed),
        "reserved_microusd":review.reserved_microusd,"halted":review.halted});
    writeln!(trace, "{}", json!({"best":best,"review":digest}))?;
    trace.sync_all()?;
    save(&dir.join("result.json"), &result)?;
    outln!("{result}")?;
    if passed != spec.cases.len() {
        std::process::exit(4)
    }
    Ok(())
}
fn main() -> Result<()> {
    match Action::parse() {
        Action::Lesson(op) => lesson::run(op),
        Action::Helper(op) => helper::run(op),
        Action::Plan { spec, directory } => {
            let plan = prepare(
                serde_json::from_slice(&read(&spec)?)?,
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
            )?;
            private(&directory)?;
            let digest = save(&directory.join("plan.json"), &plan)?;
            outln!(
                "{}",
                json!({"plan":digest,"requested_calls":plan.calls.len()})
            )?;
            Ok(())
        }
        Action::Collect { directory, approve } => collect(&directory, &approve),
        Action::Score {
            directory,
            reviewed,
        } => score(&directory, &reviewed),
    }
}
