use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Command, Output},
};

fn git(root: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .current_dir(root)
        .args(args)
        .status()
        .unwrap()
        .success());
}
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    fs::write(root.join("src"), "original").unwrap();
    git(&root, &["add", "src"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "seed",
        ],
    );
    fs::write(
        tmp.path().join("plan"),
        "## A\n- [ ] Build\n```sh\n- do not execute\n```\n## B\n* Release\n",
    )
    .unwrap();
    tmp
}
fn command(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stratum-chain"));
    cmd.current_dir(dir.join("repo"))
        .args(["session", "../state"]);
    cmd
}
fn invoke(dir: &Path, args: &[&str], ok: bool) -> Output {
    let o = command(dir).args(args).output().unwrap();
    assert_eq!(
        o.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    o
}
fn get(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_slice(&invoke(dir, args, true).stdout).unwrap()
}
fn edit(dir: &Path, args: &[&str], ok: bool) {
    let current = get(dir, &["resume"]);
    let mut params = vec!["--at", current["checkpoint"].as_str().unwrap()];
    params.extend_from_slice(args);
    invoke(dir, &params, ok);
}
fn ready(dir: &Path) {
    get(dir, &["init", "../plan"]);
    for _ in 0..3 {
        edit(dir, &["begin"], true);
        edit(dir, &["finish", "evidence"], true);
    }
}

#[test]
fn preview_recovery_snapshot_and_task_editing() {
    let tmp = fixture();
    let d = tmp.path();
    let preview = get(
        d,
        &["init", "../plan", "--preview", "--blueprint", "fix-bug"],
    );
    assert_eq!(preview["sprints"][0]["tasks"].as_array().unwrap().len(), 3);
    assert!(!d.join("state").exists());
    let first = get(d, &["init", "../plan"]);
    assert_eq!(
        fs::metadata(d.join("state")).unwrap().permissions().mode() & 0o777,
        0o600
    );
    edit(d, &["add", "follow-up"], true);
    invoke(
        d,
        &["--at", first["checkpoint"].as_str().unwrap(), "begin"],
        false,
    );
    edit(d, &["remove", "7", "out of scope"], true);
    edit(d, &["remove", "3", "cannot drop all"], false);
    edit(d, &["begin"], true);
    edit(d, &["block", "waiting for review"], true);
    edit(d, &["finish", "no"], false);
    get(d, &["snapshot", "../backup"]);
    assert_eq!(
        fs::read(d.join("state")).unwrap(),
        fs::read(d.join("backup")).unwrap()
    );
    invoke(d, &["snapshot", "../backup"], false);
    edit(d, &["recover", "reconciled changes"], true);
    assert_eq!(get(d, &["resume"])["next"], "begin");
    git(&d.join("repo"), &["switch", "-qc", "new"]);
    assert_eq!(get(d, &["resume"])["next"], "recover");
    edit(d, &["begin"], false);
    edit(d, &["recover", "approved branch"], true);
    assert_eq!(
        get(d, &["history"])["git"]["changes"],
        serde_json::json!([])
    );
}

#[test]
fn checks_bind_contents_and_never_run_markdown() {
    let tmp = fixture();
    let d = tmp.path();
    ready(d);
    edit(d, &["advance", "skip"], false);
    edit(d, &["check", "tests", "--", "false"], false);
    edit(d, &["check", "tests", "--", "true"], true);
    edit(d, &["check", "security", "--", "true"], true);
    assert_eq!(get(d, &["resume"])["next"], "advance");
    fs::write(d.join("repo/src"), "edited").unwrap();
    edit(d, &["advance", "stale"], false);
    edit(d, &["check", "tests", "--", "true"], true);
    edit(d, &["check", "security", "--", "true"], true);
    fs::write(d.join("repo/src"), "edited twice").unwrap();
    assert_eq!(get(d, &["resume"])["validations_current"], false);
    edit(d, &["advance", "still stale"], false);
    edit(d, &["check", "tests", "--", "true"], true);
    edit(d, &["check", "security", "--", "true"], true);
    edit(d, &["advance", "documented"], true);
    let report = get(d, &["history"]);
    assert_eq!(report["completed"], 1);
    assert_eq!(report["scorecard"][0]["failed"], 1);
    assert_eq!(report["scorecard"][0]["first_pass"], false);
    assert_eq!(report["sprint"]["title"], "B");
}

#[test]
fn validation_side_effects_and_retry_limit() {
    let tmp = fixture();
    let d = tmp.path();
    ready(d);
    edit(d, &["check", "tests", "--", "touch", "new-file"], false);
    edit(d, &["check", "tests", "--", "false"], false);
    edit(
        d,
        &["check", "tests", "--", "no-such-command-session-test"],
        false,
    );
    assert_eq!(get(d, &["resume"])["next"], "recover");
    edit(d, &["check", "tests", "--", "true"], false);
    edit(d, &["recover", "reviewed failures"], true);
    symlink("../state", d.join("repo/link")).unwrap();
    edit(d, &["check", "tests", "--", "true"], true);
    fs::set_permissions(d.join("state"), fs::Permissions::from_mode(0o644)).unwrap();
    invoke(d, &["resume"], false);
}

#[test]
fn interrupted_validator_cannot_publish_after_recovery() {
    let tmp = fixture();
    let d = tmp.path();
    ready(d);
    let at = get(d, &["resume"]);
    let mut child=command(d).args(["--at",at["checkpoint"].as_str().unwrap(),"check","tests","--","sh","-c","touch ../running && for i in $(seq 1 100); do test -f ../stop && exit 0; sleep .05; done; exit 1"]).stderr(std::process::Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if d.join("running").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(d.join("running").exists());
    assert_eq!(get(d, &["resume"])["checking"], "tests");
    edit(d, &["recover", "interrupted"], true);
    fs::write(d.join("stop"), "").unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(get(d, &["resume"])["next"], "check tests");
}

#[test]
fn gather_lists_only_tracked_paths_and_never_interprets_a_pattern() {
    let tmp = fixture();
    let d = tmp.path();
    get(d, &["init", "../plan"]);
    fs::write(d.join("repo/extra"), "original").unwrap();
    assert_eq!(
        get(d, &["gather", "original"])["paths"],
        serde_json::json!(["src"])
    );
    assert_eq!(get(d, &["gather", ".*"])["total"], 0);
    assert_eq!(get(d, &["gather", "--", "-e"])["total"], 0);
}
