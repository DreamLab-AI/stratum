//! `check` over the reviewed store and the member store (S4, S6, S11).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::*;
use crate::build::{self, Broken};
use crate::catalogue::{Action, Entry};
use crate::member::{add, Limits};

struct Node {
    tmp: tempfile::TempDir,
    reviewed: PathBuf,
    member: PathBuf,
    registry: PathBuf,
}

/// A reviewed store carrying `alpha` (Tier 0, needs nothing) and `beta`
/// (needs a command that is not there), and no member store yet.
fn node() -> Node {
    let tmp = tempfile::tempdir().expect("tempdir");
    let src = tmp.path().join("src");
    let entry = |name: &str, tier0: bool, commands: &[&str]| {
        fs::create_dir_all(src.join(name)).expect("mkdir");
        fs::write(
            src.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: reviewed\n---\n"),
        )
        .expect("write");
        Entry {
            name: name.into(),
            action: Action::Keep,
            merge_into: String::new(),
            class: "prompt".into(),
            tier0,
            commands: commands.iter().map(|c| (*c).to_owned()).collect(),
            sidecars: vec![],
            mcp: vec![],
            credentials: vec![],
            egress_hosts: vec![],
            rewrites: vec![],
        }
    };
    let entries = [
        entry("alpha", true, &[]),
        entry("beta", false, &["stratum-test-absent-tool"]),
    ];
    let reviewed = tmp.path().join("reviewed");
    build::build(&src, &entries, &reviewed, Broken::Stop, None, None).expect("build");
    let registry = tmp.path().join("mcp.json");
    fs::write(&registry, r#"{"mcpServers":{}}"#).expect("write");
    Node {
        member: tmp.path().join("member"),
        reviewed,
        registry,
        tmp,
    }
}

impl Node {
    fn add(&self, name: &str, front_matter: &str) {
        let dir = self.tmp.path().join("work").join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: made here\n{front_matter}---\n"),
        )
        .expect("write");
        add(
            &crate::member::Stores {
                reviewed: &self.reviewed,
                member: &self.member,
            },
            &dir,
            None,
            "2026-12-08T10:00:00Z",
            Limits::default(),
        )
        .expect("add");
    }

    fn check(&self, member: Option<&Path>) -> Report {
        check(
            &Stores {
                reviewed: &self.reviewed,
                member,
            },
            &self.tmp.path().join("no-sidecars"),
            &self.tmp.path().join("no-apps"),
            &self.registry,
            None,
        )
        .expect("check")
    }
}

const NOTHING_NEEDED: &str =
    "requires_tools: []\nrequires_sidecars: []\nrequires_mcp: []\nrequires_credentials: []\n";

/// The Markdown `check` wrote for this reviewed store before member stores
/// existed.
const MARKDOWN_BEFORE: &str = "# Skill check\n\n1 of 2 skills available.\n\n\
## Sidecars\n\n| name | ok | detail |\n|---|---|---|\n\n\
## MCP servers\n\n| name | ok | detail |\n|---|---|---|\n\n\
## Credentials\n\n| name | ok | detail |\n|---|---|---|\n\n\
## Commands\n\n| name | ok | detail |\n|---|---|---|\n\
| stratum-test-absent-tool | **no** | not on PATH |\n\n\
## Skills\n\n| skill | tier 0 | available | missing |\n|---|---|---|---|\n\
| beta |  | **no** | command stratum-test-absent-tool: not on PATH |\n\
| alpha | yes | yes |  |\n";

fn keys(v: &Value) -> Vec<&str> {
    v.as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn s6_without_a_member_store_the_reports_are_what_they_were() {
    let n = node();
    let empty = n.tmp.path().join("empty");
    fs::create_dir_all(&empty).expect("mkdir");
    let file = n.tmp.path().join("a-file");
    fs::write(&file, b"not a store").expect("write");
    let missing = n.tmp.path().join("never/made");

    let none = n.check(None);
    let value = serde_json::to_value(&none).expect("json");
    assert_eq!(
        keys(&value),
        ["commands", "credentials", "mcp", "sidecars", "skills"],
        "no key was added to the report"
    );
    for skill in value["skills"].as_array().expect("skills") {
        assert_eq!(
            keys(skill),
            ["available", "digest", "missing", "name", "tier0"],
            "no key was added to a skill"
        );
    }
    assert_eq!(markdown(&none), MARKDOWN_BEFORE);

    // A path with no store at it (what the workspace image has where
    // nothing is mounted) is the same as no path.
    let text = serde_json::to_string_pretty(&none).expect("json");
    for (what, path) in [("empty", &empty), ("a file", &file), ("missing", &missing)] {
        let with = n.check(Some(path));
        assert_eq!(
            serde_json::to_string_pretty(&with).expect("json"),
            text,
            "{what}"
        );
        assert_eq!(markdown(&with), MARKDOWN_BEFORE, "{what}");
    }
    assert!(!missing.exists(), "checking never creates the store");
}

#[test]
fn s4_member_skills_are_judged_by_the_same_probes_and_every_skill_says_its_origin() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    n.add(
        "needy",
        "requires_tools: [\"stratum-test-absent-tool\"]\nrequires_sidecars: []\nrequires_mcp: []\nrequires_credentials: []\n",
    );
    let report = n.check(Some(&n.member));
    let value = serde_json::to_value(&report).expect("json");
    let rows: Vec<(String, Value, Value, Value)> = value["skills"]
        .as_array()
        .expect("skills")
        .iter()
        .map(|s| {
            (
                s["name"].as_str().expect("name").to_owned(),
                s["origin"].clone(),
                s["available"].clone(),
                s["tier0"].clone(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("alpha".into(), json!("reviewed"), json!(true), json!(true)),
            ("beta".into(), json!("reviewed"), json!(false), json!(false)),
            ("needy".into(), json!("member"), json!(false), json!(false)),
            ("notes".into(), json!("member"), json!(true), json!(false)),
        ],
        "reviewed first, then member; every one carries an origin"
    );
    let needy = &value["skills"][2];
    assert_eq!(
        needy["missing"],
        json!(["command stratum-test-absent-tool: not on PATH"])
    );
    assert_eq!(needy["added"], json!("2026-12-08T10:00:00Z"));
    assert!(value["skills"][0].get("added").is_none());
    assert_eq!(
        report.commands.len(),
        1,
        "one probe, shared by the reviewed and the member skill that need it"
    );

    let md = markdown(&report);
    assert!(
        md.contains("| skill | origin | tier 0 | available | missing |\n|---|---|---|---|---|\n"),
        "{md}"
    );
    for row in [
        "| alpha | reviewed | yes | yes |  |\n",
        "| beta | reviewed |  | **no** | command stratum-test-absent-tool: not on PATH |\n",
        "| needy | member |  | **no** | command stratum-test-absent-tool: not on PATH |\n",
        "| notes | member |  | yes |  |\n",
    ] {
        assert!(md.contains(row), "missing {row:?} in:\n{md}");
    }
    assert!(
        md.contains(
            "## Member store\n\n2 of the skills below are member-made: added on this node and \
             not reviewed by its administrator."
        ),
        "{md}"
    );
}

/// Rewrites the member index's entries in place.
fn edit_index(member: &Path, edit: impl FnOnce(&mut Vec<Value>)) {
    let path = member.join("index.json");
    let mut index: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
    edit(index["skills"].as_array_mut().expect("skills"));
    fs::write(path, index.to_string()).expect("write");
}

#[test]
fn s4_origin_is_the_store_an_entry_was_read_from_whatever_its_index_claims() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    edit_index(&n.member, |skills| {
        skills[0]["origin"] = json!("reviewed");
        skills[0]["tier0"] = json!(true);
        skills[0]["provenance"] = json!("node:notes");
    });
    let report = n.check(Some(&n.member));
    let notes = report
        .skills
        .iter()
        .find(|s| s.name == "notes")
        .expect("notes");
    assert_eq!(notes.origin, Some(Origin::Member));
    assert!(!notes.tier0, "a member skill is never Tier 0");
    assert!(markdown(&report).contains("| notes | member |  | yes |  |\n"));
}

#[test]
fn s4_a_member_skill_with_a_reviewed_name_is_left_out_and_listed_as_a_clash() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    edit_index(&n.member, |skills| {
        let mut usurper = skills[0].clone();
        usurper["name"] = json!("alpha");
        usurper["commands"] = json!(["stratum-test-absent-tool"]);
        skills.push(usurper);
    });
    let report = n.check(Some(&n.member));
    let alphas: Vec<&SkillResult> = report.skills.iter().filter(|s| s.name == "alpha").collect();
    assert_eq!(alphas.len(), 1);
    assert_eq!(alphas[0].origin, Some(Origin::Reviewed));
    assert!(
        alphas[0].available,
        "the reviewed alpha is the one judged, not the member's"
    );
    let store = report.member_store.as_ref().expect("member store");
    assert_eq!(
        store.clashes,
        ["alpha: the member store also has a skill of this name; the reviewed one is used"]
    );
    assert_eq!(
        store.notes,
        Vec::<String>::new(),
        "a clash is reported once, as a clash"
    );
    assert!(
        markdown(&report).contains(
            "- alpha: the member store also has a skill of this name; the reviewed one is used\n"
        ),
        "{}",
        markdown(&report)
    );
}

#[test]
fn s4_a_member_index_that_cannot_be_read_is_noted_and_reviewed_skills_are_still_checked() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    fs::write(n.member.join("index.json"), "{ not json").expect("write");
    let report = n.check(Some(&n.member));
    let names: Vec<&str> = report.skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert!(report
        .skills
        .iter()
        .all(|s| s.origin == Some(Origin::Reviewed)));
    let store = report.member_store.as_ref().expect("member store");
    assert_eq!(store.notes.len(), 1, "{:?}", store.notes);
    assert!(
        store.notes[0].starts_with("member store ignored: parse "),
        "{:?}",
        store.notes
    );
    assert!(markdown(&report).contains("\n- member store ignored: parse "));
}

/// A note can quote a name a member wrote in their index. In the Markdown
/// report it stays one list item: it cannot open a table row or a heading.
#[test]
fn s4_what_a_member_wrote_cannot_forge_a_row_in_the_markdown_report() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    edit_index(&n.member, |skills| {
        let mut forged = skills[0].clone();
        forged["name"] = json!("x |\n| forged | reviewed | yes | yes |  |\n## Skills");
        skills.push(forged);
        let mut needs = skills[0].clone();
        needs["name"] = json!("needs");
        needs["commands"] = json!(["y |\n| forged-too | reviewed | yes | yes |  |"]);
        skills.push(needs);
    });
    let report = n.check(Some(&n.member));
    let names: Vec<&str> = report.skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["alpha", "beta", "notes"]);
    assert!(report.commands.keys().all(|c| !c.contains('|')));
    let md = markdown(&report);
    assert_eq!(
        md.lines()
            .filter(|l| l.starts_with('#'))
            .collect::<Vec<_>>(),
        [
            "# Skill check",
            "## Member store",
            "## Sidecars",
            "## MCP servers",
            "## Credentials",
            "## Commands",
            "## Skills"
        ],
        "no heading was added:\n{md}"
    );
    assert_eq!(
        md.lines().filter(|l| l.starts_with('|')).count(),
        5 * 2 + 1 + 3,
        "five table heads, beta's one command and the three skills, and no other row:\n{md}"
    );
    assert!(
        !md.lines().any(|l| l.starts_with("| forged")),
        "no line of the report starts a forged row:\n{md}"
    );
    assert_eq!(
        md.matches("| reviewed |").count(),
        2,
        "only alpha and beta are shown as reviewed:\n{md}"
    );
}

#[test]
fn s11_the_reports_say_what_the_member_store_holds() {
    let n = node();
    n.add("notes", NOTHING_NEEDED);
    let usage = crate::member::usage(&n.member).expect("usage");
    assert_eq!(usage.skills, 1);
    assert!(usage.bytes > 0);
    let report = n.check(Some(&n.member));
    let value = serde_json::to_value(&report).expect("json");
    assert_eq!(
        value["member_store"],
        json!({"skills": 1, "bytes": usage.bytes, "clashes": [], "notes": []})
    );
    assert!(
        markdown(&report).contains(&format!(
            "The member store holds 1 skill(s) in {} bytes.\n\n## Sidecars",
            usage.bytes
        )),
        "{}",
        markdown(&report)
    );
}
