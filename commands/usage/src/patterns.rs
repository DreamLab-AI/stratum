//! Private, deterministic review of observed shell outcomes. Never persist commands.
use super::{key, DateTime, NaiveDate, Utc, Value};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq)]
struct Action {
    label: String,
    fingerprint: String,
}

// Only closed-vocabulary labels leave this parser. Decline ambiguous shell syntax.
fn action(command: &str) -> Option<Action> {
    if command.len() > 65536
        || command.contains([
            '\n', '\r', ';', '|', '&', '<', '>', '$', '`', '(', ')', '\\', '\'', '"', '#',
        ])
    {
        return None;
    }
    let mut words = command.split_ascii_whitespace();
    let verb = words.next()?;
    let mut sub = words.next()?;
    if verb == "git" && sub == "-C" {
        words.next()?;
        sub = words.next()?;
    }
    match verb {
        "cargo"
            if matches!(
                sub,
                "test" | "check" | "build" | "clippy" | "fmt" | "doc" | "bench"
            ) => {}
        "git"
            if matches!(
                sub,
                "apply" | "merge" | "rebase" | "cherry-pick" | "commit" | "fetch" | "push" | "pull"
            ) => {}
        "go" if matches!(sub, "test" | "build" | "vet") => {}
        "npm" | "pnpm" | "yarn" if matches!(sub, "test" | "build" | "lint" | "install") => {}
        "python" | "python3" if sub == "-m" => {
            sub = words.next()?;
            if !matches!(sub, "pytest" | "unittest" | "mypy" | "ruff") {
                return None;
            }
        }
        "docker" | "podman" if matches!(sub, "build" | "pull" | "push") => {}
        _ => return None,
    }
    let (mut args, mut flags) = (0, 0);
    for word in words {
        if word.starts_with('-') {
            flags += 1
        } else {
            args += 1
        }
    }
    Some(Action {
        label: format!("{verb} {sub} [args:{args} flags:{flags}]"),
        fingerprint: key(command),
    })
}
#[derive(PartialEq)]
enum Outcome {
    Clean,
    Noisy,
    Failed,
}
#[derive(Default)]
struct Call {
    shell: bool,
    action: Option<Action>,
    result: Option<(DateTime<Utc>, Outcome)>,
    conflict: bool,
}
fn merge<T: PartialEq>(slot: &mut Option<T>, value: Option<T>) -> bool {
    let Some(value) = value else { return false };
    if let Some(existing) = slot {
        *existing == value
    } else {
        *slot = Some(value);
        true
    }
}
#[derive(Default)]
pub(super) struct Collector {
    calls: BTreeMap<(String, String), Call>,
    unmatched: usize,
}
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}
fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text(&v["timestamp"])?)
        .ok()
        .map(|d| d.to_utc())
}
fn claude_result(v: &Value, block: &Value) -> Option<(DateTime<Utc>, Outcome)> {
    let detail = &v["toolUseResult"];
    if detail["interrupted"] == true || detail["backgroundTaskId"].is_string() {
        return None;
    }
    let body = block["content"].as_str()?.trim();
    if body.contains("[Tool result missing due to internal error]")
        || body.starts_with("[Request interrupted")
    {
        return None;
    }
    let outcome = if block["is_error"].as_bool()? {
        // Approval refusals and lost results carry no process exit status.
        let code = body
            .strip_prefix("Exit code ")?
            .split_whitespace()
            .next()?
            .parse::<u8>()
            .ok()?;
        if code == 0 {
            return None;
        }
        Outcome::Failed
    } else if detail["stderr"].as_str()?.trim().is_empty() {
        Outcome::Clean
    } else {
        Outcome::Noisy
    };
    Some((timestamp(v)?, outcome))
}
fn codex_action(p: &Value) -> Option<Action> {
    let words = p["command"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    match words.as_slice() {
        [shell, "-lc" | "-c", cmd]
            if matches!(shell.rsplit('/').next()?, "bash" | "sh" | "zsh") =>
        {
            action(cmd)
        }
        _ if words.iter().all(|w| !w.contains(char::is_whitespace)) => action(&words.join(" ")),
        _ => None,
    }
}
fn codex_result(v: &Value) -> Option<(DateTime<Utc>, Outcome)> {
    let p = &v["payload"];
    let code = p["exit_code"].as_i64()?;
    let outcome = match (p["status"].as_str()?, code) {
        ("completed", 0) if p["stderr"].as_str()?.trim().is_empty() => Outcome::Clean,
        ("completed", 0) => Outcome::Noisy,
        ("failed", 1..=255) => Outcome::Failed,
        _ => return None,
    };
    Some((timestamp(v)?, outcome))
}
impl Collector {
    pub(super) fn observe(&mut self, session: &mut String, v: &Value) {
        let p = &v["payload"];
        match v["type"].as_str() {
            Some("session_meta") => {
                *session = text(&p["id"])
                    .map(|s| format!("codex-{}", key(s)))
                    .unwrap_or_default();
            }
            Some("response_item")
                if p["type"] == "function_call" && p["name"] == "exec_command" =>
            {
                // Most rollouts omit exec_command_end. A merged text output alone
                // cannot distinguish stderr or establish a trusted exit status.
                if let Some(id) = text(&p["call_id"]).filter(|_| session.starts_with("codex-")) {
                    self.calls
                        .entry((session.clone(), key(id)))
                        .or_default()
                        .shell = true;
                } else {
                    self.unmatched += 1;
                }
            }
            Some("event_msg") if p["type"] == "exec_command_end" => {
                let Some(id) = text(&p["call_id"]).filter(|_| session.starts_with("codex-")) else {
                    self.unmatched += 1;
                    return;
                };
                let c = self.calls.entry((session.clone(), key(id))).or_default();
                c.shell = true;
                c.conflict |= !merge(&mut c.action, codex_action(p))
                    || !merge(&mut c.result, codex_result(v));
            }
            Some("assistant" | "user") => {
                let Some(blocks) = v["message"]["content"].as_array() else {
                    return;
                };
                let session = text(&v["sessionId"]).map(|s| format!("claude-{}", key(s)));
                for block in blocks {
                    let input = block["type"] == "tool_use"
                        && block["name"] == "Bash"
                        && v["type"] == "assistant";
                    let output = block["type"] == "tool_result" && v["type"] == "user";
                    if !(input || output) {
                        continue;
                    }
                    let Some((s, id)) = session
                        .as_ref()
                        .zip(text(&block[if input { "id" } else { "tool_use_id" }]))
                    else {
                        self.unmatched += 1;
                        continue;
                    };
                    let c = self.calls.entry((s.clone(), key(id))).or_default();
                    if input {
                        c.shell = true;
                        c.conflict |= !merge(
                            &mut c.action,
                            text(&block["input"]["command"]).and_then(action),
                        );
                    } else {
                        c.conflict |= !merge(&mut c.result, claude_result(v, block));
                    }
                }
            }
            _ => {}
        }
    }
    pub(super) fn report(self, from: NaiveDate, to: NaiveDate, files: u64, invalid: u64) -> Value {
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        let mut excluded = self.unmatched;
        let mut outside = 0;
        let end = to.and_hms_opt(23, 59, 59).unwrap().and_utc();
        for ((session, _), call) in self.calls {
            if !call.shell {
                continue;
            }
            let (Some(action), Some((at, outcome)), false) =
                (call.action, call.result, call.conflict)
            else {
                excluded += 1;
                continue;
            };
            if !(from..=to).contains(&at.date_naive()) {
                outside += 1;
                continue;
            }
            let weight = 0.5_f64.powf((end - at).num_seconds() as f64 / (86400. * 14.));
            let g = groups.entry(action.label).or_default();
            g.sessions.insert(session);
            g.commands.insert(action.fingerprint);
            g.last = Some(g.last.map_or(at, |prev| at.max(prev)));
            g.total += weight;
            match outcome {
                Outcome::Clean => {
                    g.clean += 1;
                    g.success += weight
                }
                Outcome::Noisy => g.noisy += 1,
                Outcome::Failed => g.failed += 1,
            }
        }
        let mut rows = Vec::new();
        for (label, g) in groups {
            let n = g.clean + g.noisy + g.failed;
            let sessions = g.sessions.len();
            let effective = g.total * sessions as f64 / n as f64;
            let rate = g.success / g.total;
            let score = lower(rate, effective);
            let gate = if n < 20 {
                "below-sample-floor"
            } else if sessions < 3 {
                "insufficient-sessions"
            } else {
                "review"
            };
            let id = format!("{:x}", Sha256::digest(format!("shell-v1:{label}")));
            rows.push((score,json!({"id":id,"action":label,"samples":n,"sessions":sessions,"distinct_commands":g.commands.len(),
                "clean":g.clean,"ambiguous":g.noisy,"failed":g.failed,"last_seen":g.last,
                "weighted_clean_fraction":rate,"effective_samples":effective,"wilson":score,
                "wilson_uncorrected":lower(rate,g.total),"gate":gate})));
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        json!({"schema":"stratum-shell-patterns-v1","provenance":"judge:trajectory","from":from,"until":to,
            "files":files,"invalid_records":invalid,"excluded_calls":excluded,"outside_window":outside,
            "half_life_days":14,"minimum_samples":20,"minimum_sessions":3,
            "patterns":rows.into_iter().map(|(_,r)|r).collect::<Vec<_>>()})
    }
}
#[derive(Default)]
struct Group {
    sessions: BTreeSet<String>,
    commands: BTreeSet<String>,
    clean: usize,
    noisy: usize,
    failed: usize,
    total: f64,
    success: f64,
    last: Option<DateTime<Utc>>,
}
fn lower(rate: f64, n: f64) -> f64 {
    let z = 1.96;
    let zz = z * z;
    ((rate + zz / (2. * n) - z * ((rate * (1. - rate) + zz / (4. * n)) / n).sqrt()) / (1. + zz / n))
        .clamp(0., 1.)
}
