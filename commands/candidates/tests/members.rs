//! Use two disposable Stratum memory servers. Writes synthetic records only.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

fn call(socket: &str, root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-candidates"))
        .current_dir(root)
        .env("STRATUM_MEMBER_MEMORY_SOCKET", socket)
        .arg("helper")
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
#[ignore = "requires STRATUM_TEST_MEMORY_A and STRATUM_TEST_MEMORY_B disposable member sockets"]
fn store_and_recall() {
    let a = std::env::var("STRATUM_TEST_MEMORY_A").unwrap();
    let b = std::env::var("STRATUM_TEST_MEMORY_B").unwrap();
    assert_ne!(fs::canonicalize(&a).unwrap(), fs::canonicalize(&b).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let name = format!(
        "slot_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let mut h: Value = serde_json::from_str(include_str!(
        "../../../skills/engineering/voyager-skill-library/examples/slots.json"
    ))
    .unwrap();
    h["meta"]["name"] = json!(name);
    let submit = |spec: &Value, tag: &str, accepted: bool| {
        let bytes = serde_json::to_vec(spec).unwrap();
        let sha = format!("{:x}", Sha256::digest(&bytes));
        fs::write(d.join("spec"), bytes).unwrap();
        let verify = call(&a, d, &["verify", "spec", "--reviewed", &sha, tag]);
        assert_eq!(verify.status.success(), accepted);
        let receipt = fs::read(d.join(tag)).unwrap();
        let digest = format!("{:x}", Sha256::digest(&receipt));
        let result = ok(call(&a, d, &["publish", tag, "--approve", &digest]));
        if accepted {
            assert_eq!(
                ok(call(&a, d, &["publish", tag, "--approve", &digest])),
                result
            );
            result["key"].as_str().unwrap().to_owned()
        } else {
            assert_eq!(result["quarantined"], digest);
            assert!(!String::from_utf8(receipt).unwrap().contains("solve"));
            String::new()
        }
    };
    let key = submit(&h, "first", true);
    assert_eq!(ok(call(&a, d, &["get", &key])), h);
    assert_eq!(ok(call(&a, d, &["find", &name]))["results"][0]["key"], key);
    assert_eq!(ok(call(&b, d, &["find", &name]))["results"], json!([]));
    let unavailable = call(&b, d, &["get", &key]);
    assert!(!unavailable.status.success());
    assert!(String::from_utf8(unavailable.stderr)
        .unwrap()
        .contains("helper not found"));
    h["meta"]["version"] = json!(2);
    let next = submit(&h, "second", true);
    assert_eq!(ok(call(&a, d, &["get", &name])), h);
    assert_eq!(
        ok(call(&a, d, &["get", &name, "--version", "1"]))["meta"]["version"],
        1
    );
    h["meta"]["description"] = json!("Alternate description of the same calculation.");
    let conflict = submit(&h, "other", true);
    assert_ne!(next, conflict);
    assert!(!call(&a, d, &["get", &name]).status.success());
    assert_eq!(ok(call(&a, d, &["get", &conflict])), h);
    h["code"] = json!("def solve(x): return open(x)");
    submit(&h, "rejected", false);
    assert_eq!(
        ok(call(&a, d, &["find", &name]))["results"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}
