//! One approved member-host batch. A durable start without a matching answer
//! is deliberately left for reconciliation even after a restart.
pub mod team;
use super::*;
use anyhow::Context;
use published::{digest, Index};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Seek, Write},
    os::unix::fs::MetadataExt,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    build: PathBuf,
    state: PathBuf,
    #[arg(long)]
    origin: String,
    #[arg(long)]
    installation: String,
    #[arg(long)]
    revision: u64,
    /// First permitted Unix second, inclusive.
    #[arg(long)]
    from: u64,
    /// Last permitted Unix second, exclusive.
    #[arg(long)]
    until: u64,
    /// Selected published class IRIs, one model call each.
    #[arg(required=true,num_args=1..=32)]
    iris: Vec<String>,
}

fn private(dir: &Path) -> Result<File> {
    let meta = dir.symlink_metadata()?;
    ensure!(
        dir.is_absolute()
            && dir.canonicalize()? == dir
            && meta.is_dir()
            && meta.mode() & 0o777 == 0o700,
        "expected canonical private 0700 state directory"
    );
    Ok(stratum_safe_io::open_dir(dir)?)
}

impl Options {
    fn plan(&self, index: &Index) -> Result<Value> {
        private(&self.state)?;
        ensure!(
            self.build.is_absolute()
                && self.build.canonicalize()? == self.build
                && !self.state.starts_with(&self.build),
            "use absolute build and separate state directories"
        );
        let host = self
            .origin
            .strip_prefix("https://")
            .context("expected HTTPS origin")?;
        let (name, port) = host
            .split_once(':')
            .map_or((host, None), |(h, p)| (h, Some(p)));
        ensure!(
            !name.is_empty()
                && name.len() <= 253
                && name.split('.').all(|part| !part.is_empty()
                    && part.len() <= 63
                    && !part.starts_with('-')
                    && !part.ends_with('-')
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                && port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0)),
            "invalid origin"
        );
        ensure!(
            self.installation.len() == 32
                && self.installation.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid installation"
        );
        ensure!(
            self.until > self.from && self.until - self.from <= 86400,
            "expected a window of at most one day"
        );
        ensure!(
            (1..=32).contains(&self.iris.len())
                && self.iris.iter().collect::<BTreeSet<_>>().len() == self.iris.len(),
            "select 1 to 32 distinct classes"
        );
        let mut calls = vec![];
        for iri in &self.iris {
            let request = index.preview(iri, self.revision)?;
            ensure!(
                serde_json::to_vec(&request["body"])?.len() <= 16384,
                "encoded request too large"
            );
            calls.push(request);
        }
        Ok(json!({"version":1,"options":self,"calls":calls}))
    }

    pub fn preview(&self) -> Result<Value> {
        let plan = self.plan(&Index::open(&self.build)?)?;
        let envelope = json!({"sha256":hash(&plan)?,"plan":plan});
        ensure!(
            serde_json::to_vec(&envelope)?.len() < MAX as usize,
            "preview too large"
        );
        Ok(envelope)
    }

    fn permitted(&self) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        ensure!(
            (self.from..self.until).contains(&now),
            "outside approved window"
        );
        ensure!(!exists(&self.state.join("PAUSED"))?, "refresh paused");
        Ok(())
    }

    async fn invoke(&self, tool: &str, request: &Value) -> Result<Value> {
        let mut input = tempfile::tempfile()?;
        serde_json::to_writer(&mut input, &request["body"])?;
        input.rewind()?;
        let mut cmd = Command::new("stratum");
        cmd.args([
            "--json",
            "app",
            "invoke",
            &self.installation,
            tool,
            "--yes",
            "--origin",
            &self.origin,
            "--operation-id",
            request["operation_id"].as_str().unwrap(),
        ])
        .env_remove("STRATUM_CONNECT")
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let mut bytes = vec![];
        child
            .stdout
            .take()
            .unwrap()
            .take(65537)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() <= 65536 && child.wait().await?.success(),
            "unconfirmed CLI response"
        );
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn hash(value: &Value) -> Result<String> {
    Ok(digest(&serde_json::to_vec(value)?))
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn save(path: &Path, value: &Value, dir: &File) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(&mut f, value)?;
    f.flush()?;
    f.as_file().sync_all()?;
    f.persist_noclobber(path)?;
    dir.sync_all()?;
    Ok(())
}

pub async fn tick(state: &Path, approve: Option<&str>, check: Option<&str>) -> Result<Value> {
    let lock = private(state)?;
    lock.try_lock()
        .context("another refresh holds this directory")?;
    Ok(refresh(state, &lock, approve, check).await?.status)
}

struct Verified {
    status: Value,
    options: Options,
    hints: Vec<Value>,
}

async fn refresh(
    state: &Path,
    lock: &File,
    approve: Option<&str>,
    check: Option<&str>,
) -> Result<Verified> {
    let envelope = load(&state.join("plan.json"))?;
    let expected = approve.or(check).context("missing reviewed digest")?;
    ensure!(
        envelope["sha256"] == expected && hash(&envelope["plan"])? == expected,
        "approval mismatch"
    );
    let options: Options = serde_json::from_value(envelope["plan"]["options"].clone())?;
    ensure!(options.state == state, "wrong state directory");
    let index = Index::open(&options.build)?;
    let plan = options.plan(&index)?;
    ensure!(
        plan == envelope["plan"],
        "published build or requests changed"
    );
    let batch = Batch {
        options: &options,
        plan: &plan,
        lock,
        prefix: "",
        tool: "shared_chat",
        approved: approve.is_some(),
    };
    let mut hints = vec![];
    let status = batch
        .execute(
            |i, call, reply| {
                hints.push(index.check_reply(&options.iris[i], call, reply)?);
                Ok(())
            },
            || {
                ensure!(
                    options.plan(&Index::open(&options.build)?)? == plan,
                    "build changed during refresh"
                );
                Ok(())
            },
        )
        .await?;
    Ok(Verified {
        status,
        options,
        hints,
    })
}

struct Batch<'a> {
    options: &'a Options,
    plan: &'a Value,
    lock: &'a File,
    prefix: &'static str,
    tool: &'static str,
    approved: bool,
}

impl Batch<'_> {
    async fn execute(
        &self,
        mut validate: impl FnMut(usize, &Value, &Value) -> Result<()>,
        finish: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        let options = self.options;
        let state = &options.state;
        let expected = hash(self.plan)?;
        let calls = self.plan["calls"].as_array().context("missing calls")?;
        let path = |name: &str| state.join(format!("{}{name}", self.prefix));
        let complete = path("complete.json");

        let sealed = exists(&complete)?;
        ensure!(sealed || self.approved, "no completed batch");
        // A missing earlier marker must not trigger a fresh call if a later
        // attempt exists. Check the whole prefix before the first side effect.
        let mut gap = false;
        for i in 0..calls.len() {
            let started = exists(&path(&format!("start-{i:02}.json")))?;
            let answered = exists(&path(&format!("reply-{i:02}.json")))?;
            ensure!(!gap || !started, "non-contiguous batch history");
            ensure!(started || !answered, "orphaned response");
            gap |= !answered;
        }
        let mut receipts = vec![];
        for (i, call) in calls.iter().enumerate() {
            let start = path(&format!("start-{i:02}.json"));
            let answer = path(&format!("reply-{i:02}.json"));
            let marker = json!({"plan":expected,"operation_id":call["operation_id"]});
            let reply = if exists(&start)? {
                ensure!(load(&start)? == marker, "mismatched attempt");
                load(&answer).context("unresolved attempt, reconcile before any further spend")?
            } else {
                ensure!(!sealed && !exists(&answer)?, "inconsistent batch history");
                options.permitted()?;
                save(&start, &marker, self.lock)?;
                let response =
                    tokio::time::timeout(Duration::from_secs(60), options.invoke(self.tool, call))
                        .await
                        .context("timeout, reconcile operation")??;
                save(&answer, &response, self.lock)?;
                response
            };
            validate(i, call, &reply)?;
            receipts.push(hash(&reply)?);
        }
        let summary = json!({"plan":expected,"revision":options.revision,"reply_sha256":receipts});
        if sealed {
            ensure!(load(&complete)? == summary, "completed responses changed");
        } else {
            finish()?;
            save(&complete, &summary, self.lock)?;
        }
        Ok(json!({"status":"complete","calls":receipts.len(),"receipt_sha256":hash(&summary)?}))
    }
}
