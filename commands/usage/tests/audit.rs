use serde_json::Value;
use std::{fs, os::unix::fs::symlink, process::Command};
fn usage() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stratum-usage"));
    c.args(["--days", "1", "--until", "2026-01-01"]);
    c
}
fn json(c: &mut Command) -> Value {
    let result = c.arg("--json").output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(!String::from_utf8_lossy(&result.stdout).contains("private-"));
    serde_json::from_slice::<Value>(&result.stdout).unwrap()["usage"].take()
}
const EXAMPLES: &str = "../../skills/engineering/token-audit/examples";
#[test]
fn distinct_harness_accounting_and_boundary() {
    let r = json(usage().args([EXAMPLES, EXAMPLES]));
    assert_eq!(r["files"], 2);
    assert_eq!(r["total"]["tokens"], 210);
    assert_eq!(r["total"]["sessions"], 3);
    assert_eq!(r["total"]["events"], 3);
    assert_eq!(r["total"]["uncached_input"], 22);
    assert_eq!(r["total"]["output"], 18);
    assert_eq!(r["total"]["reasoning_in_output"], 6);
    assert_eq!(r["total"]["cache_read"], 150);
    assert_eq!(r["total"]["cache_read_basis_points"], 7812);
    assert_eq!(r["by_source"]["subagent"]["tokens"], 5);
    assert_eq!(r["by_source"]["exec"]["tokens"], 100);
    assert_eq!(r["by_hour"]["12"]["tokens"], 110);
    assert_eq!(r["by_day"]["2026-01-01"]["sessions"], 3);
    assert_eq!(r["by_project"].as_object().unwrap().len(), 1);
    assert_eq!(r["first_observed_input"], 102);
    assert_eq!(r["mcp_servers"]["docs"], 1);
    assert_eq!(r["tools"]["exec_command"], 1);
    assert_eq!(r["delegation_calls"], 1);
    assert_eq!(r["web_calls"], 1);
    assert_eq!(r["repeated_usage"], 2);
    assert_eq!(r["invalid_records"], 0);
}
#[test]
fn bad_input_and_links() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("link.jsonl");
    symlink(
        fs::canonicalize(format!("{EXAMPLES}/claude.jsonl")).unwrap(),
        &link,
    )
    .unwrap();
    assert!(!usage().arg(&link).output().unwrap().status.success());
    let mut bytes = vec![b'x'; 16 * 1024 * 1024 + 1];
    bytes.extend_from_slice(br#"
{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":30},"last_token_usage":{"input_tokens":5,"cached_input_tokens":10,"output_tokens":25}}}}
{"type":"user","content":"private-text"}
{"partial""#);
    fs::write(tmp.path().join("bad.jsonl"), bytes).unwrap();
    let r = json(usage().arg(tmp.path()).arg("--processes"));
    assert_eq!(r["invalid_records"], 3);
    assert_eq!(r["total"]["events"], 0);
    assert_eq!(r["files"], 1);
    assert!(r["live_processes"].is_object());
}
#[test]
fn table_and_days() {
    let result = Command::new(env!("CARGO_BIN_EXE_stratum-usage"))
        .args([EXAMPLES, "--days", "0"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let text = usage().args([EXAMPLES, "--top", "1"]).output().unwrap();
    let report = String::from_utf8(text.stdout).unwrap();
    assert!(report.contains("210 tokens"));
    assert!(report.contains("78.12%"));
    assert!(!report.contains("private-"));
}

#[test]
fn overlapping_exports_do_not_repeat_calls_or_tools() {
    let copy = tempfile::tempdir().unwrap();
    for name in ["codex.jsonl", "claude.jsonl"] {
        fs::copy(format!("{EXAMPLES}/{name}"), copy.path().join(name)).unwrap();
    }
    let r = json(usage().arg(EXAMPLES).arg(copy.path()));
    assert_eq!(r["files"], 4);
    assert_eq!(r["total"]["tokens"], 210);
    assert_eq!(r["tools"]["exec_command"], 1);
    assert_eq!(r["mcp_servers"]["docs"], 1);
    assert_eq!(r["web_calls"], 1);
    assert_eq!(r["delegation_calls"], 1);
}
