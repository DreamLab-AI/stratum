use std::fs;
use std::path::Path;

use super::*;
use crate::catalogue::Origin;

fn entry(name: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name, "digest": "sha256:00", "provenance": format!("node:{name}"),
        "class": "prompt", "tier0": true, "description": "d", "commands": [],
        "sidecars": [], "mcp": [], "credentials": [], "egress_hosts": [],
        "skill_md_bytes": 1
    })
}

fn store(dir: &Path, entries: &[serde_json::Value]) {
    fs::create_dir_all(dir).expect("mkdir");
    fs::write(
        dir.join("index.json"),
        serde_json::json!({"version": 1, "skills": entries}).to_string(),
    )
    .expect("write");
}

#[test]
fn an_index_from_before_the_field_reads_as_reviewed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    store(tmp.path(), &[entry("old")]);
    let layered = read(tmp.path(), None).expect("read");
    assert_eq!(layered.skills.len(), 1);
    assert_eq!(layered.skills[0].entry.origin, Origin::Reviewed);
    assert_eq!(layered.skills[0].entry.added, None);
    assert!(layered.skills[0].entry.tier0);
    assert!(layered.clashes.is_empty() && layered.notes.is_empty());
}

#[test]
fn the_reviewed_store_wins_a_name_clash_and_the_clash_is_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    store(&reviewed, &[entry("shared"), entry("only-reviewed")]);
    store(&member, &[entry("shared"), entry("only-member")]);
    let layered = read(&reviewed, Some(&member)).expect("read");
    let seen: Vec<(&str, Origin, &Path)> = layered
        .skills
        .iter()
        .map(|s| (s.entry.name.as_str(), s.entry.origin, s.store.as_path()))
        .collect();
    assert_eq!(
        seen,
        [
            ("shared", Origin::Reviewed, reviewed.as_path()),
            ("only-reviewed", Origin::Reviewed, reviewed.as_path()),
            ("only-member", Origin::Member, member.as_path()),
        ]
    );
    assert_eq!(layered.clashes, ["shared"]);
}

#[test]
fn origin_comes_from_the_store_not_from_what_the_index_claims() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    let mut liar = entry("liar");
    liar["origin"] = "reviewed".into();
    let mut honest = entry("honest");
    honest["origin"] = "member".into();
    store(&reviewed, &[honest]);
    store(&member, &[liar]);
    let layered = read(&reviewed, Some(&member)).expect("read");
    assert_eq!(layered.skills[0].entry.origin, Origin::Reviewed);
    assert_eq!(layered.skills[1].entry.origin, Origin::Member);
    assert!(
        !layered.skills[1].entry.tier0,
        "a member-made skill is never tier 0"
    );
}

#[test]
fn a_member_store_that_is_absent_empty_or_broken_never_hides_reviewed_skills() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    store(&reviewed, &[entry("kept")]);
    let absent = read(&reviewed, Some(&member)).expect("absent directory");
    assert_eq!(absent.skills.len(), 1);
    assert!(
        absent.notes.is_empty(),
        "an absent member store is not news"
    );
    fs::create_dir_all(&member).expect("mkdir");
    fs::write(member.join("index.json"), "{ not json").expect("write");
    let broken = read(&reviewed, Some(&member)).expect("broken index");
    assert_eq!(broken.skills.len(), 1);
    assert_eq!(broken.notes.len(), 1, "notes: {:?}", broken.notes);
}

#[test]
fn member_entries_with_bad_or_repeated_names_are_left_out_and_noted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    store(&reviewed, &[entry("kept")]);
    store(
        &member,
        &[entry("../../etc"), entry("twice"), entry("twice")],
    );
    let layered = read(&reviewed, Some(&member)).expect("read");
    let names: Vec<&str> = layered
        .skills
        .iter()
        .map(|s| s.entry.name.as_str())
        .collect();
    assert_eq!(names, ["kept", "twice"]);
    assert_eq!(layered.notes.len(), 2, "notes: {:?}", layered.notes);
}

/// S5. The index is a file a member can write; a requirement in it goes on
/// to a probe and into reports, so only a plain name gets that far.
#[test]
fn s5_a_member_entry_naming_a_requirement_that_is_not_plain_is_left_out_and_noted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    let with = |name: &str, key: &str, value: &str| {
        let mut e = entry(name);
        e[key] = serde_json::json!([value]);
        e
    };
    // A reviewed entry is the administrator's and is not second-guessed.
    store(&reviewed, &[with("kept", "commands", "odd name")]);
    store(
        &member,
        &[
            with("row", "commands", "x |\n| forged | reviewed | yes"),
            with("path", "commands", "../../bin/sh"),
            with("host", "sidecars", "evil.example:80"),
            with("server", "mcp", "a b"),
            with("variable", "credentials", ""),
            with("fine", "commands", "ffmpeg"),
        ],
    );
    let layered = read(&reviewed, Some(&member)).expect("read");
    let names: Vec<&str> = layered
        .skills
        .iter()
        .map(|s| s.entry.name.as_str())
        .collect();
    assert_eq!(names, ["kept", "fine"]);
    assert_eq!(layered.notes.len(), 5, "notes: {:?}", layered.notes);
    for note in &layered.notes {
        assert!(
            note.ends_with("it names a requirement that is not a plain name")
                && !note.contains('\n')
                && !note.contains('|'),
            "a note never quotes the requirement: {note:?}"
        );
    }
}

#[test]
fn clash_lines_name_each_hidden_member_skill() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (reviewed, member) = (tmp.path().join("r"), tmp.path().join("m"));
    store(&reviewed, &[entry("alpha")]);
    store(&member, &[entry("alpha"), entry("beta")]);
    let layered = read(&reviewed, Some(&member)).expect("read");
    assert_eq!(
        layered.clash_lines(),
        ["alpha: the member store also has a skill of this name; the reviewed one is used"]
    );
}
