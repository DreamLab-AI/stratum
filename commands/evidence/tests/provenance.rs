use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn record() -> Value {
    json!({"author":"Analyst","title":"Analysis","method":"rerun","date":"2026-01-01","confidence":"high",
    "sources":[{"id":"A","title":"Observations | measured","location":"local","snapshot":"data.csv",
       "accessed":"2026-01-01","status":"verified","kind":"primary","confidence":"high"}],
    "claims":[{"claim":"The mean is four","sources":["A"],"status":"PASS","method":"mean"}],
    "limitations":"Synthetic data"})
}

fn invoke(root: &Path, op: &str) -> bool {
    Command::new(env!("CARGO_BIN_EXE_stratum-provenance"))
        .current_dir(root)
        .args([op, "paper.pdf", "ledger.json"])
        .output()
        .unwrap()
        .status
        .success()
}
fn setup(root: &Path) {
    fs::write(root.join("data.csv"), "x\n2\n4\n6\n").unwrap();
    fs::write(root.join("paper.pdf"), "example").unwrap();
    fs::write(root.join("ledger.json"), record().to_string()).unwrap();
}
#[test]
fn report_ledger_snapshot_and_record_are_bound() {
    for path in [
        "paper.pdf",
        "paper.provenance.md",
        "ledger.json",
        "data.csv",
    ] {
        let dir = tempdir().unwrap();
        let root = dir.path();
        setup(root);
        assert!(invoke(root, "record"));
        assert!(!invoke(root, "record"));
        assert!(invoke(root, "check"));
        assert!(fs::read_to_string(root.join("paper.provenance.md"))
            .unwrap()
            .contains("Observations \\| measured"));
        let file = root.join(path);
        let mut bytes = fs::read(&file).unwrap();
        bytes.push(b' ');
        fs::write(file, bytes).unwrap();
        assert!(!invoke(root, "check"));
    }
}
#[test]
fn unsupported_claims_never_publish() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    setup(root);
    for (pointer, value) in [
        ("/claims/0/sources", json!(["X"])),
        ("/sources/0/status", json!("dead")),
        ("/sources/0/accessed", json!("2027-01-01")),
        ("/sources/0/snapshot", json!("../data.csv")),
        ("/sources/0/status", json!("unverified")),
    ] {
        let mut bad = record();
        *bad.pointer_mut(pointer).unwrap() = value;
        fs::write(root.join("ledger.json"), bad.to_string()).unwrap();
        assert!(!invoke(root, "record"));
        assert!(!root.join("paper.provenance.md").exists());
    }
}
