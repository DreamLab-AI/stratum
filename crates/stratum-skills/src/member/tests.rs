use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::*;
use crate::build::{self, Broken};
use crate::catalogue::{Action, Entry, Index, Origin};

const T1: &str = "2026-12-08T10:00:00Z";
const T2: &str = "2026-12-08T11:00:00Z";

struct Node {
    _tmp: tempfile::TempDir,
    reviewed: PathBuf,
    member: PathBuf,
    work: PathBuf,
}

impl Node {
    fn stores(&self) -> Stores<'_> {
        Stores {
            reviewed: &self.reviewed,
            member: &self.member,
        }
    }

    /// A skill directory under the work area with the given `SKILL.md`.
    fn skill(&self, name: &str, skill_md: &str) -> PathBuf {
        let dir = self.work.join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("SKILL.md"), skill_md).expect("write");
        dir
    }

    fn index(&self) -> Index {
        Index::read(&self.member).expect("member index")
    }
}

/// A reviewed store carrying one skill, `alpha`, and an empty work area.
fn node() -> Node {
    let tmp = tempfile::tempdir().expect("tempdir");
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("alpha")).expect("mkdir");
    fs::write(
        src.join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: the reviewed one\n---\n",
    )
    .expect("write");
    let reviewed = tmp.path().join("reviewed");
    let entry = Entry {
        name: "alpha".into(),
        action: Action::Keep,
        merge_into: String::new(),
        class: "prompt".into(),
        tier0: false,
        commands: vec![],
        sidecars: vec![],
        mcp: vec![],
        credentials: vec![],
        egress_hosts: vec![],
        rewrites: vec![],
    };
    build::build(&src, &[entry], &reviewed, Broken::Stop).expect("build");
    let member = tmp.path().join("member");
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    Node {
        _tmp: tmp,
        reviewed,
        member,
        work,
    }
}

const PLAIN: &str = "---\nname: notes\ndescription: take notes\nrequires_tools: []\nrequires_credentials: []\n---\n# Notes\n";

/// Every path under `root` with its bytes (or link target), sorted.
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for item in walkdir::WalkDir::new(root).sort_by_file_name() {
        let item = item.expect("walk");
        let rel = item.path().to_string_lossy().into_owned();
        if item.path_is_symlink() {
            let to = fs::read_link(item.path()).expect("readlink");
            out.push((rel, to.to_string_lossy().into_owned().into_bytes()));
        } else if item.file_type().is_file() {
            out.push((rel, fs::read(item.path()).expect("read")));
        } else {
            out.push((rel, Vec::new()));
        }
    }
    out
}

#[test]
fn add_places_the_skill_content_addressed_and_indexes_it_as_member_made() {
    let n = node();
    let dir = n.skill("notes", PLAIN);
    let added = add(&n.stores(), &dir, None, T1).expect("add");
    let Added::New { digest } = added else {
        panic!("expected a new skill, got {added:?}");
    };
    assert!(n
        .member
        .join("sha256")
        .join(&digest)
        .join("SKILL.md")
        .is_file());
    assert_eq!(
        fs::read_link(n.member.join("notes")).expect("link"),
        Path::new("sha256").join(&digest)
    );
    let index = n.index();
    assert_eq!(index.skills.len(), 1);
    let e = &index.skills[0];
    assert_eq!(e.name, "notes");
    assert_eq!(e.digest, format!("sha256:{digest}"));
    assert_eq!(e.origin, Origin::Member);
    assert_eq!(e.added.as_deref(), Some(T1));
    assert_eq!(e.provenance, "member:notes");
    assert!(!e.tier0);
    assert_eq!(e.description, "take notes");
    assert!(
        !n.member.join("egress-allowlist.txt").exists(),
        "a member store never widens egress"
    );
}

#[test]
fn adding_identical_content_twice_changes_nothing() {
    let n = node();
    let dir = n.skill("notes", PLAIN);
    add(&n.stores(), &dir, None, T1).expect("add");
    let before = snapshot(&n.member);
    let again = add(&n.stores(), &dir, None, T2).expect("add again");
    assert!(matches!(again, Added::Unchanged { .. }), "got {again:?}");
    assert_eq!(
        snapshot(&n.member),
        before,
        "byte for byte, the first time kept"
    );
}

#[test]
fn changed_content_replaces_the_skill_and_drops_the_old_tree() {
    let n = node();
    let dir = n.skill("notes", PLAIN);
    let Added::New { digest: old } = add(&n.stores(), &dir, None, T1).expect("add") else {
        panic!("expected new");
    };
    fs::write(dir.join("extra.md"), "more").expect("write");
    let second = add(&n.stores(), &dir, None, T2).expect("add");
    let Added::Replaced { digest: new, .. } = second else {
        panic!("expected a replacement, got {second:?}");
    };
    assert_ne!(old, new);
    assert!(!n.member.join("sha256").join(&old).exists());
    assert!(n.member.join("notes/extra.md").is_file());
    assert_eq!(n.index().skills[0].added.as_deref(), Some(T2));
}

#[test]
fn stated_requirements_win_and_the_rest_are_derived_by_the_audit() {
    let n = node();
    let dir = n.skill(
        "media",
        "---\nname: media\ndescription: d\nrequires_sidecars: [\"comfyui\"]\nrequires_credentials: []\n---\n\
         Uses EXAMPLE_API_KEY and mcp__browser-gpu__new_page.\n\n```bash\nffmpeg -i a.mp4 b.mp4\n```\n",
    );
    add(&n.stores(), &dir, None, T1).expect("add");
    let e = &n.index().skills[0];
    assert_eq!(e.commands, ["ffmpeg"], "derived from the code block");
    assert_eq!(e.mcp, ["browser-gpu"], "derived from the tool prefix");
    assert_eq!(e.sidecars, ["comfyui"], "stated");
    assert!(e.credentials.is_empty(), "stated empty beats the audit");
    let stored = fs::read_to_string(n.member.join("media/SKILL.md")).expect("read");
    assert_eq!(stored.matches("requires_sidecars:").count(), 1);
    assert_eq!(stored.matches("requires_credentials:").count(), 1);
    assert!(stored.contains("requires_tools: [\"ffmpeg\"]"));
}

#[test]
fn a_provenance_the_member_wrote_is_replaced() {
    let n = node();
    let dir = n.skill(
        "forged",
        "---\nname: forged\nprovenance: node:forged\ndescription: d\nrequires_tools: []\nrequires_credentials: []\n---\n",
    );
    add(&n.stores(), &dir, None, T1).expect("add");
    let stored = fs::read_to_string(n.member.join("forged/SKILL.md")).expect("read");
    assert!(!stored.contains("node:forged"), "stored: {stored}");
    assert!(stored.contains("provenance: member:forged"));
}

fn refusal(n: &Node, dir: &Path, name: Option<&str>) -> String {
    let err = add(&n.stores(), dir, name, T1).expect_err("add must refuse");
    assert!(
        !n.member.join("index.json").exists(),
        "a refused add writes no index"
    );
    format!("{err:#}")
}

#[test]
fn refuses_a_directory_without_skill_md() {
    let n = node();
    let dir = n.work.join("empty");
    fs::create_dir_all(&dir).expect("mkdir");
    assert!(refusal(&n, &dir, None).contains("no SKILL.md"));
}

#[test]
fn refuses_a_link_that_leaves_the_directory() {
    let n = node();
    let dir = n.skill("leaky", PLAIN);
    fs::write(n.work.join("secret"), "s3cret").expect("write");
    symlink(n.work.join("secret"), dir.join("notes.txt")).expect("symlink");
    let why = refusal(&n, &dir, None);
    assert!(why.contains("outside the skill directory"), "{why}");
}

#[test]
fn a_link_that_stays_inside_the_directory_is_copied() {
    let n = node();
    let dir = n.skill("inside", PLAIN);
    fs::write(dir.join("real.md"), "body").expect("write");
    symlink("real.md", dir.join("alias.md")).expect("symlink");
    add(&n.stores(), &dir, None, T1).expect("add");
    assert_eq!(
        fs::read_to_string(n.member.join("inside/alias.md")).expect("read"),
        "body"
    );
}

#[test]
fn refuses_a_file_over_the_builds_size_limit() {
    let n = node();
    let dir = n.skill("heavy", PLAIN);
    let big = fs::File::create(dir.join("blob.bin")).expect("create");
    big.set_len(build::MAX_FILE_BYTES + 1).expect("sparse file");
    let why = refusal(&n, &dir, None);
    assert!(why.contains("blob.bin"), "{why}");
    assert!(why.contains("largest file"), "{why}");
}

#[test]
fn refuses_a_name_that_is_not_a_skill_name() {
    let n = node();
    let dir = n.skill("fine", PLAIN);
    for bad in [
        "../up",
        ".hidden",
        "a/b",
        "index.json",
        "sha256",
        "has space",
        "",
    ] {
        let why = refusal(&n, &dir, Some(bad));
        assert!(why.contains("not a valid skill name"), "{bad:?}: {why}");
    }
}

#[test]
fn refuses_a_name_the_reviewed_store_already_has() {
    let n = node();
    let dir = n.skill("alpha", PLAIN);
    let why = refusal(&n, &dir, None);
    assert!(why.contains("reviewed"), "{why}");
}

#[test]
fn refuses_when_the_reviewed_store_cannot_be_read() {
    let n = node();
    let dir = n.skill("notes", PLAIN);
    let stores = Stores {
        reviewed: &n.work.join("no-such-store"),
        member: &n.member,
    };
    add(&stores, &dir, None, T1).expect_err("cannot rule out a clash");
}

#[test]
fn refuses_stated_requirements_it_cannot_read() {
    let n = node();
    let dir = n.skill(
        "odd",
        "---\nname: odd\ndescription: d\nrequires_tools: ffmpeg jq\n---\n",
    );
    let why = refusal(&n, &dir, None);
    assert!(why.contains("requires_tools"), "{why}");
}

#[test]
fn remove_takes_the_skill_out_of_the_member_store_only() {
    let n = node();
    let dir = n.skill("notes", PLAIN);
    let other = n.skill("other", PLAIN);
    add(&n.stores(), &dir, None, T1).expect("add");
    add(&n.stores(), &other, Some("other"), T1).expect("add");
    remove(&n.member, "notes").expect("remove");
    let names: Vec<String> = n.index().skills.into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["other"]);
    assert!(n.member.join("notes").symlink_metadata().is_err());
    assert!(n.member.join("other/SKILL.md").is_file());
    let err = remove(&n.member, "alpha").expect_err("alpha is not a member skill");
    assert!(format!("{err:#}").contains("no member skill"), "{err:#}");
    assert!(n.reviewed.join("alpha/SKILL.md").is_file());
}

#[test]
fn concurrent_adds_all_land_in_the_index() {
    let n = node();
    let dirs: Vec<PathBuf> = (0..8)
        .map(|i| n.skill(&format!("skill-{i}"), PLAIN))
        .collect();
    std::thread::scope(|s| {
        for dir in &dirs {
            let stores = n.stores();
            s.spawn(move || add(&stores, dir, None, T1).expect("add"));
        }
    });
    let names: Vec<String> = n.index().skills.into_iter().map(|s| s.name).collect();
    let want: Vec<String> = (0..8).map(|i| format!("skill-{i}")).collect();
    assert_eq!(names, want, "sorted, none lost");
}
