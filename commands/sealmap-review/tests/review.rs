use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::{tempdir, TempDir};
fn setup() -> TempDir {
    let d = tempdir().unwrap();
    let mock = d.path().join("stratum");
    fs::write(&mock,r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4 $5 $6 $7 $8 $9" = "--json app invoke 0123456789abcdef0123456789abcdef shared_chat --yes --origin https://node.invalid --operation-id"
test -z "${STRATUM_CONNECT-}"
printf '%s\n' "${10}" >> ids
IFS= read -r body || :
printf '%s\n' "$body" >> calls
case "$MODE" in
 lost) exit 1;;
 wrong) reply='{"panel":1,"title":"risk","failure":"oops","confidence":"low","evidence":"invented"}';;
 none) reply='{"none":true}';;
 hostile) reply='{"\\u001b[31mRED":1,"panel":1,"title":"risk","failure":"oops","confidence":"low","evidence":"A --> B"}';;
 *) reply='{"panel":1,"title":"risk","failure":"oops","confidence":"low","evidence":"A --> B"}';;
esac
printf '{"failed":false,"operation_id":"%s","output":{"text":"%s"}}\n' "${10}" "$(printf '%s' "$reply" | sed 's/"/\\"/g')"
"#).unwrap();
    fs::set_permissions(mock, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(d.path().join("private.md"),"secret narrative\n```rust\nsecret code\n```\n```mermaid\nflowchart LR\nA --> B\nB --> Open\n%% DEBT private\n```\nsecret suffix\n").unwrap();
    d
}
fn cli(d: &Path, mode: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-sealmap-review"))
        .args(args)
        .current_dir(d)
        .env("MODE", mode)
        .env("STRATUM_CONNECT", "local")
        .env(
            "PATH",
            format!("{}:{}", d.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap()
}
fn prep(d: &Path, more: &[&str]) -> Output {
    let mut args = vec![
        "prepare",
        "out",
        "--installation",
        "0123456789abcdef0123456789abcdef",
        "--origin",
        "https://node.invalid",
        "--revision",
        "3",
        "--data-class",
        "private",
        "private.md",
    ];
    args.extend(more);
    cli(d, "", &args)
}
fn digest(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout)
        .unwrap()
        .split_whitespace()
        .last()
        .unwrap()
        .to_string()
}
fn read(d: &Path, file: &str) -> Value {
    serde_json::from_slice(&fs::read(d.join(file)).unwrap()).unwrap()
}
#[test]
fn only_approved_diagrams_leave_the_workspace() {
    let dir = setup();
    let d = dir.path();
    let sha = digest(prep(d, &["--blind"]));
    assert!(!d.join("calls").exists());
    let p = read(d, "out/preview.json");
    assert_eq!(p["calls"].as_array().unwrap().len(), 2);
    assert_eq!(
        fs::metadata(d.join("out/preview.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let args = ["send", "out", "--approve", &sha];
    let out = cli(d, "good", &args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!cli(d, "good", &args).status.success());
    let calls = fs::read_to_string(d.join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2);
    for (i, s) in calls.lines().enumerate() {
        let value: Value = serde_json::from_str(s).unwrap();
        assert_eq!(value, p["calls"][i]["body"]);
        let input = value["stratum_provider"]["input"].as_str().unwrap();
        assert_eq!(
            value,
            json!({"stratum_provider":{"revision":3,"data_class":"private","input":input}})
        );
        assert!(input.contains("A --> B") && input.contains("B --> Open"));
        assert!(!s.contains("secret") && !s.contains("private.md") && !s.contains("DEBT"));
    }
    let audit = ["check", "out", "--digest", &sha, "--receipts"];
    assert!(cli(d, "", &audit).status.success());
    fs::write(d.join("out/run/0.reply.json"), "{}").unwrap();
    assert!(!cli(d, "", &audit).status.success());
    let f = read(d, "out/run/findings.json");
    assert_eq!(f["reviews"][0]["result"]["status"], "unverified");
    assert_eq!(f["reviews"][1]["result"]["source_index"], 0);
    assert_ne!(f["reviews"][0]["operation"], f["reviews"][1]["operation"]);
}
#[test]
fn drift_tamper_and_wrong_approval_do_not_invoke() {
    let dir = setup();
    let d = dir.path();
    let sha = digest(prep(d, &[]));
    assert!(cli(d, "", &["check", "out", "--digest", &sha])
        .status
        .success());
    assert!(!cli(d, "", &["send", "out", "--approve", "oops"])
        .status
        .success());
    let file = d.join("private.md");
    let orig = fs::read(&file).unwrap();
    fs::write(&file, "changed").unwrap();
    let args = ["send", "out", "--approve", &sha];
    assert!(!cli(d, "", &args).status.success());
    fs::write(file, orig).unwrap();
    fs::write(d.join("out/preview.json"), "{}").unwrap();
    assert!(!cli(d, "", &args).status.success());
    assert!(!d.join("calls").exists());
}
#[test]
fn failure_never_retries_or_claims_completion() {
    for mode in ["lost", "wrong"] {
        let dir = setup();
        let d = dir.path();
        let sha = digest(prep(d, &[]));
        let args = ["send", "out", "--approve", &sha];
        for _ in 0..2 {
            assert!(!cli(d, mode, &args).status.success());
        }
        assert_eq!(
            fs::read_to_string(d.join("calls")).unwrap().lines().count(),
            1
        );
        assert!(d.join("out/run/0.started.json").exists());
        assert!(!d.join("out/run/findings.json").exists());
    }
}
#[test]
fn a_malformed_finding_is_refused_without_repeating_the_reply() {
    let dir = setup();
    let d = dir.path();
    let sha = digest(prep(d, &[]));
    let out = cli(d, "hostile", &["send", "out", "--approve", &sha]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("finding has a missing, mistyped or unknown field"),
        "{err:?}"
    );
    assert!(!err.contains('\u{1b}') && !err.contains("RED"), "{err:?}");
    assert!(!d.join("out/run/findings.json").exists());
}
#[test]
fn split_whole_panels_and_bound_spend() {
    let dir = setup();
    let d = dir.path();
    let panel = format!(
        "~~~mermaid\nflowchart LR\nA --> B\n%% {}\n~~~\n",
        "á".repeat(2300)
    );
    fs::write(d.join("private.md"), panel.repeat(2)).unwrap();
    assert!(!prep(d, &["--max-calls", "3"]).status.success());
    let sha = digest(prep(d, &["--lens", "premortem"]));
    let calls = read(d, "out/preview.json")["calls"].clone();
    assert_eq!(calls.as_array().unwrap().len(), 2);
    for c in calls.as_array().unwrap() {
        let input = c["body"]["stratum_provider"]["input"].as_str().unwrap();
        assert!(input.len() <= 8192 && input.matches("A --> B").count() == 1);
    }
    assert!(cli(d, "none", &["send", "out", "--approve", &sha])
        .status
        .success());
    assert_eq!(
        read(d, "out/run/findings.json")["reviews"][1]["result"]["status"],
        "no_finding_reported"
    );
}
#[test]
fn refuse_ambiguous_or_oversized_scope() {
    let dir = setup();
    let d = dir.path();
    for opts in [vec!["--panel", "2"], vec!["--max-calls", "0"]] {
        assert!(!prep(d, &opts).status.success());
    }
    for text in [
        "no diagram",
        "```mermaid\nflowchart LR\nprivate",
        &format!("```mermaid\n{}\n```", "x".repeat(8000)),
    ] {
        fs::write(d.join("private.md"), text).unwrap();
        assert!(!prep(d, &[]).status.success());
    }
    assert!(!d.join("out").exists());
}
