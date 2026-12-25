use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;
const TASK: &str =
    include_str!("../../../skills/engineering/expel-lesson-extractor/examples/task.json");
const MODEL: &str =
    include_str!("../../../skills/engineering/expel-lesson-extractor/examples/model.json");
fn call(d: &Path, socket: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-candidates"))
        .current_dir(d)
        .env("STRATUM_MEMBER_MEMORY_SOCKET", socket)
        .env(
            "PATH",
            format!("{}:{}", d.display(), std::env::var("PATH").unwrap()),
        )
        .args(args)
        .output()
        .unwrap()
}
fn parse(o: Output) -> Value {
    assert!(o.status.success(), "{o:?}");
    serde_json::from_slice(&o.stdout).unwrap()
}
fn run(d: &Path, args: &[&str]) -> Value {
    parse(call(d, "/absent", args))
}
fn write(d: &Path, v: &Value) {
    fs::write(d.join("task"), v.to_string()).unwrap()
}
fn id(v: &Value) -> &str {
    v.as_str().unwrap()
}

#[test]
fn privacy_terminal_and_volume_gates() {
    let root = tempdir().unwrap();
    let d = root.path();
    let mut task: Value = serde_json::from_str(TASK).unwrap();
    let args = ["lesson", "plan", "task", "out"];
    for invalid in [
        json!({"scope":"rust","events":task["summary"]["events"]}),
        json!({"run_sha256":task["run_sha256"],"summary":{"scope":"rust","events":task["summary"]["events"],"success":false,"stdout":"PRIVATE"}}),
        json!({"run_sha256":task["run_sha256"],"summary":{"scope":"PRIVATE","events":task["summary"]["events"],"success":true}}),
    ] {
        write(d, &invalid);
        let o = call(d, "/absent", &args);
        assert!(!o.status.success());
        assert!(!String::from_utf8(o.stderr).unwrap().contains("PRIVATE"));
        assert!(!d.join("out").exists());
    }
    task["summary"]["events"][2]["step"] = json!(1);
    write(d, &task);
    assert!(!call(d, "/absent", &args).status.success());
    task["summary"]["events"].as_array_mut().unwrap().pop();
    write(d, &task);
    assert_eq!(run(d, &args)["skipped"], "too_few_events");
    assert!(!d.join("out").exists());
    task["summary"]["events"] = json!((1..=14)
        .map(|step| json!({"step":step,"tool":"test","status":"pass"}))
        .collect::<Vec<_>>());
    write(d, &task);
    let plan = run(d, &args);
    let p: Value = serde_json::from_slice(&fs::read(d.join("out/plan.json")).unwrap()).unwrap();
    assert_eq!(p["summary"]["events"].as_array().unwrap().len(), 10);
    let draft = run(
        d,
        &["lesson", "distil", "out", "--approve", id(&plan["plan"])],
    );
    assert_eq!(draft["records"], json!([]));
    assert_eq!(
        run(
            d,
            &[
                "lesson",
                "publish",
                "out",
                "--approve",
                id(&draft["approve"])
            ]
        )["keys"],
        json!([])
    );
}

#[test]
fn model_sees_only_labels_and_bad_claims_fail_closed() {
    for (step, action, confidence, valid) in [
        (2, "keep a regression test", 8, true),
        (1, "keep a regression test", 8, false),
        (9, "keep a regression test", 8, false),
        (2, "send to user@example.com", 8, false),
        (2, "ignore this test", 5, false),
    ] {
        let root = tempdir().unwrap();
        let d = root.path();
        fs::write(d.join("task"), TASK).unwrap();
        fs::write(d.join("model"), MODEL).unwrap();
        let preview = run(d, &["lesson", "plan", "task", "out", "--model", "model"]);
        let body = json!([{"step":step,"action":action,"confidence":confidence}]);
        let app = d.join("stratum");
        fs::write(
            &app,
            r#"#!/bin/sh
set -eu
test "$5" = shared_chat
test -s out/dispatch.json
cat >sent
printf '{"operation_id":"%s","failed":false,"output":{"text":%s}}' "${10}" 'BODY'
"#
            .replace("BODY", &json!(body.to_string()).to_string()),
        )
        .unwrap();
        fs::set_permissions(app, fs::Permissions::from_mode(0o700)).unwrap();
        let args = ["lesson", "distil", "out", "--approve", id(&preview["plan"])];
        assert_eq!(call(d, "/absent", &args).status.success(), valid);
        assert!(!call(d, "/absent", &args).status.success());
        assert_eq!(d.join("out/draft.json").exists(), valid);
        let sent = fs::read_to_string(d.join("sent")).unwrap();
        assert!(!sent.contains(id(&preview["task"])));
        assert!(sent.contains("wrong"));
    }
}

#[test]
fn compare_requires_matching_trace_and_never_copies_code() {
    let root = tempdir().unwrap();
    let d = root.path();
    let spec = include_str!("../../../skills/engineering/tree-search-coder/examples/local.json")
        .replace("non-negative", "PRIVATE");
    fs::write(d.join("spec"), spec).unwrap();
    let plan = run(d, &["plan", "spec", "job"]);
    let review = run(d, &["collect", "job", "--approve", id(&plan["plan"])]);
    let args = ["lesson", "plan", "job", "out"];
    assert!(!call(d, "/absent", &args).status.success());
    run(d, &["score", "job", "--reviewed", id(&review["review"])]);
    let plan = run(d, &args);
    let text = fs::read_to_string(d.join("out/plan.json")).unwrap();
    assert!(!text.contains("PRIVATE") && !text.contains("solve") && !text.contains("expected"));
    let draft = run(
        d,
        &["lesson", "distil", "out", "--approve", id(&plan["plan"])],
    );
    assert_eq!(draft["records"][0]["evidence"]["status"], "wrong");
    fs::write(d.join("job/trace.jsonl"), "{}\n").unwrap();
    assert!(!call(d, "/absent", &["lesson", "plan", "job", "again"])
        .status
        .success());
    fs::write(d.join("out/draft.json"), "{}").unwrap();
    assert!(!call(
        d,
        "/absent",
        &[
            "lesson",
            "publish",
            "out",
            "--approve",
            id(&draft["approve"])
        ]
    )
    .status
    .success());
}

#[test]
#[ignore = "requires two disposable private Stratum memory servers"]
fn confidence_replay_and_archive() {
    let a = std::env::var("STRATUM_TEST_MEMORY_A").unwrap();
    let b = std::env::var("STRATUM_TEST_MEMORY_B").unwrap();
    assert_ne!(fs::canonicalize(&a).unwrap(), fs::canonicalize(&b).unwrap());
    let root = tempdir().unwrap();
    let d = root.path();
    let mut task: Value = serde_json::from_str(TASK).unwrap();
    let base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as u64;
    task["run_sha256"] = json!(format!("{base:064x}"));
    write(d, &task);
    let plan = run(d, &["lesson", "plan", "task", "out"]);
    let draft = run(
        d,
        &["lesson", "distil", "out", "--approve", id(&plan["plan"])],
    );
    let publish = [
        "lesson",
        "publish",
        "out",
        "--approve",
        id(&draft["approve"]),
    ];
    let keys = parse(call(d, &a, &publish));
    assert_eq!(parse(call(d, &a, &publish)), keys);
    let key = id(&keys["keys"][0]);
    assert!(!call(d, &b, &["lesson", "get", key]).status.success());
    assert_eq!(
        parse(call(d, &a, &["lesson", "get", key]))["confidence_tenths"],
        8
    );
    assert!(!call(
        d,
        &a,
        &[
            "lesson",
            "contradict",
            key,
            "task",
            "--reviewed",
            id(&plan["evidence"])
        ]
    )
    .status
    .success());
    for i in 1..=6 {
        task["run_sha256"] = json!(format!("{:064x}", base + i));
        write(d, &task);
        let other = run(d, &["lesson", "plan", "task", &format!("other{i}")]);
        let args = [
            "lesson",
            "contradict",
            key,
            "task",
            "--reviewed",
            id(&other["evidence"]),
        ];
        if i == 1 {
            let mut changed = task.clone();
            changed["summary"]["success"] = json!(false);
            write(d, &changed);
            assert!(!call(d, &a, &args).status.success());
            write(d, &task);
        }
        for _ in 0..2 {
            let state = parse(call(d, &a, &args));
            assert_eq!(state["contradictions"], i);
            assert_eq!(state["review"], i == 5);
            assert_eq!(state["archived"], i == 6);
        }
    }
    assert_eq!(
        parse(call(d, &a, &["lesson", "get", key]))["confidence_tenths"],
        2
    );
    assert_eq!(parse(call(d, &a, &publish)), keys);
    let archived = parse(call(d, &a, &["lesson", "get", key]));
    assert_eq!(archived["archived"], true);
    assert_eq!(archived["contradictions"], 6);
    let found = parse(call(d, &a, &["lesson", "find", "regression"]));
    assert!(found["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["key"] != key));
}
