//! Offline and subprocess contract checks. No requests to YouTube.
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
const A: &str = "abcde123456";
const B: &str = "abcde123457";
const C: &str = "abcde123458";
const SRT: &str =
    "1\n00:00:00,000 --> 00:00:02,000\nBloomberg reports that electricity prices fell again.\n";
fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stratum-transcripts"));
    cmd.arg("--output-dir").arg(root.join("out")).args([
        "--date-start",
        "20250101",
        "--date-end",
        "20250131",
    ]);
    cmd
}
fn stage(root: &Path, id: &str, date: &str) {
    let meta = json!({"id":id,"upload_date":date,"title":"Same title","duration_string":"02:19","description":"Notes\n![pixel](https://tracker.example/x)\nhttps://www.youtube.com/redirect?q=https%3A%2F%2Fjournal.example%2Fpaper"});
    fs::write(root.join(format!("{id}.info.json")), meta.to_string()).unwrap();
}
fn import(root: &Path) -> Command {
    let mut cmd = cli(root);
    cmd.arg("--import").arg(root);
    cmd
}
#[test]
fn interrupted_run_preserves_edits_and_retries_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    stage(root, A, "20250101");
    stage(root, B, "20250131");
    stage(root, C, "20241231");
    fs::write(root.join(format!("{A}.en.srt")), SRT).unwrap();
    let out = root.join("out");
    let first = import(root)
        .args(["--enrich", "--max-episodes", "1"])
        .output()
        .unwrap();
    assert!(first.status.success(), "{first:?}");
    let note = out.join(format!("{A}.md"));
    let initial = fs::read_to_string(&note).unwrap();
    assert!(initial.starts_with("ingest-status:: downloaded\n# Same title"));
    assert!(
        initial.contains("    ![pixel]") && initial.contains("    https://journal.example/paper")
    );
    let edited = initial.replace("downloaded", "reviewed") + "\nMy note\n";
    fs::write(&note, &edited).unwrap();
    assert!(!import(root).output().unwrap().status.success());
    assert!(!out.join(format!("{B}.md")).exists());
    fs::write(root.join(format!("{B}.en.srt")), SRT).unwrap();
    let second = import(root).arg("--enrich").output().unwrap();
    assert!(second.status.success(), "{second:?}");
    assert_eq!(fs::read_to_string(note).unwrap(), edited);
    assert!(out.join(format!("{B}.md")).is_file());
    assert!(!out.join(format!("{C}.md")).exists());
    let state: Value =
        serde_json::from_slice(&fs::read(out.join(".ingest-state.json")).unwrap()).unwrap();
    assert_eq!(state[A]["status"], "reviewed");
    let entries: Value =
        serde_json::from_slice(&fs::read(out.join(".enrichment/unique_sources.json")).unwrap())
            .unwrap();
    assert_eq!(entries["Bloomberg"], json!([A, B]));
    let approvals = root.join("review.json");
    fs::write(
        &approvals,
        json!([{"episode":A,"sha256":"stale","url":"https://journal.example/paper"}]).to_string(),
    )
    .unwrap();
    let result = cli(root)
        .args(["--reindex", "--assets"])
        .arg(approvals)
        .output()
        .unwrap();
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("stale episode")
    );
    assert!(!out.join("assets").exists());
}
#[test]
fn download_contract() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("yt-dlp");
    fs::write(&exe,r#"#!/bin/sh
set -eu
case " $* " in *" --ignore-config "*" --proxy http://127.0.0.1:8118 "*) ;; *) exit 2;; esac
case " $* " in
 *" --flat-playlist "*) printf '%s\n' abcde123456 abcde123456 abcde123457 abcde123458 ;;
 *" --dump-json "*abcde123456*) echo '{"id":"abcde123456","title":"First","upload_date":"20250101"}' ;;
 *" --dump-json "*abcde123457*) echo '{"id":"abcde123457","title":"Old","upload_date":"20240101"}' ;;
 *" --write-subs "*" --write-auto-subs "*|*" --write-subs --write-auto-subs "*) printf '1\n00:00:00,000 --> 00:00:02,000\nSample\n' >abcde123456.en.srt ;;
 *) exit 4 ;;
esac
"#).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let output = cli(root)
        .args(["@Sample", "--old-streak", "1"])
        .env(
            "PATH",
            format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(root.join("out/abcde123456.md").exists());
}

#[test]
fn unrelated_directory_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    let index = out.join("source-index.md");
    fs::write(&index, "My sources").unwrap();
    assert!(!import(root).output().unwrap().status.success());
    assert_eq!(fs::read_to_string(index).unwrap(), "My sources");
}
