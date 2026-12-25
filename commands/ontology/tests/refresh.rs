//! Real client against a private mock of the signed CLI boundary.
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

struct Batch {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    approval: String,
}
impl Batch {
    fn new(expired: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let build = root.join("published");
        fs::create_dir_all(build.join("api")).unwrap();
        fs::write(build.join(".generation.json"), r#"{"id":"fixture"}"#).unwrap();
        let rows = ["one", "two"].map(|name| json!({"entityType":"Class","iri":name,"title":name}));
        fs::write(build.join("api/search-index.json"), json!(rows).to_string()).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let plan = Command::new(env!("CARGO_BIN_EXE_stratum-ontology"))
            .arg("refresh-plan")
            .arg(&build)
            .arg(&root)
            .args([
                "--origin",
                "https://node.invalid",
                "--installation",
                &"a".repeat(32),
                "--revision",
                "3",
                "--from",
                &(now - 100).to_string(),
                "--until",
                &(if expired { now - 1 } else { now + 600 }).to_string(),
                "one",
                "two",
            ])
            .output()
            .unwrap();
        assert!(plan.status.success(), "{plan:?}");
        let preview: Value = serde_json::from_slice(&plan.stdout).unwrap();
        let approval = preview["sha256"].as_str().unwrap().to_owned();
        fs::write(root.join("plan.json"), plan.stdout).unwrap();
        let cli = root.join("stratum");
        fs::write(&cli,r#"#!/usr/bin/env python3
import os,sys,json,hashlib
from pathlib import Path
assert 'STRATUM_CONNECT' not in os.environ
args=sys.argv[1:]
assert args[:-1]==['--json','app','invoke','a'*32,'shared_chat','--yes','--origin','https://node.invalid','--operation-id']
body=json.load(sys.stdin)
calls=json.loads(Path('plan.json').read_text())['plan']['calls']
assert {'operation_id':args[-1],'body':body} in calls
with open('calls','a') as f: f.write(args[-1]+'\n')
if Path('lose').exists(): sys.exit(1)
if Path('pause').exists(): Path('PAUSED').touch()
text=json.dumps(dict(summary='fixture',synonyms=['candidate']))
digest=hashlib.sha256(body['stratum_provider']['input'].encode()).hexdigest()
print(json.dumps(dict(operation_id=args[-1],failed=False,output=dict(text=text,input_sha256=digest))))
"#).unwrap();
        fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            _tmp: tmp,
            root,
            approval,
        }
    }
    fn run(&self, flag: &str, approval: &str) -> Output {
        let path = std::env::join_paths(
            std::iter::once(self.root.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_stratum-ontology"))
            .current_dir(&self.root)
            .env("PATH", path)
            .env("STRATUM_CONNECT", "forbidden")
            .arg("refresh")
            .arg(&self.root)
            .args([flag, approval])
            .output()
            .unwrap()
    }
    fn tick(&self) -> Output {
        self.run("--approve", &self.approval)
    }
    fn count(&self) -> usize {
        fs::read_to_string(self.root.join("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

#[test]
fn pause_resume_and_completed_replay() {
    let b = Batch::new(false);
    assert!(!b.run("--check", &b.approval).status.success());
    assert!(!b.run("--approve", "wrong").status.success());
    let lock = fs::File::open(&b.root).unwrap();
    lock.try_lock().unwrap();
    assert!(!b.tick().status.success());
    drop(lock);
    assert_eq!(b.count(), 0);
    fs::write(b.root.join("pause"), "").unwrap();
    assert!(!b.tick().status.success());
    assert_eq!(b.count(), 1);
    assert!(!b.root.join("complete.json").exists());
    for name in ["pause", "PAUSED"] {
        fs::remove_file(b.root.join(name)).unwrap();
    }
    let out = b.tick();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(b.count(), 2);
    assert_eq!(b.run("--check", &b.approval).stdout, out.stdout);
    assert_eq!(b.tick().stdout, out.stdout);
    let file = b.root.join("reply-00.json");
    let before = fs::read_to_string(&file).unwrap();
    fs::write(&file, before.replace("candidate", "modified")).unwrap();
    assert!(!b.tick().status.success());
    assert_eq!(b.count(), 2);
}

#[test]
fn lost_response_holds_even_after_restart() {
    let b = Batch::new(false);
    fs::write(b.root.join("lose"), "").unwrap();
    assert!(!b.tick().status.success());
    fs::remove_file(b.root.join("lose")).unwrap();
    assert!(!b.tick().status.success());
    assert_eq!(b.count(), 1);
    assert!(b.root.join("start-00.json").exists());
    assert!(!b.root.join("complete.json").exists());
}

#[test]
fn expiry_stale_build_or_history_gap_prevents_calls() {
    let expired = Batch::new(true);
    assert!(!expired.tick().status.success());
    assert_eq!(expired.count(), 0);
    let b = Batch::new(false);
    let gap = b.root.join("start-01.json");
    fs::write(&gap, "{}").unwrap();
    assert!(!b.tick().status.success());
    fs::remove_file(gap).unwrap();
    fs::write(b.root.join("published/.generation.json"), "{}").unwrap();
    assert!(!b.tick().status.success());
    assert_eq!(b.count(), 0);
}
