use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Command, Output, Stdio},
};
fn cmd(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stratum-chain"));
    c.current_dir(dir);
    c
}
fn invoke(dir: &Path, args: &[&str], success: bool) -> Output {
    let out = cmd(dir).args(args).output().unwrap();
    assert_eq!(
        out.status.success(),
        success,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
fn json(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_slice(&invoke(dir, args, true).stdout).unwrap()
}
fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("flow"),
        r#"{"name":"demo","steps":[{"id":"one","task":"first"},{"id":"two","task":"second"}]}"#,
    )
    .unwrap();
    fs::write(dir.path().join("seed"), "raw\n").unwrap();
    json(dir.path(), &["start", "flow", "seed", "state"]);
    dir
}
fn take(d: &Path) -> Value {
    let status = json(d, &["status", "state"]);
    json(
        d,
        &[
            "take",
            "state",
            "--worker",
            "alice",
            "--checkpoint",
            status["checkpoint"].as_str().unwrap(),
        ],
    )
}
#[test]
fn recovery_invalidates_old_tickets_and_preserves_bytes() {
    let tmp = setup();
    let d = tmp.path();
    let first = take(d);
    assert_eq!(first["input"], "raw\n");
    let old = first["ticket"].as_str().unwrap();
    invoke(d, &["read", "state"], false);
    json(
        d,
        &[
            "recover",
            "state",
            "--ticket",
            old,
            "--reason",
            "no effects observed",
        ],
    );
    let retry = take(d);
    let current = retry["ticket"].as_str().unwrap();
    assert_ne!(current, old);
    invoke(d, &["finish", "state", "--ticket", old, "seed"], false);
    let bytes = "  Δ\r\n### untrusted text\n\n";
    fs::write(d.join("out"), bytes).unwrap();
    json(d, &["finish", "state", "--ticket", current, "out"]);
    invoke(d, &["finish", "state", "--ticket", current, "out"], false);
    let next = take(d);
    assert_eq!(next["input"], bytes);
    assert_eq!(next["step"]["id"], "two");
    json(
        d,
        &[
            "finish",
            "state",
            "--ticket",
            next["ticket"].as_str().unwrap(),
            "seed",
        ],
    );
    assert_eq!(invoke(d, &["read", "state"], true).stdout, b"raw\n");
    assert_eq!(
        invoke(d, &["read", "state", "--step", "one"], true).stdout,
        bytes.as_bytes()
    );
}
#[test]
fn concurrent_claim_has_one_winner() {
    let tmp = setup();
    let d = tmp.path();
    let s = json(d, &["status", "state"]);
    let launch = || {
        cmd(d)
            .args([
                "take",
                "state",
                "--checkpoint",
                s["checkpoint"].as_str().unwrap(),
                "--worker",
                "bob",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut a = launch();
    let mut b = launch();
    assert_ne!(a.wait().unwrap().success(), b.wait().unwrap().success());
}
#[test]
fn refuse_bad_inputs_without_advancing() {
    let tmp = setup();
    let d = tmp.path();
    invoke(d, &["start", "flow", "seed", "state"], false);
    symlink("state", d.join("link")).unwrap();
    invoke(d, &["status", "link"], false);
    let packet = take(d);
    for data in [vec![0], vec![b' '; 30], vec![b'a'; 1048577]] {
        fs::write(d.join("bad"), data).unwrap();
        invoke(
            d,
            &[
                "finish",
                "state",
                "--ticket",
                packet["ticket"].as_str().unwrap(),
                "bad",
            ],
            false,
        );
    }
    assert_eq!(
        json(d, &["status", "state"])["checkpoint"],
        packet["ticket"]
    );
    fs::set_permissions(d.join("state"), fs::Permissions::from_mode(0o644)).unwrap();
    invoke(d, &["status", "state"], false);
}
#[test]
fn templates_can_start() {
    let tmp = setup();
    let d = tmp.path();
    for name in ["analysis", "refactor", "test", "optimise", "availability"] {
        let file = format!(
            "{}/../../skills/engineering/stream-chain/examples/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        assert_eq!(json(d, &["start", &file, "seed", name])["workflow"], name);
    }
}

#[test]
fn resume_packaged_pipeline_after_first_result() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/engineering/stream-chain/examples");
    fs::write(d.join("seed"), "unused after extraction").unwrap();
    fs::write(
        d.join("accepted"),
        r#"[{"name":"one","available":true},{"name":"two","available":false}]"#,
    )
    .unwrap();
    json(
        d,
        &[
            "start",
            base.join("availability.json").to_str().unwrap(),
            "seed",
            "state",
        ],
    );
    let packet = take(d);
    json(
        d,
        &[
            "finish",
            "state",
            "--ticket",
            packet["ticket"].as_str().unwrap(),
            "accepted",
        ],
    );
    let stale = take(d);
    let run = || {
        Command::new("bash")
            .current_dir(d)
            .arg(base.join("availability.sh"))
            .arg("state")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    Path::new(env!("CARGO_BIN_EXE_stratum-chain"))
                        .parent()
                        .unwrap()
                        .display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .output()
            .unwrap()
    };
    assert!(!run().status.success());
    json(
        d,
        &[
            "recover",
            "state",
            "--ticket",
            stale["ticket"].as_str().unwrap(),
            "--reason",
            "exited before transformation",
        ],
    );
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        serde_json::json!({"total":2,"available":1,"unavailable":["two"]})
    );
    assert_eq!(run().stdout, out.stdout);
    assert_eq!(json(d, &["status", "state"])["completed"], 3);
}
