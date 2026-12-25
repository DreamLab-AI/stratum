//! Exercise the installed binary using only a synthetic snapshot.
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
const BIN: &str = env!("CARGO_BIN_EXE_stratum-toprank");

#[test]
fn offline_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let store = std::env::var_os("STRATUM_STORE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../../skills/seo".into());
    let raw = fs::read(store.join("toprank/examples/snapshot.json")).unwrap();
    let input = tmp.path().join("source.json");
    let output = tmp.path().join("report.json");
    fs::write(&input, &raw).unwrap();
    let run = || {
        Command::new(BIN)
            .env_clear()
            .arg("report")
            .arg(&input)
            .arg(&output)
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    assert_eq!(
        fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let data = fs::read(&output).unwrap();
    let report: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(report["from"], "2025-12-02");
    assert_eq!(report["comparison"]["previous_from"], "2026-01-05");
    assert_eq!(report["comparison"]["previous_to"], "2026-02-01");
    assert_eq!(report["comparison"]["recent_from"], "2026-02-02");
    assert_eq!(report["comparison"]["queries"]["matched"][0]["delta"], -6.);
    assert_eq!(report["comparison"]["queries"]["previous_only"], 1);
    assert_eq!(report["position_buckets"]["4-10"][0]["keys"][0], "tutorial");
    assert_eq!(
        report["queries_with_multiple_pages"]["tutorial"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!run().status.success());
    assert_eq!(fs::read(&output).unwrap(), data);
    fs::remove_file(&output).unwrap();
    let mut invalid: Value = serde_json::from_slice(&raw).unwrap();
    invalid["summary"][0]["ctr"] = 17.into();
    fs::write(input.as_path(), invalid.to_string()).unwrap();
    assert!(!run().status.success());
    assert!(!output.exists());
}

#[test]
fn workspace_has_no_online_commands() {
    for args in [
        vec!["sites"],
        vec!["fetch", "sc-domain:example.org", "unused"],
    ] {
        let result = Command::new(BIN)
            .env_clear()
            .args(args)
            .arg("--online")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("unrecognized subcommand"));
    }
}
