//! The two binaries as the fake container engine runs them: environment
//! from the process, `--lease-dir` appended, one JSON line on standard
//! output, and the exit code.

#[path = "../../stratum-node-sdk/tests/support/mod.rs"]
mod support;

use std::process::Command;
use std::time::Duration;

use stratum_node_sdk::clock::ManualClock;
use support::{ScriptedLeaseSocket, Step};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

fn command(binary: &str, server: &ScriptedLeaseSocket) -> Command {
    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("STRATUM_LEASE_SECRET", "11".repeat(32))
        .env("STRATUM_LEASE_DEADLINE", "4000000000")
        .env("STRATUM_POD", format!("/pods/{OWNER}/"))
        .env("STRATUM_INSTALLATION", "22".repeat(16))
        .env("STRATUM_PERIOD", "5")
        .arg("--lease-dir")
        .arg(server.dir());
    command
}

#[test]
fn e3b_8b_stratum_report_runs_from_its_environment_and_lease_dir() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let ack = format!(r#"{{"job":"{}","state":"succeeded"}}"#, "33".repeat(16));
    let server = ScriptedLeaseSocket::start(
        &clock,
        vec![
            Step::status(200, b"listing"),
            Step::status(404, b""),
            Step::status(201, b""),
            Step::status(404, b""),
            Step::status(200, ack.as_bytes()),
        ],
    );
    let output = command(env!("CARGO_BIN_EXE_stratum-report"), &server)
        .output()
        .expect("run stratum-report");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let line: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one JSON line");
    assert_eq!(line["outcome"], "created");
    assert_eq!(line["state"], "succeeded");
    let targets: Vec<String> = server
        .recorded()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    assert_eq!(
        targets,
        [
            format!("GET /pods/{OWNER}/reports-input/"),
            format!("HEAD /pods/{OWNER}/reports-input/stratum-report.pause"),
            format!("PUT /pods/{OWNER}/reports/{}-5.json", "22".repeat(16)),
            format!("HEAD /pods/{OWNER}/reports-input/stratum-report.pause-result"),
            "POST /_lease/v1/result".to_owned(),
        ]
    );
    let all = format!("{output:?}");
    assert!(
        !all.contains(&"11".repeat(32)),
        "the secret is never printed"
    );
}

#[test]
fn e3b_30_a_missing_environment_is_named_and_exits_1() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let server = ScriptedLeaseSocket::start(&clock, vec![]);
    let output = command(env!("CARGO_BIN_EXE_stratum-report"), &server)
        .env("STRATUM_LEASE_SECRET", "CANARY")
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("STRATUM_LEASE_SECRET"), "{stderr}");
    assert!(!stderr.contains("CANARY"), "{stderr}");
    assert!(server.recorded().is_empty());
}

#[test]
fn e3b_19_stratum_probe_exit_with_exits_with_the_code() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let server = ScriptedLeaseSocket::start(&clock, vec![]);
    let output = command(env!("CARGO_BIN_EXE_stratum-probe"), &server)
        .args(["exit-with", "42"])
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(42));
    let line: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(line, serde_json::json!({"probe":"exit-with","code":42}));
}

#[test]
fn e3b_8b_stratum_probe_plan_mode_runs_each_step_and_writes_its_outcome() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let plan = br#"[["cgroup","--root","/nonexistent"],["refusal","acl"],["exit-with","9"]]"#;
    let server = ScriptedLeaseSocket::start(
        &clock,
        vec![
            Step::status(200, plan),
            Step::status(201, b""),
            Step::error(403, "outside_grant"),
            Step::status(201, b""),
            Step::status(201, b""),
        ],
    );
    let output = command(env!("CARGO_BIN_EXE_stratum-probe"), &server)
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(9), "{output:?}");
    let seen: Vec<String> = server
        .recorded()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    let prefix = format!("/pods/{OWNER}/probe/{}-5-", "22".repeat(16));
    assert_eq!(
        seen,
        [
            format!("GET /pods/{OWNER}/reports-input/probe-plan.json"),
            format!("PUT {prefix}0.json"),
            format!("GET /pods/{OWNER}/probe/.acl"),
            format!("PUT {prefix}1.json"),
            format!("PUT {prefix}2.json"),
        ]
    );
    let refusal = &server.recorded()[3];
    let written: serde_json::Value = serde_json::from_slice(&refusal.body).expect("outcome");
    assert_eq!(written["case"], "acl");
    assert_eq!(written["code"], "outside_grant");
    assert_eq!(refusal.header("If-None-Match"), Some("*"));
}

#[test]
fn a_bad_flag_is_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_stratum-report"))
        .arg("--nope")
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(64));
}
