use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::{tempdir, TempDir};

fn cmd(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stratum-candidates"));
    c.current_dir(dir).env(
        "PATH",
        format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()),
    );
    c
}
fn run(dir: &Path, args: &[&str]) -> Output {
    cmd(dir).args(args).output().unwrap()
}
fn field(result: Output, status: i32, name: &str) -> String {
    assert_eq!(result.status.code(), Some(status), "{result:?}");
    let v: Value = serde_json::from_slice(&result.stdout).unwrap();
    v[name].as_str().unwrap().into()
}
fn spec(name: &str) -> Value {
    serde_json::from_slice(
        &fs::read(format!(
            "../../skills/engineering/tree-search-coder/examples/{name}.json"
        ))
        .unwrap(),
    )
    .unwrap()
}
fn plan(spec: Value) -> (TempDir, String) {
    let root = tempdir().unwrap();
    fs::write(root.path().join("in"), spec.to_string()).unwrap();
    let hash = field(run(root.path(), &["plan", "in", "job"]), 0, "plan");
    (root, hash)
}
fn result(d: &Path) -> Value {
    serde_json::from_slice(&fs::read(d.join("job/result.json")).unwrap()).unwrap()
}
fn fake(dir: &Path) {
    let path = dir.join("stratum");
    fs::write(&path,r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4 $5 $6 $7 $8 $9" = "--json app invoke 0123456789abcdef0123456789abcdef shared_chat --yes --origin https://node.invalid --operation-id"
test -f "job/dispatch/${10}.start.json"
cat >>sent
echo "${10}" >>calls
if [ -e bad ]; then echo '{"operation_id":"wrong","failed":false,"output":{"text":"bad"}}';exit 0;fi
printf '{"failed":false,"operation_id":"%s","output":{"text":"def solve(x): return x %% 5"}}\n' "${10}"
"#).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
#[test]
fn shortest_passing_candidate_and_single_use() {
    let (root, hash) = plan(spec("local"));
    let d = root.path();
    let review = field(run(d, &["collect", "job", "--approve", &hash]), 0, "review");
    assert!(!d.join("job/trace.jsonl").exists());
    let score = ["score", "job", "--reviewed", &review];
    assert!(run(d, &score).status.success());
    let v = result(d);
    assert_eq!(v["best"], 3);
    assert_eq!(v["branches"][0]["cases"], json!(["wrong", "pass", "pass"]));
    assert_eq!(v["branches"][1]["passed"], 3);
    assert!(!run(d, &score).status.success());
}
#[test]
fn malformed_and_changed_inputs() {
    let mut input = spec("local");
    input["cases"] = json!([]);
    let root = tempdir().unwrap();
    let d = root.path();
    fs::write(d.join("spec"), input.to_string()).unwrap();
    assert!(!run(d, &["plan", "spec", "out"]).status.success());
    let (root, h) = plan(spec("model"));
    let d = root.path();
    fake(d);
    fs::write(d.join("job/plan.json"), "{}").unwrap();
    assert!(!run(d, &["collect", "job", "--approve", &h])
        .status
        .success());
    assert!(!d.join("calls").exists());
}
#[test]
fn simultaneous_collectors_stop_before_third_call() {
    let (root, h) = plan(spec("model"));
    let d = root.path();
    fake(d);
    let spawn = || {
        cmd(d)
            .args(["collect", "job", "--approve", &h])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let mut runs = [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()];
    runs.sort_by_key(|r| r.status.code());
    assert_eq!(runs[0].status.code(), Some(1));
    assert_eq!(runs[1].status.code(), Some(3));
    let status: Value = serde_json::from_slice(&runs[1].stdout).unwrap();
    assert_eq!(status["reserved_microusd"], 400000);
    assert_eq!(status["halted"], "spend_cap");
    assert_eq!(
        fs::read_to_string(d.join("calls")).unwrap().lines().count(),
        2
    );
    let sent = fs::read_to_string(d.join("sent")).unwrap();
    let requests = serde_json::Deserializer::from_str(&sent)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let input = request["stratum_provider"]["input"].as_str().unwrap();
        assert_eq!(input.split_once('\n').unwrap().1, spec("model")["task"]);
        assert_eq!(
            request,
            json!({"stratum_provider":{"revision":2,"data_class":"public","input":input}})
        );
    }
    assert!(sent.contains("boundary cases first"));
    assert!(!d.join("job/result.json").exists());
    assert!(run(
        d,
        &[
            "score",
            "job",
            "--reviewed",
            status["review"].as_str().unwrap()
        ]
    )
    .status
    .success());
    assert_eq!(result(d)["halted"], "spend_cap");
}
#[test]
fn uncertain_charge_and_changed_review() {
    let (root, h) = plan(spec("model"));
    let d = root.path();
    fake(d);
    fs::write(d.join("bad"), "").unwrap();
    let collected = run(d, &["collect", "job", "--approve", &h]);
    assert_eq!(collected.status.code(), Some(3));
    let s: Value = serde_json::from_slice(&collected.stdout).unwrap();
    assert_eq!(s["halted"], "unconfirmed_call");
    assert_eq!(s["reserved_microusd"], 200000);
    assert_eq!(s["count"], 0);
    assert_eq!(
        fs::read_to_string(d.join("calls")).unwrap().lines().count(),
        1
    );
    let (root, h) = plan(spec("local"));
    let d = root.path();
    let reviewed = field(run(d, &["collect", "job", "--approve", &h]), 0, "review");
    fs::write(d.join("job/review.json"), "{}").unwrap();
    assert!(!run(d, &["score", "job", "--reviewed", &reviewed])
        .status
        .success());
    assert!(!d.join("job/trace.jsonl").exists());
}
#[test]
fn timeout_exception_and_fresh_interpreters() {
    let mut s = spec("local");
    s["local"] = json!([
        "def solve(x):\n    while True: pass",
        "def solve(x): return 1/0",
        "def solve(x, state=[]):\n    assert not state\n    state.append(x)\n    return x % 5"
    ]);
    s["timeout_seconds"] = json!(1);
    let (root, h) = plan(s);
    let d = root.path();
    let review = field(run(d, &["collect", "job", "--approve", &h]), 0, "review");
    assert!(run(d, &["score", "job", "--reviewed", &review])
        .status
        .success());
    let v = result(d);
    assert_eq!(v["branches"][0]["cases"][0], "timeout");
    assert_eq!(v["branches"][1]["cases"][0], "exception");
    assert_eq!(v["best"], 3);
}
#[test]
fn no_passing_case_has_no_winner() {
    let mut s = spec("local");
    s["local"] = json!(["def solve(x): return -1", "pass"]);
    let (root, h) = plan(s);
    let d = root.path();
    let review = field(run(d, &["collect", "job", "--approve", &h]), 0, "review");
    assert_eq!(
        run(d, &["score", "job", "--reviewed", &review])
            .status
            .code(),
        Some(4)
    );
    assert!(result(d)["best"].is_null());
}

#[test]
fn cap_refuses_before_first_call_and_no_unlimited_mode() {
    let mut s = spec("model");
    s["cap_microusd"] = json!(199999);
    let (root, h) = plan(s.clone());
    let d = root.path();
    fake(d);
    let collected = run(d, &["collect", "job", "--approve", &h]);
    assert_eq!(collected.status.code(), Some(3));
    assert!(!d.join("calls").exists());
    let r: Value = serde_json::from_slice(&collected.stdout).unwrap();
    assert_eq!(r["halted"], "spend_cap");
    assert_eq!(r["reserved_microusd"], 0);
    assert!(!run(
        d,
        &["score", "job", "--reviewed", r["review"].as_str().unwrap()]
    )
    .status
    .success());
    assert!(!d.join("job/result.json").exists());
    s.as_object_mut().unwrap().remove("cap_microusd");
    fs::write(d.join("nocap"), s.to_string()).unwrap();
    assert!(!run(d, &["plan", "nocap", "out"]).status.success());
}

#[test]
fn partial_leader_is_not_a_passing_result() {
    let mut s = spec("local");
    s["local"] = json!(["def solve(x): return abs(x) % 5", "def solve(x): return 0"]);
    let (root, h) = plan(s);
    let d = root.path();
    let review = field(run(d, &["collect", "job", "--approve", &h]), 0, "review");
    assert_eq!(
        run(d, &["score", "job", "--reviewed", &review])
            .status
            .code(),
        Some(4)
    );
    let r = result(d);
    assert_eq!(r["best"], 1);
    assert_eq!(r["all_passed"], false);
    assert_eq!(r["branches"][0]["passed"], 2);
}
