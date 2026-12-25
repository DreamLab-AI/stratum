use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
fn cmd(d: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stratum-companion"));
    c.current_dir(d)
        .env("PATH", d)
        .env("CODEX_HOME", d)
        .env("OPENAI_API_KEY", "sentinel")
        .env("UNRELATED", "private");
    c
}
fn call(d: &Path, args: &[&str], ok: bool) -> String {
    let out = cmd(d).args(args).output().unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}
fn status(d: &Path) -> Value {
    serde_json::from_str(&call(d, &["status", "run"], true)).unwrap()
}
fn setup() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    fs::write(d.join("source"), "omit\nselected\nλ\nomit\n").unwrap();
    fs::write(d.join("spec"),json!({"mode":"challenge","model":"local","timeout_seconds":1,"input_bytes":1024,"answer_bytes":24,
 "question":"Why?","files":[{"path":"source","first":2,"last":3}]}).to_string()).unwrap();
    tmp
}
fn fixture(d: &Path, body: &str) {
    let sh = format!("#!/bin/sh\nset -eu\ntest -z \"$OPENAI_API_KEY_MISSING\"\n{body}\n")
        .replace("$OPENAI_API_KEY_MISSING", "${OPENAI_API_KEY-}${UNRELATED-}");
    fs::write(d.join("codex"), sh).unwrap();
    fs::set_permissions(d.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
}
fn plan(d: &Path) -> String {
    call(d, &["plan", "spec", "run"], true)
}
#[test]
fn exact_excerpts_and_one_shot() {
    let tmp = setup();
    let d = tmp.path();
    let id = plan(d);
    fixture(
        d,
        r#"test "$1" = exec
printf '%s\n' "$@" >"$CODEX_HOME/args"
while IFS= read -r line || test -n "$line"; do printf '%s\n' "$line"; done >"$CODEX_HOME/request"
echo '{"type":"item.completed","item":{"type":"agent_message","text":"check boundaries"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":11,"output_tokens":2}}'"#,
    );
    fs::write(d.join("source"), "changed").unwrap();
    call(d, &["run", "run", "--approve", "wrong"], false);
    assert_eq!(status(d)["phase"], "ready");
    call(d, &["run", "run", "--approve", &id], true);
    let request: Value =
        serde_json::from_str(&fs::read_to_string(d.join("request")).unwrap()).unwrap();
    assert_eq!(request["excerpts"][0]["content"], "selected\nλ\n");
    assert!(!request.to_string().contains("omit"));
    let args = fs::read_to_string(d.join("args")).unwrap();
    assert!(!args.contains("selected"));
    for flag in [
        "--ephemeral",
        "--sandbox\nread-only",
        "--disable\nshell_tool",
        "--disable\napps",
        "--model\nlocal",
    ] {
        assert!(args.contains(flag));
    }
    assert_eq!(status(d)["usage"]["output_tokens"], 2);
    call(d, &["run", "run", "--approve", &id], false);
    call(d, &["result", "run", "--approve", "wrong"], false);
    assert_eq!(
        call(d, &["result", "run", "--approve", &id], true),
        "check boundaries"
    );
}
#[test]
fn result_prints_no_carriage_returns_or_hidden_characters() {
    let tmp = setup();
    let d = tmp.path();
    let id = plan(d);
    // JSON escapes, so the shell passes them through and the client decodes them.
    fixture(
        d,
        r#"while IFS= read -r line || test -n "$line"; do :; done
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"ok\r\nx\u202ey\u200b\rz"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'"#,
    );
    call(d, &["run", "run", "--approve", &id], true);
    assert_eq!(
        call(d, &["result", "run", "--approve", &id], true),
        "ok\nxyz"
    );
    // The stored answer is as received: its digest is that of the raw text.
    assert_eq!(
        status(d)["answer_sha256"],
        "aaee912d870844b1442d4964bae9f63ee0990681a698f0e182afbadc7655f3bc"
    );
}
#[test]
fn rejects_links_and_tampering() {
    let tmp = setup();
    let d = tmp.path();
    fs::rename(d.join("source"), d.join("other")).unwrap();
    symlink("other", d.join("source")).unwrap();
    call(d, &["plan", "spec", "run"], false);
    fs::remove_file(d.join("source")).unwrap();
    fs::rename(d.join("other"), d.join("source")).unwrap();
    let id = plan(d);
    fs::write(d.join("run/plan.json"), "{}").unwrap();
    call(d, &["run", "run", "--approve", &id], false);
    assert_eq!(status(d)["phase"], "ready");
    call(d, &["cancel", "run"], true);
    assert_eq!(status(d)["phase"], "cancelled");
}
#[test]
fn errors_never_publish_or_retry() {
    for body in [
        "exit 9",
        "echo invalid",
        r#"echo '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}'"#,
        r#"echo '{"type":"item.started","item":{"type":"command_execution"}}'"#,
        r#"echo '{"type":"item.completed","item":{"type":"agent_message","text":"too long for an approved result"}}'
 echo '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'"#,
    ] {
        let tmp = setup();
        let d = tmp.path();
        let id = plan(d);
        fixture(d, body);
        call(d, &["run", "run", "--approve", &id], false);
        assert_eq!(status(d)["phase"], "failed");
        call(d, &["result", "run", "--approve", &id], false);
        call(d, &["run", "run", "--approve", &id], false);
    }
}
#[test]
fn cancellation_and_deadline() {
    for cancel in [true, false] {
        let tmp = setup();
        let d = tmp.path();
        let id = plan(d);
        fixture(
            d,
            "echo ready >\"$CODEX_HOME/started\"\nwhile true; do :; done",
        );
        let mut child = cmd(d)
            .args(["run", "run", "--approve", &id])
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Up to ten seconds: a loaded machine can be slow to start the fixture.
        for _ in 0..2000 {
            if d.join("started").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(d.join("started").exists());
        call(d, &["run", "run", "--approve", &id], false);
        if cancel {
            call(d, &["cancel", "run"], true);
        }
        assert!(!child.wait().unwrap().success());
        assert_eq!(
            status(d)["phase"],
            if cancel { "cancelled" } else { "failed" }
        );
    }
}

fn managed_spec(d: &Path) -> Value {
    let mut spec: Value = serde_json::from_slice(&fs::read(d.join("spec")).unwrap()).unwrap();
    spec["managed"] =
        json!({"origin":"https://node.example","installation":"a".repeat(32),"revision":2});
    // The base specification's one-second limit is too tight under load.
    spec["timeout_seconds"] = json!(30);
    spec
}

#[test]
fn refuses_invalid_managed_routes_before_planning() {
    let tmp = setup();
    let d = tmp.path();
    for (name, value) in [
        ("origin", json!("http://node")),
        ("origin", json!("https://bad@host")),
        ("origin", json!("https://host/path")),
        ("origin", json!("https://host:0")),
        ("revision", json!(0)),
        ("installation", json!("unknown")),
        ("token", json!("secret")),
    ] {
        let mut spec = managed_spec(d);
        spec["managed"][name] = value;
        fs::write(d.join("spec"), spec.to_string()).unwrap();
        call(d, &["plan", "spec", "run"], false);
    }
}

#[test]
fn managed_requires_approved_receipt_and_never_falls_back() {
    use sha2::{Digest, Sha256};
    for failure in ["none", "model", "input", "operation", "denied", "escape"] {
        let tmp = setup();
        let d = tmp.path();
        fs::write(d.join("spec"), managed_spec(d).to_string()).unwrap();
        let approval = plan(d);
        let frozen: Value =
            serde_json::from_slice(&fs::read(d.join("run/plan.json")).unwrap()).unwrap();
        let digest = format!(
            "{:x}",
            Sha256::digest(frozen["prompt"].as_str().unwrap().as_bytes())
        );
        let mut result = json!({"operation_id":frozen["operation"],"failed":false,
            "output":{"text":"ok","model":"local","input_sha256":digest}});
        match failure {
            "model" => result["output"]["model"] = json!("different"),
            "input" => result["output"]["input_sha256"] = json!("wrong"),
            "operation" => result["operation_id"] = json!("wrong"),
            "denied" => result["failed"] = json!(true),
            "escape" => result["output"]["text"] = json!("\u{1b}[31m"),
            _ => {}
        }
        fixture(
            d,
            &format!(
                r#"test -z "${{CODEX_HOME-}}${{STRATUM_CONNECT-}}"
printf '%s\n' "$@" > "$PATH/args"
while IFS= read -r line || test -n "$line"; do printf '%s' "$line"; done > "$PATH/request"
echo '{result}'"#
            ),
        );
        fs::rename(d.join("codex"), d.join("stratum")).unwrap();
        fixture(d, "echo bad > \"$PATH/fallback\"");
        call(d, &["run", "run", "--approve", &approval], false);
        assert_eq!(status(d)["phase"], "ready");
        let args = [
            "run",
            "run",
            "--approve",
            &approval,
            "--member-key",
            "/member",
        ];
        call(d, &args, failure == "none");
        assert_eq!(
            status(d)["phase"],
            if failure == "none" {
                "complete"
            } else {
                "failed"
            }
        );
        let body: Value = serde_json::from_slice(&fs::read(d.join("request")).unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"stratum_provider":{"revision":2,"data_class":"managed","expected_model":"local","input":frozen["prompt"]}})
        );
        let flags = fs::read_to_string(d.join("args")).unwrap();
        assert!(flags.contains("shared_chat\n--yes\n--origin\nhttps://node.example"));
        assert!(flags.contains(frozen["operation"].as_str().unwrap()));
        assert!(!flags.contains("selected"));
        assert!(!d.join("fallback").exists());
        call(d, &args, false);
    }
}
