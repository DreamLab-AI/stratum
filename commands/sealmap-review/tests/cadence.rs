use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.join("ledger"))
            .unwrap();
        let topics:Vec<_>=["a","b","c"].into_iter().map(|id|{
 fs::write(root.join(format!("{id}.md")),id).unwrap();
 fs::write(root.join(id),"code").unwrap();
 json!({"file":format!("{id}.md"),"sha256":format!("{:x}",Sha256::digest(id)),"sources":[format!("{id}:1")],"governing":["policy#rule"]})
 }).collect();
        fs::write(root.join("policy"), "policy").unwrap();
        fs::write(root.join("notes"), "Confirmed against caller and callee").unwrap();
        fs::write(
            root.join("index"),
            json!({"repoRoot":root,"root":root,"partial":false,"errors":[],"topics":topics})
                .to_string(),
        )
        .unwrap();
        Self(dir)
    }
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stratum-sealmap-review"))
            .current_dir(self.0.path())
            .args(["queue", "index", "ledger"])
            .args(args)
            .output()
            .unwrap()
    }
    fn queue(&self) -> Value {
        let r = self.call(&[]);
        assert!(
            r.status.success(),
            "{:?}",
            String::from_utf8_lossy(&r.stderr)
        );
        serde_json::from_slice(&r.stdout).unwrap()
    }
    fn complete(&self, q: &Value) -> bool {
        self.call(&[
            "--complete",
            q["digest"].as_str().unwrap(),
            "--outcome",
            "confirmed",
            "--notes",
            "notes",
        ])
        .status
        .success()
    }
}
#[test]
fn stale_and_duplicate_reviews_never_advance() {
    let f = Fixture::new();
    let q = f.queue();
    assert_eq!(q, f.queue());
    fs::write(f.0.path().join("policy"), "amended").unwrap();
    assert!(!f.complete(&q));
    let q = f.queue();
    assert_eq!(q["round"], 1);
    assert!(f.complete(&q));
    assert!(!f.complete(&q));
    fs::write(f.0.path().join("a"), "changed").unwrap();
    let changed = f.queue();
    assert_eq!(changed["queue"][0]["review"]["reason"], "changed");
    assert_eq!(
        changed["queue"][0]["review"]["changed"],
        json!([f.0.path().join("a")])
    );
    assert!(f.complete(&changed));
    fs::write(f.0.path().join("a"), "changed again").unwrap();
    let third = f.queue();
    assert_eq!(third["next"]["topic"], json!(f.0.path().join("b.md")));
    assert!(f.complete(&third));
    assert_eq!(f.queue()["next"]["topic"], q["next"]["topic"]);
    let first = f.0.path().join("ledger/000000000001.json");
    let mut bytes = fs::read(&first).unwrap();
    bytes.push(b' ');
    fs::write(first, bytes).unwrap();
    assert!(!f.call(&[]).status.success());
}
#[test]
fn reject_stale_topic_partial_index_and_escaped_evidence() {
    let f = Fixture::new();
    let root = f.0.path();
    fs::write(root.join("b.md"), "revised").unwrap();
    assert!(!f.call(&[]).status.success());
    fs::write(root.join("b.md"), "b").unwrap();
    let sibling = tempfile::tempdir().unwrap();
    fs::write(sibling.path().join("source"), "other").unwrap();
    fs::remove_file(root.join("a")).unwrap();
    std::os::unix::fs::symlink(sibling.path().join("source"), root.join("a")).unwrap();
    assert!(!f.call(&[]).status.success());
    assert!(f
        .call(&["--allow-root", sibling.path().to_str().unwrap()])
        .status
        .success());
    let mut index: Value = serde_json::from_slice(&fs::read(root.join("index")).unwrap()).unwrap();
    index["partial"] = json!(true);
    fs::write(root.join("index"), index.to_string()).unwrap();
    assert!(!f
        .call(&["--allow-root", sibling.path().to_str().unwrap()])
        .status
        .success());
}
