use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn call(dir: &Path, args: &[&str], ok: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-tune"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}
fn exercise(mode: &str) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let run = |args: &[&str]| call(d, args, true);
    let reject = |args: &[&str]| call(d, args, false);
    let item = |id: &str| json!({"input":id,"id":id,"expected":{"x":true,"y":1}});
    let mut spec = json!({"series":"trial","train":[item("train")],"validation":[item("hidden")],"test":(0..6).map(|i|item(&format!("final{i}"))).collect::<Vec<_>>(),"replicates":3,"timeout_seconds":2,"max_calls":66,"seed":"old"});
    fs::write(
        d.join("target"),
        r#"#!/usr/bin/env python3
import json,sys
req=json.load(sys.stdin)
assert sorted(req)==['input','replicate','skill']
k,i,r=req['skill'],req['input'],req['replicate']
if k=='fault' and i=='final0' and r==0: sys.exit(1)
x=k!='old' and k!='tie' and r!=2
if i=='final5': x=k!='loss'
print(json.dumps(dict(answer=dict(x=x,y=1),trace='ok')))
"#,
    )
    .unwrap();
    let freeze = ["freeze", "spec", "target", "dir"];
    let save = |s: &Value| fs::write(d.join("spec"), s.to_string()).unwrap();
    spec["validation"][0]["input"] = json!("train");
    save(&spec);
    reject(&freeze);
    spec["validation"][0]["input"] = json!("hidden");
    spec["max_calls"] = json!(12);
    save(&spec);
    reject(&freeze);
    spec["max_calls"] = json!(66);
    save(&spec);
    let id = run(&freeze);
    reject(&["train", "dir", "--approve", "bad"]);
    let packet = run(&["train", "dir", "--approve", &id]);
    let text = fs::read_to_string(d.join("dir/packet.json")).unwrap();
    for key in ["expected", "final", "hidden"] {
        assert!(!text.contains(key));
    }
    let mut proposal = json!({"packet":packet,"edits":[{"id":"a","allocation":"one","hypothesis":"patch","anchor":"absent","replacement":mode},{"id":"b","allocation":"one","hypothesis":"rewrite","replacement":"other"}]});
    let stage = ["stage", "dir", "edits"];
    fs::write(d.join("edits"), proposal.to_string()).unwrap();
    reject(&stage);
    proposal["edits"][0]["anchor"] = json!("old");
    if mode == "tie" {
        proposal["edits"].as_array_mut().unwrap().pop();
    }
    fs::write(d.join("edits"), proposal.to_string()).unwrap();
    let sid = run(&stage);
    let rid = run(&["validate", "dir", "--approve", &sid]);
    let test = ["test", "dir", "--approve", &rid];
    let output = run(&test);
    reject(&test);
    let result: Value = serde_json::from_str(&output).unwrap();
    let replay = [
        "report",
        "dir",
        "--receipt",
        result["receipt"].as_str().unwrap(),
    ];
    fs::remove_file(d.join("target")).unwrap();
    assert_eq!(run(&replay), output);
    fs::write(d.join("dir/validation.json"), "{}").unwrap();
    reject(&replay);
    result
}

#[test]
fn majority_and_separate_receipts() {
    let r = exercise("good");
    let a = &r["comparisons"][0];
    assert_eq!(a["wins"], 5);
    assert_eq!(a["review"], true);
    assert_eq!(r["comparisons"][1]["review"], false);
    assert_ne!(
        a["dream_result"]["report"]["receipt"],
        r["comparisons"][1]["dream_result"]["report"]["receipt"]
    );
    assert_eq!(r["scores"]["seed"]["hard_acc"], 1. / 6.);
    assert_eq!(r["scores"]["seed"]["soft_acc"], 3.5 / 6.);
}
#[test]
fn one_fault_blocks_a_task() {
    let r = exercise("fault");
    assert_eq!(r["comparisons"][0]["verdict"], "blocked");
}
#[test]
fn regression_veto() {
    let r = exercise("loss");
    assert_eq!(r["comparisons"][0]["verdict"], "regression");
}
#[test]
fn seed_wins_tie() {
    assert_eq!(exercise("tie")["selected"], "seed");
}
