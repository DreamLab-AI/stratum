//! Approval, verification and versioned retrieval of member-owned pure helpers.
use super::member::Member;
use super::*;
use stratum_safe_io::outln;

const NS: &str = "verified-helpers";
const ACTIVITY: &str = "helper-checks";
const REJECTED: &str = "rejected-helpers";

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Extract an all-passing branch and its tests. No execution or publication.
    Winner {
        run: PathBuf,
        #[arg(long)]
        reviewed: String,
        #[arg(long)]
        metadata: PathBuf,
        output: PathBuf,
    },
    /// Check one reviewed helper offline and produce a private receipt.
    Verify {
        file: PathBuf,
        #[arg(long)]
        reviewed: String,
        receipt: PathBuf,
    },
    /// Publish a fresh approved receipt to the private member MCP server.
    Publish {
        receipt: PathBuf,
        #[arg(long)]
        approve: String,
    },
    /// List up to three matched helpers without their source.
    Find { query: String },
    /// Read the latest matching version by name, or pin a full key.
    Get {
        name: String,
        #[arg(long)]
        version: Option<u32>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    name: String,
    version: u32,
    description: String,
    example: Case,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Helper {
    meta: Meta,
    code: String,
    tests: Vec<Case>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    checked_at: u64,
    source: String,
    passed: usize,
    status: String,
    helper: Option<Helper>,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn id(h: &Helper) -> Result<String> {
    Ok(format!(
        "{}:v{}:{}",
        h.meta.name,
        h.meta.version,
        hash(&serde_json::to_vec(h)?)
    ))
}
fn validate(h: &Helper) -> Result<()> {
    let m = &h.meta;
    ensure!(
        (1..=48).contains(&m.name.len())
            && m.name.as_bytes()[0].is_ascii_lowercase()
            && m.name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            && m.version > 0
            && (8..=512).contains(&m.description.trim().len())
            && !m.description.chars().any(char::is_control),
        "invalid helper metadata"
    );
    ensure!(
        source_ok(&h.code)
            && (1..=32).contains(&h.tests.len())
            && serde_json::to_vec(h)?.len() <= 24576,
        "invalid helper or test size"
    );
    let mut inputs = HashSet::new();
    for c in h.tests.iter().chain([&m.example]) {
        ensure!(
            inputs.insert(serde_json::to_vec(&c.input)?),
            "tests and example need distinct inputs"
        );
    }
    Ok(())
}
fn winner(dir: &Path, reviewed: &str, metadata: &Path, out: &Path) -> Result<()> {
    let review: Review = checked(&dir.join("review.json"), reviewed)?;
    let result: Value = serde_json::from_slice(&read(&dir.join("result.json"))?)?;
    ensure!(
        result["review"] == reviewed && result["all_passed"] == true,
        "need a complete passing comparison"
    );
    let index = result["best"]
        .as_u64()
        .and_then(|i| i.checked_sub(1))
        .context("no winner")? as usize;
    let code = review
        .candidates
        .into_iter()
        .nth(index)
        .context("missing branch")?;
    let row = &result["branches"][index];
    ensure!(
        row["branch"] == index + 1
            && row["sha256"] == hash(code.as_bytes())
            && row["passed"] == review.plan.spec.cases.len(),
        "branch mismatch"
    );
    let helper = Helper {
        code,
        tests: review.plan.spec.cases,
        meta: serde_json::from_slice(&read(metadata)?)?,
    };
    validate(&helper)?;
    outln!("{}", json!({"review":save(out,&helper)?}))?;
    Ok(())
}

// Positive syntax and call lists reject imports, dynamic code and arbitrary
// attribute access. This filter complements review, it is not a sandbox.
const SCAN: &str = r#"
import ast, json, sys, resource
resource.setrlimit(resource.RLIMIT_AS,(256<<20,256<<20))
tree=ast.parse(sys.stdin.read())
def valid():
    if len(tree.body)!=1 or not isinstance(tree.body[0],ast.FunctionDef): return False
    fn=tree.body[0]
    if fn.name!='solve' or fn.decorator_list or fn.returns or getattr(fn,'type_params',None): return False
    a=fn.args
    if a.posonlyargs or a.kwonlyargs or a.vararg or a.kwarg or a.defaults or len(a.args)!=1 or a.args[0].annotation: return False
    nodes=set('Module FunctionDef arguments arg Return Assign AugAssign Expr If For Break Continue Pass Compare BoolOp BinOp UnaryOp IfExp Name Load Store Constant List Dict Tuple Set Subscript Slice Call keyword Attribute ListComp SetComp DictComp GeneratorExp comprehension And Or Not Add Sub Mult Div FloorDiv Mod Pow UAdd USub Eq NotEq Lt LtE Gt GtE In NotIn Is IsNot BitAnd BitOr BitXor LShift RShift Invert'.split())
    builtin=set('abs all any bool dict enumerate float int len list max min range reversed round set sorted str sum tuple zip'.split())
    methods=set('append extend count endswith get index items isalnum isalpha isdigit isspace join keys lower lstrip partition pop replace reverse rstrip sort split splitlines startswith strip upper values'.split())
    local={a.args[0].arg}|{n.id for n in ast.walk(fn) if isinstance(n,ast.Name) and isinstance(n.ctx,ast.Store)}
    if local & builtin: return False
    for n in ast.walk(tree):
        if type(n).__name__ not in nodes: return False
        if isinstance(n,ast.FunctionDef) and n is not fn: return False
        if isinstance(n,ast.Name) and (n.id.startswith('_') or n.id not in local|builtin): return False
        if isinstance(n,ast.Attribute) and (n.attr not in methods or not isinstance(n.ctx,ast.Load)): return False
        if isinstance(n,ast.Call) and not (isinstance(n.func,ast.Name) and n.func.id in builtin or isinstance(n.func,ast.Attribute)): return False
    return True
print(json.dumps(valid()))
"#;
fn python(driver: &str, data: &[u8], until: Instant) -> Result<Option<Vec<u8>>> {
    let dir = tempfile::tempdir()?;
    let mut command = Command::new("python3");
    command
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").context("no PATH")?)
        .args(["-I", "-S", "-B", "-c", driver]);
    execute(&mut command, data, until)
}
fn check(h: &Helper) -> Result<(usize, &'static str)> {
    let until = Instant::now() + Duration::from_secs(15);
    match python(SCAN, h.code.as_bytes(), until) {
        Ok(Some(bytes)) if bytes == b"true\n" => {}
        Err(e) if e.is::<std::io::Error>() => return Err(e),
        _ => return Ok((0, "static_rejection")),
    }
    for (i, c) in h.tests.iter().chain([&h.meta.example]).enumerate() {
        let data = serde_json::to_vec(&json!({"code":h.code,"input":c.input}))?;
        match python(DRIVER, &data, until) {
            Ok(Some(bytes))
                if serde_json::from_slice::<Value>(&bytes).ok().as_ref() == Some(&c.expected) => {}
            Err(e) if e.is::<std::io::Error>() => return Err(e),
            _ => {
                return Ok((
                    i,
                    if i == h.tests.len() {
                        "example_failed"
                    } else {
                        "test_failed"
                    },
                ))
            }
        }
    }
    Ok((h.tests.len() + 1, "verified"))
}
fn verify(file: &Path, digest: &str, receipt: &Path) -> Result<()> {
    let h: Helper = checked(file, digest)?;
    validate(&h)?;
    let (passed, status) = check(&h)?;
    let r = Receipt {
        checked_at: now()?,
        source: hash(&serde_json::to_vec(&h)?),
        passed,
        status: status.into(),
        helper: (status == "verified").then_some(h),
    };
    outln!(
        "{}",
        json!({"receipt":save(receipt,&r)?,"status":status,"passed":passed})
    )?;
    ensure!(
        status == "verified",
        "verification failed, receipt contains no code"
    );
    Ok(())
}
fn publish(path: &Path, digest: &str) -> Result<()> {
    let r: Receipt = checked(path, digest)?;
    ensure!(
        now()?
            .checked_sub(r.checked_at)
            .is_some_and(|age| age <= 3600),
        "stale or future evidence"
    );
    ensure!(
        r.source.len() == 64 && r.source.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid source hash"
    );
    let activity=json!({"source":r.source,"status":r.status,"passed":r.passed,"checked_at":r.checked_at,"receipt":digest}).to_string();
    if let Some(h) = r.helper {
        validate(&h)?;
        let data = serde_json::to_string(&h)?;
        ensure!(
            r.status == "verified"
                && r.passed == h.tests.len() + 1
                && hash(data.as_bytes()) == r.source,
            "invalid evidence"
        );
        ensure!(
            check(&h)? == (r.passed, "verified"),
            "fresh verification failed"
        );
        let key = id(&h)?;
        let mut member = Member::open()?;
        member.put(ACTIVITY, digest, &activity)?;
        member.put(NS, &key, &data)?;
        outln!("{}", json!({"key":key,"activity":digest}))?;
    } else {
        ensure!(
            matches!(
                r.status.as_str(),
                "static_rejection" | "test_failed" | "example_failed"
            ),
            "invalid rejection"
        );
        let mut member = Member::open()?;
        member.put(ACTIVITY, digest, &activity)?;
        member.put(REJECTED, digest, &activity)?;
        outln!("{}", json!({"quarantined":digest}))?;
    }
    Ok(())
}

fn retrieve(member: &mut Member, key: &str) -> Result<Helper> {
    let raw = member.get(NS, key)?.context("helper not found")?;
    let h: Helper = serde_json::from_str(&raw)?;
    validate(&h)?;
    ensure!(id(&h)? == key, "stored content differs from key");
    Ok(h)
}
fn lookup(query: &str, get: bool, version: Option<u32>) -> Result<()> {
    let mut member = Member::open()?;
    if get && query.contains(':') {
        ensure!(version.is_none(), "pin either a key or a version");
        outln!(
            "{}",
            serde_json::to_string_pretty(&retrieve(&mut member, query)?)?
        )?;
        return Ok(());
    }
    let mut groups = Vec::<(String, Helper)>::new();
    for key in member.search(NS, query)? {
        let h = retrieve(&mut member, &key)?;
        if get && (h.meta.name != query || version.is_some_and(|n| n != h.meta.version)) {
            continue;
        }
        groups.push((key, h));
    }
    if get {
        groups.sort_by_key(|(_, h)| std::cmp::Reverse(h.meta.version));
        let (_, h) = groups.first().context("no such helper version")?;
        ensure!(
            !groups
                .get(1)
                .is_some_and(|(_, b)| b.meta.version == h.meta.version),
            "ambiguous version, pin the full key"
        );
        outln!("{}", serde_json::to_string_pretty(h)?)?;
    } else {
        let hits: Vec<_> = groups
            .iter()
            .take(3)
            .map(|(key, h)| json!({"key":key,"description":h.meta.description}))
            .collect();
        outln!("{}", json!({"results":hits}))?;
    }
    Ok(())
}
pub(super) fn run(op: Action) -> Result<()> {
    match op {
        Action::Winner {
            run,
            reviewed,
            metadata,
            output,
        } => winner(&run, &reviewed, &metadata, &output),
        Action::Verify {
            file,
            reviewed,
            receipt,
        } => verify(&file, &reviewed, &receipt),
        Action::Publish { receipt, approve } => publish(&receipt, &approve),
        Action::Find { query } => lookup(&query, false, None),
        Action::Get { name, version } => lookup(&name, true, version),
    }
}
