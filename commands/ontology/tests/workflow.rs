//! Uses a real Ontomark installation and a disposable, synthetic corpus.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for leaf in ["knowledge", "ontology", "working"] {
        fs::create_dir(dir.path().join(leaf)).unwrap();
    }
    for file in [
        "ontology/vocabulary.yaml",
        "knowledge/Clock.md",
        "knowledge/Timer.md",
    ] {
        fs::copy(Path::new("tests/fixture").join(file), dir.path().join(file)).unwrap();
    }
    dir
}
fn invoke(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-ontology"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}
fn om(root: &Path, args: &[&str]) -> Output {
    Command::new("ontomark")
        .current_dir(root)
        .args(["--repo", ".", "--json"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
#[ignore = "needs ontomark 0.15.0 on PATH"]
fn queries_and_citations_are_bound_to_observed_records() {
    let vault = fixture();
    let dir = vault.path();
    // A term that starts with a dash is a term, not an option.
    assert_eq!(
        ok(invoke(dir, &["--repo", ".", "search", "-Absent"]))["grounding"],
        "silent"
    );
    let result = ok(invoke(dir, &["--repo", ".", "ask", "Timer"]));
    assert_eq!(result["grounding"], "answered");
    assert_eq!(result["refs"][1]["id"], "Clock");
    assert_eq!(result["refs"][1]["via"], "is-a");
    let refs = tempfile::NamedTempFile::new().unwrap();
    let file = refs.path().to_str().unwrap();
    fs::write(file, result.to_string()).unwrap();
    let key = format!("{}:E2", result["call_id"].as_str().unwrap());
    assert_eq!(invoke(dir, &["resolve", file, &key]).stdout, b"Clock\n");
    let tree = ok(invoke(dir, &["--repo", ".", "tree", "Clock"]));
    assert_eq!(tree["refs"][0]["id"], "Timer");
    fs::write(file, tree.to_string()).unwrap();
    assert!(!invoke(dir, &["resolve", file, &key]).status.success());
    let ground = ok(invoke(dir, &["--repo", ".", "ground", "Timer", "Missing"]));
    assert_eq!(ground["result"]["coverage"], 0.5);
    for op in ["ask", "search", "get"] {
        assert_eq!(
            ok(invoke(dir, &["--repo", ".", op, "Absent"]))["grounding"],
            "silent"
        );
    }
    assert_eq!(
        ok(invoke(dir, &["--repo", "absent", "ask", "Clock"]))["grounding"],
        "degraded"
    );
}

#[test]
#[ignore = "needs ontomark 0.15.0 on PATH"]
fn validate_conflicts_build_and_guarded_edit() {
    let vault = fixture();
    let dir = vault.path();
    let report = ok(invoke(dir, &["--repo", ".", "validate"]));
    assert_eq!(report["result"]["knowledge"]["errors"], 0);
    assert_eq!(ok(om(dir, &["conflicts"]))["summary"]["total"], 0);
    let tmp = tempfile::tempdir().unwrap();
    let build = tmp.path().join("build");
    let out = build.to_str().unwrap();
    ok(om(dir, &["build", "--out", out]));
    assert!(fs::read_to_string(build.join("data/ontology.ttl"))
        .unwrap()
        .contains("rdfs:subClassOf ngm:clock"));
    let classes = ok(invoke(dir, &["classes", out]));
    assert_eq!(classes["result"].as_array().unwrap().len(), 2);
    let marker = build.join(".generation.json");
    let v = ok(invoke(
        dir,
        &[
            "--repo",
            ".",
            "--generation",
            marker.to_str().unwrap(),
            "get",
            "Timer",
        ],
    ));
    assert_eq!(
        v["generation"]["last_build"]["content_digest"],
        classes["generation"]["content_digest"]
    );
    let page = dir.join("knowledge/Timer.md");
    let before = fs::read(&page).unwrap();
    let op = [
        "edit",
        "Timer",
        "--set",
        "public=false",
        "--expect",
        "docs=1,blocks=1",
        "--dry-run",
    ];
    assert_eq!(ok(om(dir, &op))["blocks"], 1);
    assert_eq!(fs::read(&page).unwrap(), before);
    let mut wrong = op;
    wrong[5] = "docs=2,blocks=1";
    assert!(!om(dir, &wrong[..6]).status.success());
    assert_eq!(fs::read(&page).unwrap(), before);
    ok(om(dir, &op[..6]));
    assert!(fs::read_to_string(page)
        .unwrap()
        .contains("urn:ngm:class:timer"));
    let revised = tmp.path().join("revised");
    ok(om(dir, &["build", "--out", revised.to_str().unwrap()]));
    assert!(!revised.join("publish/pages/Timer.md").exists());
    assert!(revised.join("publish/pages/Clock.md").exists());
}

#[test]
fn paths_and_relations_get_distinct_citation_kinds() {
    let dir = tempfile::tempdir().unwrap();
    for (body, label) in [
        (serde_json::json!({"path":["clock","timer"]}), "P1"),
        (
            serde_json::json!({"relations":[{"predicate":"requires","targets":["clock"]}]}),
            "N1",
        ),
        (serde_json::json!({"rows":[["urn:clock"]]}), "S1"),
    ] {
        let v =
            serde_json::json!({"output":{"grounding":"answered","source":"loom","result":body}});
        fs::write(dir.path().join("reply"), v.to_string()).unwrap();
        assert_eq!(
            ok(invoke(dir.path(), &["label", "reply"]))["refs"][0]["label"],
            label
        );
    }
}

#[test]
#[ignore = "needs ontomark 0.15.0 on PATH"]
fn published_suggestions_are_hints_bound_to_the_reviewed_build() {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let vault = fixture();
    let dir = vault.path();
    let target = tempfile::tempdir().unwrap();
    let build = target.path().join("build");
    let path = build.to_str().unwrap();
    ok(om(dir, &["build", "--out", path]));
    let iri = "urn:ngm:class:timer";
    let preview = ok(invoke(dir, &["condense", path, iri, "--revision", "3"]));
    let provider = &preview["body"]["stratum_provider"];
    assert_eq!(provider["data_class"], "private-ontology");
    let input = provider["input"].as_str().unwrap();
    assert!(input.contains(iri));
    assert!(!input.contains("urn:ngm:class:clock"));
    let hint = json!({"summary":"A timer.","synonyms":["Countdown","countdown","timer","Clock"]});
    let reply = json!({"failed":false,"operation_id":preview["operation_id"],"output":{
        "text":hint.to_string(),"input_sha256":format!("{:x}",Sha256::digest(input.as_bytes()))}});
    let save = |r: &Value| fs::write(dir.join("reply.json"), r.to_string()).unwrap();
    save(&reply);
    let search = |query: &str| {
        invoke(
            dir,
            &[
                "classes",
                path,
                "--query",
                query,
                "--reply",
                "reply.json",
                "--revision",
                "3",
            ],
        )
    };
    let result = ok(search("countdown"));
    assert_eq!(result["grounding"], "degraded");
    assert_eq!(result["refs"][0]["via"], "suggested-alias");
    assert_eq!(
        result["result"][0]["suggestion"]["synonyms"],
        json!(["Countdown", "Clock"])
    );
    assert_eq!(result["result"][0]["suggestion"]["status"], "unverified");
    let hits = ok(search("Clock"));
    assert_eq!(hits["result"][0]["title"], "Clock");
    assert_eq!(hits["result"][1]["id"], iri);
    assert_eq!(ok(search("count"))["grounding"], "silent");
    assert_eq!(
        ok(invoke(dir, &["classes", path, "--query", "countdown"]))["grounding"],
        "silent"
    );
    assert!(!invoke(
        dir,
        &["classes", path, "--reply", "reply.json", "--revision", "4"]
    )
    .status
    .success());
    assert!(!invoke(
        dir,
        &[
            "classes",
            path,
            "--reply",
            "reply.json",
            "--reply",
            "reply.json",
            "--revision",
            "3"
        ]
    )
    .status
    .success());
    for (pointer, value) in [
        ("/failed", json!(true)),
        ("/operation_id", json!("other")),
        ("/output/input_sha256", json!("wrong")),
        (
            "/output/text",
            json!(r#"{"summary":"x","synonyms":["y"],"iri":"fake"}"#),
        ),
        (
            "/output/text",
            json!(r#"{"summary":"x","synonyms":["bad\nname"]}"#),
        ),
    ] {
        let mut bad = reply.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        save(&bad);
        assert!(!search("Clock").status.success());
    }
    save(&reply);
    for file in [".generation.json", "api/search-index.json"] {
        let file = build.join(file);
        let original = fs::read_to_string(&file).unwrap();
        let mut changed: Value = serde_json::from_str(&original).unwrap();
        if changed.is_array() {
            changed[0]["title"] = json!("New title");
        } else {
            changed["id"] = json!("new generation");
        }
        fs::write(&file, changed.to_string()).unwrap();
        assert!(!search("Clock").status.success());
        fs::write(file, original).unwrap();
    }
}
