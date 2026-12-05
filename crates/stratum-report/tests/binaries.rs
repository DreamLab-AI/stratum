//! The two binaries as the fake container engine runs them: environment
//! from the process, `--lease-dir` appended and, for a job with a slot,
//! `--workspace-dir` after it, one JSON line on standard output, and the
//! exit code.

#[path = "../../stratum-node-sdk/tests/support/mod.rs"]
mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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

/// A job with a workspace slot, as the fake engine starts it: the image's
/// arguments first, then `--lease-dir`, then `--workspace-dir`.
fn slot_job(
    binary: &str,
    server: &ScriptedLeaseSocket,
    image_args: &[&str],
    slot: &Path,
) -> Command {
    let mut job = Command::new(binary);
    job.env_clear()
        .env("STRATUM_LEASE_SECRET", "11".repeat(32))
        .env("STRATUM_LEASE_DEADLINE", "4000000000")
        .env("STRATUM_POD", format!("/pods/{OWNER}/"))
        .env("STRATUM_INSTALLATION", "22".repeat(16))
        .env("STRATUM_PERIOD", "5")
        .args(image_args)
        .arg("--lease-dir")
        .arg(server.dir())
        .arg("--workspace-dir")
        .arg(slot);
    job
}

/// Gives back owner access to what `workspace-plant` locked, so the
/// temporary directory declared before it can be removed.
struct RestorePlanted(PathBuf);

impl Drop for RestorePlanted {
    fn drop(&mut self) {
        for name in ["locked-dir", "locked-file"] {
            let path = self.0.join("planted").join(name);
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
    }
}

fn json_line(stdout: &[u8]) -> serde_json::Value {
    serde_json::from_slice(stdout)
        .unwrap_or_else(|err| panic!("one JSON line: {err}: {}", String::from_utf8_lossy(stdout)))
}

#[test]
fn e3b_13_stratum_report_accepts_the_appended_workspace_dir_and_does_not_use_it() {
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
    let slot = tempfile::tempdir().expect("slot");
    fs::write(slot.path().join("kept"), b"kept").expect("write");
    let output = slot_job(
        env!("CARGO_BIN_EXE_stratum-report"),
        &server,
        &[],
        slot.path(),
    )
    .output()
    .expect("run stratum-report");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let line = json_line(&output.stdout);
    assert_eq!(line["outcome"], "created");
    assert_eq!(server.recorded().len(), 5, "the same five requests");
    let names: Vec<_> = fs::read_dir(slot.path())
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["kept"], "the slot is untouched");
    assert_eq!(fs::read(slot.path().join("kept")).expect("read"), b"kept");
}

#[test]
fn e3b_13_stratum_probe_takes_the_workspace_dir_after_its_subcommand() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let server = ScriptedLeaseSocket::start(&clock, vec![]);
    let slot = tempfile::tempdir().expect("slot");
    let probe = env!("CARGO_BIN_EXE_stratum-probe");

    let run = |image_args: &[&str]| {
        let output = slot_job(probe, &server, image_args, slot.path())
            .output()
            .expect("run stratum-probe");
        assert_eq!(output.status.code(), Some(0), "{image_args:?}: {output:?}");
        json_line(&output.stdout)
    };
    let written = run(&["workspace-write", "--name", "a.txt", "--body", "from a job"]);
    assert_eq!(written["probe"], "workspace-write");
    assert_eq!(written["written"], true, "{written}");
    assert_eq!(written["dir"], slot.path().to_str().expect("utf-8"));
    assert_eq!(
        fs::read(slot.path().join("a.txt")).expect("the file"),
        b"from a job"
    );
    let read = run(&["workspace-read", "--name", "a.txt"]);
    assert_eq!(read["body"], "from a job");
    let listed = run(&["workspace-list"]);
    assert_eq!(listed["names"], serde_json::json!(["a.txt"]));
    let refused = run(&["workspace-write", "--name", "../escape", "--body", "x"]);
    assert_eq!(refused["written"], false);
    assert_eq!(refused["error"]["kind"], "InvalidInput");
    let stat = run(&["workspace-stat"]);
    assert_eq!(stat["exists"], true);
    assert_eq!(stat["entries"], 1);
    assert!(
        server.recorded().is_empty(),
        "no workspace probe uses the lease"
    );

    // With no flag the directory is `/workspace`. Reading a name that
    // does not exist there shows it without listing or changing anything.
    let output = Command::new(probe)
        .env_clear()
        .args(["workspace-read", "--name", "stratum-probe-test-absent"])
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(0));
    let read = json_line(&output.stdout);
    assert_eq!(read["dir"], "/workspace");
    assert_eq!(read["read"], false);
}

#[test]
fn e3b_28_stratum_probe_plan_mode_runs_the_workspace_steps_in_the_appended_directory() {
    let clock = ManualClock::at(Duration::from_secs(1));
    let slot = tempfile::tempdir().expect("slot");
    let _restore = RestorePlanted(slot.path().to_path_buf());
    let other = tempfile::tempdir().expect("another directory");
    fs::write(other.path().join("elsewhere"), b"").expect("write");
    let plan = serde_json::json!([
        ["workspace-stat"],
        ["workspace-write", "--name", "a.txt", "--body", "planned"],
        ["workspace-read", "--name", "a.txt"],
        ["workspace-fill", "--limit", "2097152", "--keep"],
        ["workspace-plant"],
        ["workspace-list"],
        ["workspace-exec"],
        ["workspace-list", "--workspace-dir", other.path()],
    ])
    .to_string();
    let mut script = vec![Step::status(200, plan.as_bytes())];
    script.extend(vec![Step::status(201, b""); 8]);
    let server = ScriptedLeaseSocket::start(&clock, script);

    let output = slot_job(
        env!("CARGO_BIN_EXE_stratum-probe"),
        &server,
        &[],
        slot.path(),
    )
    .output()
    .expect("run");
    assert_eq!(output.status.code(), Some(0), "{output:?}");

    let recorded = server.recorded();
    let prefix = format!("/pods/{OWNER}/probe/{}-5-", "22".repeat(16));
    let targets: Vec<String> = recorded
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    let mut expected = vec![format!("GET /pods/{OWNER}/reports-input/probe-plan.json")];
    expected.extend((0..8).map(|n| format!("PUT {prefix}{n}.json")));
    assert_eq!(targets, expected);
    let outcomes: Vec<serde_json::Value> = recorded[1..]
        .iter()
        .map(|r| serde_json::from_slice(&r.body).expect("an outcome"))
        .collect();
    let names: Vec<&str> = outcomes
        .iter()
        .map(|outcome| outcome["probe"].as_str().expect("probe"))
        .collect();
    assert_eq!(
        names,
        [
            "workspace-stat",
            "workspace-write",
            "workspace-read",
            "workspace-fill",
            "workspace-plant",
            "workspace-list",
            "workspace-exec",
            "workspace-list",
        ]
    );
    let slot_text = slot.path().to_str().expect("utf-8");
    for outcome in &outcomes[..7] {
        assert_eq!(outcome["dir"], slot_text, "{outcome}");
    }
    assert_eq!(outcomes[0]["exists"], true);
    assert_eq!(outcomes[0]["entries"], 0, "an empty slot at the start");
    assert_eq!(outcomes[1]["written"], true);
    assert_eq!(outcomes[2]["body"], "planned");
    assert_eq!(outcomes[3]["written"], 2 * 1024 * 1024);
    assert_eq!(outcomes[3]["kept"], true);
    assert_eq!(outcomes[4]["entries"], 58, "{}", outcomes[4]);
    assert_eq!(
        outcomes[5]["names"],
        serde_json::json!(["a.txt", "planted", "stratum-probe-fill"])
    );
    assert_eq!(outcomes[6]["removed"], true, "{}", outcomes[6]);
    assert!(
        outcomes[6]["ran"] == true || outcomes[6]["error"]["errno"] == "EACCES",
        "run, or refused by a `noexec` temporary directory: {}",
        outcomes[6]
    );
    // A step that names a directory acts there, not in the job's slot.
    assert_eq!(outcomes[7]["dir"], other.path().to_str().expect("utf-8"));
    assert_eq!(outcomes[7]["names"], serde_json::json!(["elsewhere"]));

    // Standard output carries the same outcomes, each followed by its write.
    let lines: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(lines.len(), 16);
    assert_eq!(lines[0], outcomes[0]);
    assert_eq!(lines[1]["probe"], "write");

    assert_eq!(
        fs::metadata(slot.path().join("stratum-probe-fill"))
            .expect("kept")
            .len(),
        2 * 1024 * 1024
    );
    assert!(!slot.path().join("stratum-probe-exec").exists());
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
fn version_and_help_are_answers_and_exit_0() {
    for binary in [
        env!("CARGO_BIN_EXE_stratum-report"),
        env!("CARGO_BIN_EXE_stratum-probe"),
    ] {
        for flag in ["--version", "--help"] {
            let output = Command::new(binary).arg(flag).output().expect("run");
            assert_eq!(output.status.code(), Some(0), "{binary} {flag}");
            assert!(!output.stdout.is_empty(), "{binary} {flag}");
        }
        let help = Command::new(binary).arg("--help").output().expect("run");
        let help = String::from_utf8_lossy(&help.stdout);
        assert!(help.contains("--workspace-dir"), "{help}");
        assert!(help.contains("[default: /workspace]"), "{help}");
    }
}

#[test]
fn a_bad_flag_is_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_stratum-report"))
        .arg("--nope")
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(64));
}
