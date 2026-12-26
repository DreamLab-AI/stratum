//! Sharing is a separate, explicit action after a completed private refresh.
use super::*;

#[derive(clap::Args, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    state: PathBuf,
    /// Independently retained receipt_sha256 from the private refresh.
    #[arg(long)]
    receipt: String,
    /// Dedicated memory-tools installation on the same node.
    #[arg(long)]
    installation: String,
    #[arg(long)]
    space: String,
    #[arg(long)]
    revision: u64,
    /// Note retention in seconds.
    #[arg(long)]
    ttl: u64,
    #[arg(long)]
    from: u64,
    #[arg(long)]
    until: u64,
    #[arg(required=true,num_args=1..=32)]
    iris: Vec<String>,
}

impl Selection {
    pub async fn preview(&self) -> Result<Value> {
        let lock = private(&self.state)?;
        lock.try_lock().context("busy refresh directory")?;
        let (_, plan) = self.plan(&lock).await?;
        Ok(json!({"sha256":hash(&plan)?,"plan":plan}))
    }

    async fn plan(&self, lock: &File) -> Result<(Options, Value)> {
        let summary = load(&self.state.join("complete.json"))?;
        ensure!(hash(&summary)? == self.receipt, "private receipt changed");
        let source = refresh(&self.state, lock, None, summary["plan"].as_str()).await?;
        ensure!(
            source.status["receipt_sha256"] == self.receipt,
            "refresh mismatch"
        );
        let mut route = source.options;
        ensure!(
            self.installation.len() == 32
                && self.installation.bytes().all(|b| b.is_ascii_hexdigit())
                && !self.installation.eq_ignore_ascii_case(&route.installation),
            "expected separate memory installation"
        );
        ensure!(
            (6..=32).contains(&self.space.len())
                && self.space.starts_with("team-")
                && self
                    .space
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'-')
                && self.revision > 0
                && (1..=31536000).contains(&self.ttl),
            "invalid team scope or retention"
        );
        ensure!(
            self.from < self.until && self.until - self.from <= 86400,
            "invalid sharing window"
        );
        ensure!(
            !self.iris.is_empty()
                && self.iris.len() <= 32
                && self.iris.iter().collect::<BTreeSet<_>>().len() == self.iris.len(),
            "expected distinct class IRIs"
        );

        let call = |op: &str, input: Value| -> Result<Value> {
            let body = json!({"stratum_provider":{"revision":self.revision,"data_class":self.space,
                "input_type":op,"input":input.to_string()}});
            let key = hash(&json!([
                "ontology-team-v1",
                route.origin,
                self.installation,
                // Scope read operations to this selection. Keep a stable put ID
                // even if a different window is proposed for the same note.
                if op == "put" {
                    None
                } else {
                    Some(hash(&json!(self))?)
                },
                body
            ]))?;
            Ok(json!({"operation_id":format!("op-{}",&key[..32]),"body":body}))
        };
        let mut calls = vec![call("access", json!({}))?];
        let mut puts = vec![];
        for iri in &self.iris {
            let pos = route
                .iris
                .iter()
                .position(|id| id == iri)
                .context("class outside completed refresh")?;
            let hint = &source.hints[pos];
            let value = format!(
                "Unverified ontology search hint {}",
                json!({
                "iri":iri,"summary":hint["summary"],"synonyms":hint["synonyms"],
                "source_operation":hint["operation_id"]})
            );
            ensure!(
                value.len() <= 1800 && json!(value).to_string().len() <= 2402,
                "note exceeds team memory limit"
            );
            calls.push(call("lookup", json!({"value":value}))?);
            puts.push(call("put", json!({"value":value,"ttl":self.ttl}))?);
        }
        calls.extend(puts);
        let plan = json!({"version":1,"tool":"shared_memory","origin":route.origin,"selection":self,"calls":calls});
        route.installation = self.installation.clone();
        route.revision = self.revision;
        route.from = self.from;
        route.until = self.until;
        Ok((route, plan))
    }
}

pub async fn share(state: &Path, approve: Option<&str>, check: Option<&str>) -> Result<Value> {
    let lock = private(state)?;
    lock.try_lock().context("busy refresh directory")?;
    let envelope = load(&state.join("team-plan.json"))?;
    let expected = approve.or(check).context("missing team approval")?;
    ensure!(
        envelope["sha256"] == expected && hash(&envelope["plan"])? == expected,
        "team approval mismatch"
    );
    let selection: Selection = serde_json::from_value(envelope["plan"]["selection"].clone())?;
    ensure!(selection.state == state, "wrong private directory");
    let (route, plan) = selection.plan(&lock).await?;
    ensure!(plan == envelope["plan"], "team plan changed");
    let batch = Batch {
        options: &route,
        plan: &plan,
        lock: &lock,
        prefix: "team-",
        tool: "shared_memory",
        approved: approve.is_some(),
    };
    let mut notes = vec![];
    let mut status = batch
        .execute(
            |_, call, reply| {
                if let Some(note) = validate(&selection.space, call, reply)? {
                    notes.push(note);
                }
                Ok(())
            },
            || Ok(()),
        )
        .await?;
    status["notes"] = json!(notes);
    Ok(status)
}

fn validate(space: &str, call: &Value, reply: &Value) -> Result<Option<Value>> {
    ensure!(
        reply["failed"] == false && reply["operation_id"] == call["operation_id"],
        "unconfirmed team operation"
    );
    let output = &reply["output"];
    let provider = &call["body"]["stratum_provider"];
    match provider["input_type"].as_str() {
        Some("access") => ensure!(
            output["space"] == space
                && matches!(output["role"].as_str(), Some("contributor" | "curator")),
            "insufficient team access"
        ),
        Some("lookup") => ensure!(
            output["match"] == "none",
            "existing or ambiguous note, reconcile before writing"
        ),
        Some("put") => {
            for field in ["id", "version"] {
                ensure!(
                    output[field]
                        .as_str()
                        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                    "invalid team receipt"
                );
            }
            return Ok(Some(
                json!({"id":output["id"],"version":output["version"],"redacted":output["redacted"]}),
            ));
        }
        _ => anyhow::bail!("invalid team request"),
    }
    Ok(None)
}

#[test]
fn invalid_or_ambiguous_responses_stop_the_batch() {
    for (op, output) in [
        ("access", json!({"space":"team-other","role":"curator"})),
        ("access", json!({"space":"team-alpha","role":"reader"})),
        ("lookup", json!({"match":"multiple"})),
        ("lookup", json!({"match":"one"})),
        ("put", json!({"id":"a".repeat(32)})),
        ("put", json!({"id":"bad","version":"a".repeat(32)})),
    ] {
        let call = json!({"operation_id":"test","body":{"stratum_provider":{"input_type":op}}});
        let reply = json!({"operation_id":"test","failed":false,"output":output});
        assert!(validate("team-alpha", &call, &reply).is_err());
    }
}
