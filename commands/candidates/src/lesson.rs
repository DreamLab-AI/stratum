//! ExpeL workflow. Only closed-vocabulary observations enter a provider request.
//! Model proposals require a second, independent approval before storage.
use super::member::Member;
use super::*;
use stratum_safe_io::outln;

const ACTIVE: &str = "coding-lessons";
const ARCHIVE: &str = "coding-lessons-archive";
const FEEDBACK: &str = "coding-contradictions";
const SCOPES: &[&str] = &[
    "python",
    "rust",
    "web",
    "data",
    "build",
    "release",
    "research",
    "design",
    "operations",
];
const TOOLS: &[&str] = &[
    "compile",
    "lint",
    "test",
    "review",
    "run",
    "benchmark",
    "render",
    "search",
    "deploy",
    "restore",
    "format",
];
const STATES: &[&str] = &[
    "pass",
    "wrong",
    "exception",
    "timeout",
    "invalid_output",
    "failed",
    "denied",
    "missing",
    "regression",
];

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Summarise a completed comparison directory or structured task file.
    Plan {
        source: PathBuf,
        directory: PathBuf,
        #[arg(long)]
        model: Option<PathBuf>,
    },
    /// Use local extraction or send the single approved summary request.
    Distil {
        directory: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Store the exact reviewed draft in private member memory.
    Publish {
        directory: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// Rank applicable lessons and suppress archived advice.
    Find { query: String },
    /// Review one rule and its current confidence.
    Get { key: String },
    /// Record a reviewed counterexample from a different completed task.
    Contradict {
        key: String,
        source: PathBuf,
        #[arg(long)]
        reviewed: String,
    },
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Observation {
    step: u64,
    tool: String,
    status: String,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Summary {
    scope: String,
    success: bool,
    events: Vec<Observation>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    task: String,
    summary: Summary,
    model: Option<Model>,
    call: Option<Call>,
    created: u64,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Proposal {
    step: u64,
    action: String,
    confidence: u8,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    plan: String,
    lessons: Vec<Proposal>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lesson {
    task: String,
    scope: String,
    success: bool,
    created: u64,
    evidence: Observation,
    proposal: Proposal,
    rule: String,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn digest_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn validate(scope: &str, e: &Observation) -> Result<()> {
    ensure!(
        SCOPES.contains(&scope)
            && e.step > 0
            && TOOLS.contains(&e.tool.as_str())
            && STATES.contains(&e.status.as_str()),
        "privacy check rejected an unknown observation"
    );
    Ok(())
}
fn clean(s: &Summary) -> Result<()> {
    ensure!(
        (3..=10).contains(&s.events.len()),
        "need three to ten summary events"
    );
    let mut last = 0;
    for e in &s.events {
        validate(&s.scope, e)?;
        ensure!(e.step > last, "steps must be distinct and ordered");
        last = e.step;
    }
    Ok(())
}

fn comparison(dir: &Path) -> Result<(String, Summary)> {
    let bytes = read(&dir.join("result.json"))?;
    let result: Value = serde_json::from_slice(&bytes)?;
    let review = result["review"].as_str().context("missing review digest")?;
    let job: Review = checked(&dir.join("review.json"), review)?;
    let rows = result["branches"]
        .as_array()
        .context("missing comparisons")?;
    let trace = read(&dir.join("trace.jsonl"))?;
    let lines = std::str::from_utf8(&trace)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(
        lines.len() == rows.len() + 1
            && lines.starts_with(rows)
            && lines.last() == Some(&json!({"review":review,"best":result["best"]}))
            && rows.len() == job.candidates.len(),
        "incomplete comparison"
    );
    let mut events = Vec::new();
    let mut success = false;
    for (i, row) in rows.iter().enumerate() {
        let cases = row["cases"].as_array().context("missing case results")?;
        let n = job.plan.spec.cases.len();
        ensure!(
            row["sha256"] == hash(job.candidates[i].as_bytes())
                && row["branch"] == i + 1
                && row["total"] == n
                && !cases.is_empty()
                && cases.len() <= n
                && (cases.len() == n || cases.last() == Some(&json!("timeout"))),
            "inconsistent branch"
        );
        let passed = cases.iter().filter(|c| **c == "pass").count();
        ensure!(row["passed"] == passed, "score mismatch");
        success |= passed == n;
        let status = ["timeout", "exception", "invalid_output", "wrong", "pass"]
            .into_iter()
            .find(|s| cases.iter().any(|c| c == s))
            .context("invalid case status")?;
        ensure!(
            cases.iter().all(|c| matches!(
                c.as_str(),
                Some("timeout" | "exception" | "invalid_output" | "wrong" | "pass")
            )),
            "invalid comparison status"
        );
        events.push(Observation {
            step: (i + 1) as u64,
            tool: "test".into(),
            status: status.into(),
        });
    }
    ensure!(result["all_passed"] == success, "terminal result differs");
    Ok((
        review.to_owned(),
        Summary {
            scope: "python".into(),
            success,
            events,
        },
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    run_sha256: String,
    summary: Summary,
}

fn evidence(task: &str, summary: &Summary) -> Result<String> {
    Ok(hash(&serde_json::to_vec(&(task, summary))?))
}
fn load(path: &Path) -> Result<(String, Summary)> {
    if path.symlink_metadata()?.is_dir() {
        return comparison(path);
    }
    let bytes = read(path)?;
    let Task {
        run_sha256: task,
        mut summary,
    } = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("privacy check requires a terminal structured task"))?;
    ensure!(summary.events.len() <= 4096, "too many events");
    let mut last = 0;
    for e in &summary.events {
        validate(&summary.scope, e)?;
        ensure!(e.step == last + 1, "number steps consecutively from one");
        last = e.step;
    }
    ensure!(
        digest_ok(&task) && task.bytes().all(|b| !b.is_ascii_uppercase()),
        "expected lowercase SHA-256 of the original run"
    );
    summary
        .events
        .drain(..summary.events.len().saturating_sub(10));
    Ok((task, summary))
}
fn preview(task: String, summary: Summary, model: Option<Model>, created: u64) -> Result<Preview> {
    clean(&summary)?;
    ensure!(digest_ok(&task), "invalid task identity");
    let call = if let Some(m) = &model {
        validate_model(m)?;
        ensure!(
            m.branches == 1 && m.cost_bound_microusd > 0,
            "approve a single bounded model call"
        );
        let input=format!("Distil reusable engineering advice from these ordered outcomes. Return only a JSON array of at most five objects, or [] for no lesson. Each object has step (an observed failing step number), action (a short plain English recommendation using only letters and spaces), confidence (integer tenths from 6 to 10). No identifiers or private material. Observations {}",serde_json::to_string(&summary)?);
        let body = json!({"stratum_provider":{"revision":m.revision,"data_class":m.data_class,"input":input}});
        let key = hash(&serde_json::to_vec(&(
            &task,
            created,
            &m.installation,
            &body,
        ))?);
        Some(Call {
            operation: format!("op-{}", &key[..32]),
            body,
        })
    } else {
        None
    };
    Ok(Preview {
        task,
        summary,
        model,
        call,
        created,
    })
}
fn checked_plan(dir: &Path, approved: &str) -> Result<Preview> {
    let p: Preview = checked(&dir.join("plan.json"), approved)?;
    let canonical = preview(p.task, p.summary, p.model, p.created)?;
    ensure!(
        hash(&serde_json::to_vec_pretty(&canonical)?) == approved,
        "summary or request was changed"
    );
    Ok(canonical)
}
fn local(s: &Summary) -> Vec<Proposal> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for e in &s.events {
        let action = match e.status.as_str() {
            "timeout" => "bound the work and measure the slowest case before retrying",
            "exception" => {
                "reproduce the exception on a minimal input before changing the implementation"
            }
            "wrong" => "retain the failing input as a regression case and compare the next result",
            "invalid_output" => "validate the output format before consuming the result",
            "denied" => "check the member grant before requesting the operation again",
            "missing" => "check the required dependency in the execution workspace",
            "regression" => "compare the baseline and candidate under identical conditions",
            "failed" => "reproduce the failing step independently before repeating the workflow",
            _ => continue,
        };
        if seen.insert((&e.tool, &e.status)) {
            let recovered = s
                .events
                .iter()
                .any(|other| other.step > e.step && other.tool == e.tool && other.status == "pass");
            out.push(Proposal {
                step: e.step,
                action: action.into(),
                confidence: if recovered { 8 } else { 6 },
            });
        }
        if out.len() == 5 {
            break;
        }
    }
    out
}
fn rule(scope: &str, e: &Observation, p: &Proposal) -> Result<String> {
    validate(scope, e)?;
    ensure!(
        p.step == e.step && e.status != "pass" && (6..=10).contains(&p.confidence),
        "missing negative evidence or invalid confidence"
    );
    ensure!(
        p.action.len() <= 140
            && p.action.split(' ').count() >= 3
            && p.action.split(' ').all(|word| !word.is_empty()
                && word.len() <= 24
                && word.bytes().all(|c| c.is_ascii_alphabetic())),
        "privacy check refused proposed text"
    );
    let rule = format!(
        "IF {scope} {} reports {} THEN {}",
        e.tool, e.status, p.action
    );
    ensure!(rule.len() <= 200, "rule too long");
    Ok(rule)
}
fn records(p: &Preview, proposals: &[Proposal]) -> Result<Vec<Lesson>> {
    ensure!(proposals.len() <= 5, "too many proposals");
    let mut seen = HashSet::new();
    proposals
        .iter()
        .map(|proposal| {
            ensure!(seen.insert(proposal.step), "repeated evidence");
            let e = p
                .summary
                .events
                .iter()
                .find(|e| e.step == proposal.step)
                .context("ungrounded advice")?;
            Ok(Lesson {
                task: p.task.clone(),
                scope: p.summary.scope.clone(),
                success: p.summary.success,
                created: p.created,
                evidence: e.clone(),
                proposal: proposal.clone(),
                rule: rule(&p.summary.scope, e, proposal)?,
            })
        })
        .collect()
}
fn distil(dir: &Path, digest: String) -> Result<()> {
    let p = checked_plan(dir, &digest)?;
    let proposals = if let (Some(m), Some(c)) = (&p.model, &p.call) {
        save(
            &dir.join("dispatch.json"),
            &json!({"operation":c.operation,"reserved_microusd":m.cost_bound_microusd}),
        )?;
        let text = invoke(m, c, 30)?;
        serde_json::from_str::<Vec<Proposal>>(&text)
            .map_err(|_| anyhow::anyhow!("invalid model proposals"))?
    } else {
        local(&p.summary)
    };
    let rows = records(&p, &proposals)?;
    let draft = Draft {
        plan: digest,
        lessons: proposals,
    };
    let id = save(&dir.join("draft.json"), &draft)?;
    outln!("{}", json!({"approve":id,"records":rows}))?;
    Ok(())
}
// Re-planning the same task must not reset confidence or refresh recency.
fn lesson_key(r: &Lesson) -> Result<String> {
    Ok(hash(&serde_json::to_vec(&(
        &r.task,
        &r.scope,
        r.success,
        &r.evidence,
        &r.proposal,
    ))?))
}
fn publish(dir: &Path, digest: &str) -> Result<()> {
    let draft: Draft = checked(&dir.join("draft.json"), digest)?;
    let p = checked_plan(dir, &draft.plan)?;
    ensure!(p.created <= now()?, "future lesson");
    let rows = records(&p, &draft.lessons)?;
    let mut keys = vec![];
    if !rows.is_empty() {
        let mut m = Member::open()?;
        for r in rows {
            let value = serde_json::to_string(&r)?;
            let key = lesson_key(&r)?;
            if m.get(ACTIVE, &key)?.is_some() {
                get(&mut m, &key)?;
            } else {
                m.put(ACTIVE, &key, &value)?;
            }
            keys.push(key);
        }
    }
    outln!("{}", json!({"keys":keys}))?;
    Ok(())
}

fn get(m: &mut Member, key: &str) -> Result<Lesson> {
    ensure!(digest_ok(key), "invalid lesson key");
    let value = m.get(ACTIVE, key)?.context("lesson not found")?;
    let lesson: Lesson = serde_json::from_str(&value)?;
    ensure!(
        digest_ok(&lesson.task)
            && lesson.created <= now()?
            && lesson_key(&lesson)? == key
            && lesson.rule == rule(&lesson.scope, &lesson.evidence, &lesson.proposal)?,
        "inconsistent stored lesson"
    );
    Ok(lesson)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Counter {
    lesson: String,
    task: String,
    scope: String,
    evidence: Observation,
}
fn state(m: &mut Member, key: &str, lesson: &Lesson) -> Result<Value> {
    let mut tasks = HashSet::new();
    for event in m.search(FEEDBACK, key)? {
        let bytes = m
            .get(FEEDBACK, &event)?
            .context("counterexample unavailable")?;
        let c: Counter = serde_json::from_str(&bytes)?;
        validate(&c.scope, &c.evidence)?;
        ensure!(
            c.lesson == key
                && c.task != lesson.task
                && digest_ok(&c.task)
                && c.scope == lesson.scope
                && c.evidence.tool == lesson.evidence.tool
                && c.evidence.status == lesson.evidence.status
                && event == hash(format!("{key}:{}", c.task).as_bytes()),
            "inconsistent counterexample"
        );
        tasks.insert(c.task);
    }
    let count = tasks.len();
    let confidence = (lesson.proposal.confidence as usize).saturating_sub(count);
    let archived = confidence < 3 || m.get(ARCHIVE, key)?.is_some();
    let age = now()?.saturating_sub(lesson.created);
    let rank = confidence as f64 / 10.0 * (-(age as f64) / 2592000.0).exp();
    Ok(
        json!({"key":key,"rule":lesson.rule,"confidence_tenths":confidence,"contradictions":count,"archived":archived,"review":!archived && count>=5,"rank":rank,"evidence":lesson.evidence,"task":lesson.task,"created":lesson.created,"success":lesson.success}),
    )
}
fn contradict(key: &str, path: &Path, reviewed: &str) -> Result<()> {
    let (task, summary) = load(path)?;
    clean(&summary)?;
    ensure!(
        reviewed == evidence(&task, &summary)?,
        "counterexample identity changed"
    );
    let mut m = Member::open()?;
    let lesson = get(&mut m, key)?;
    ensure!(
        lesson.task != task && summary.scope == lesson.scope,
        "need a different completed task in the same scope"
    );
    let e = summary
        .events
        .into_iter()
        .find(|e| e.tool == lesson.evidence.tool && e.status == lesson.evidence.status)
        .context("lesson condition not observed")?;
    let counter = Counter {
        lesson: key.into(),
        task: task.clone(),
        scope: summary.scope,
        evidence: e,
    };
    let id = hash(format!("{key}:{task}").as_bytes());
    m.put(FEEDBACK, &id, &serde_json::to_string(&counter)?)?;
    let status = state(&mut m, key, &lesson)?;
    if status["archived"] == true {
        m.put(ARCHIVE, key, &serde_json::to_string(&lesson)?)?;
    }
    outln!("{status}")?;
    Ok(())
}

pub(super) fn run(action: Action) -> Result<()> {
    match action {
        Action::Plan {
            source,
            directory,
            model,
        } => {
            let (task, summary) = load(&source)?;
            if summary.events.len() < 3 {
                outln!("{}", json!({"skipped":"too_few_events"}))?;
                return Ok(());
            }
            let model = model
                .map(|file| -> Result<Model> { Ok(serde_json::from_slice(&read(&file)?)?) })
                .transpose()?;
            let plan = preview(task, summary, model, now()?)?;
            private(&directory)?;
            let digest = save(&directory.join("plan.json"), &plan)?;
            outln!(
                "{}",
                json!({"plan":digest,"task":plan.task,"evidence":evidence(&plan.task,&plan.summary)?,"calls":usize::from(plan.call.is_some())})
            )?;
        }
        Action::Distil { directory, approve } => distil(&directory, approve)?,
        Action::Publish { directory, approve } => publish(&directory, &approve)?,
        Action::Contradict {
            key,
            source,
            reviewed,
        } => contradict(&key, &source, &reviewed)?,
        Action::Get { key } => {
            let mut m = Member::open()?;
            let lesson = get(&mut m, &key)?;
            outln!("{}", state(&mut m, &key, &lesson)?)?;
        }
        Action::Find { query } => {
            let mut m = Member::open()?;
            let mut rows = vec![];
            for key in m.search(ACTIVE, &query)? {
                let lesson = get(&mut m, &key)?;
                let current = state(&mut m, &key, &lesson)?;
                if current["archived"] == false {
                    rows.push(current)
                }
            }
            rows.sort_by(|a, b| {
                b["rank"]
                    .as_f64()
                    .unwrap_or_default()
                    .total_cmp(&a["rank"].as_f64().unwrap_or_default())
            });
            rows.truncate(3);
            outln!("{}", json!({"results":rows}))?;
        }
    }
    Ok(())
}
