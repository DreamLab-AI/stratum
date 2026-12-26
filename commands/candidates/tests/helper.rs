use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-candidates"))
        .current_dir(d)
        .env("STRATUM_MEMBER_MEMORY_SOCKET", d.join("absent.sock"))
        .args(args)
        .output()
        .unwrap()
}
fn digest(d: &Path, file: &str) -> String {
    format!("{:x}", Sha256::digest(fs::read(d.join(file)).unwrap()))
}
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../skills/engineering/voyager-skill-library/examples/slots.json"
    ))
    .unwrap()
}
fn verify(d: &Path, h: Value) -> Output {
    fs::write(d.join("helper"), h.to_string()).unwrap();
    run(
        d,
        &[
            "helper",
            "verify",
            "helper",
            "--reviewed",
            &digest(d, "helper"),
            "receipt",
        ],
    )
}
fn read(d: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(d.join(name)).unwrap()).unwrap()
}
fn published_error(d: &Path, digest: &str) -> String {
    let o = run(d, &["helper", "publish", "receipt", "--approve", digest]);
    assert!(!o.status.success());
    String::from_utf8(o.stderr).unwrap()
}
#[test]
fn invalid_sources_and_failed_examples_never_enter_receipts() {
    for (code, expected) in [
        ("import socket\ndef solve(x): return x", "static_rejection"),
        ("def solve(x): return open('data')", "static_rejection"),
        ("def solve(x): return x.__class__", "static_rejection"),
        ("@print\ndef solve(x): return x", "static_rejection"),
        ("def solve(x): return x", "test_failed"),
        (
            "def solve(x): return 0 if x == -6 else x % 5",
            "example_failed",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = fixture();
        h["code"] = json!(code);
        let o = verify(dir.path(), h);
        assert!(!o.status.success());
        let r = read(dir.path(), "receipt");
        assert_eq!(r["status"], expected);
        assert!(r["helper"].is_null());
        assert!(!r.to_string().contains("solve"));
    }
}
#[test]
fn stale_forged_or_changed_evidence_is_refused_before_connection() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(verify(d, fixture()).status.success());
    let mut r = read(d, "receipt");
    assert_eq!(r["passed"], 4);
    let original = digest(d, "receipt");
    assert!(published_error(d, &original).contains("private member memory unavailable"));
    r["helper"]["meta"]["example"]["expected"] = json!(0);
    let forged = r#"{"meta":{"name":"slot_index","version":1,"description":"Wrap a signed event offset into one of five rotating slots.","example":{"input":-6,"expected":0}},"code":"def solve(x): return x % 5","tests":[{"input":-1,"expected":4},{"input":0,"expected":0},{"input":17,"expected":2}]}"#;
    r["source"] = json!(format!("{:x}", Sha256::digest(forged)));
    fs::write(d.join("receipt"), r.to_string()).unwrap();
    assert!(published_error(d, &original).contains("digest mismatch"));
    assert!(published_error(d, &digest(d, "receipt")).contains("fresh verification failed"));
    r["checked_at"] = json!(1);
    fs::write(d.join("receipt"), r.to_string()).unwrap();
    assert!(published_error(d, &digest(d, "receipt")).contains("stale or future"));
}
#[test]
fn extract_winner_requires_matching_review_and_new_example() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(
        d.join("spec"),
        include_bytes!("../../../skills/engineering/tree-search-coder/examples/local.json"),
    )
    .unwrap();
    fs::write(
        d.join("meta"),
        include_bytes!("../../../skills/engineering/voyager-skill-library/examples/metadata.json"),
    )
    .unwrap();
    assert!(run(d, &["plan", "spec", "job"]).status.success());
    assert!(run(
        d,
        &["collect", "job", "--approve", &digest(d, "job/plan.json")]
    )
    .status
    .success());
    let id = digest(d, "job/review.json");
    let winner = [
        "helper",
        "winner",
        "job",
        "--reviewed",
        &id,
        "--metadata",
        "meta",
        "out",
    ];
    assert!(!run(d, &winner).status.success());
    assert!(run(d, &["score", "job", "--reviewed", &id])
        .status
        .success());
    assert!(run(d, &winner).status.success());
    assert_eq!(read(d, "out"), fixture());
    let mut h = read(d, "out");
    h["meta"]["example"] = h["tests"][0].clone();
    assert!(!verify(d, h).status.success());
    assert!(!d.join("receipt").exists());
}
