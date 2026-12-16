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
    build::build(&src, &[entry], &reviewed, Broken::Stop, None, None).expect("build");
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
    let added = add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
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
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
    let before = snapshot(&n.member);
    let again = add(&n.stores(), &dir, None, T2, Limits::default()).expect("add again");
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
    let Added::New { digest: old } =
        add(&n.stores(), &dir, None, T1, Limits::default()).expect("add")
    else {
        panic!("expected new");
    };
    fs::write(dir.join("extra.md"), "more").expect("write");
    let second = add(&n.stores(), &dir, None, T2, Limits::default()).expect("add");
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
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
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
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
    let stored = fs::read_to_string(n.member.join("forged/SKILL.md")).expect("read");
    assert!(!stored.contains("node:forged"), "stored: {stored}");
    assert!(stored.contains("provenance: member:forged"));
}

fn refusal(n: &Node, dir: &Path, name: Option<&str>) -> String {
    let err = add(&n.stores(), dir, name, T1, Limits::default()).expect_err("add must refuse");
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
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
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
    add(&stores, &dir, None, T1, Limits::default()).expect_err("cannot rule out a clash");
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
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
    add(&n.stores(), &other, Some("other"), T1, Limits::default()).expect("add");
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
            s.spawn(move || add(&stores, dir, None, T1, Limits::default()).expect("add"));
        }
    });
    let names: Vec<String> = n.index().skills.into_iter().map(|s| s.name).collect();
    let want: Vec<String> = (0..8).map(|i| format!("skill-{i}")).collect();
    assert_eq!(names, want, "sorted, none lost");
}

// ---- the size limit (S9, S10, S11) -------------------------------------------

/// A skill directory whose stored tree is a little over `payload` bytes.
fn sized(n: &Node, name: &str, payload: usize) -> PathBuf {
    let dir = n.skill(name, PLAIN);
    fs::write(dir.join("data.bin"), vec![b'x'; payload]).expect("write");
    dir
}

fn limits(max_bytes: u64, max_skills: u64) -> Limits {
    Limits {
        max_bytes,
        max_skills,
    }
}

/// The refusal of an `add` that must fail because the store is full.
fn full(result: Result<Added>) -> StoreFull {
    let err = result.expect_err("add must refuse");
    err.downcast_ref::<StoreFull>()
        .unwrap_or_else(|| panic!("expected a full store, got: {err:#}"))
        .clone()
}

#[test]
fn s11_usage_counts_index_entries_and_the_bytes_of_every_tree() {
    let n = node();
    assert_eq!(usage(&n.member), None, "no store yet");
    fs::create_dir_all(&n.member).expect("mkdir");
    assert_eq!(usage(&n.member), None, "an empty directory is no store");

    let dir = sized(&n, "notes", 1000);
    let Added::New { digest } = add(&n.stores(), &dir, None, T1, Limits::default()).expect("add")
    else {
        panic!("expected a new skill");
    };
    let tree = n.member.join("sha256").join(&digest);
    let on_disk: u64 = ["SKILL.md", "data.bin"]
        .iter()
        .map(|f| fs::metadata(tree.join(f)).expect("stat").len())
        .sum();
    assert_eq!(
        usage(&n.member),
        Some(Usage {
            skills: 1,
            bytes: on_disk
        })
    );

    // A tree the index does not name still takes room, and is counted.
    let stray = n.member.join("sha256/stray.tmp");
    fs::create_dir_all(&stray).expect("mkdir");
    fs::write(stray.join("left-behind"), vec![0u8; 77]).expect("write");
    assert_eq!(usage(&n.member).expect("usage").bytes, on_disk + 77);

    remove(&n.member, "notes").expect("remove");
    assert_eq!(
        usage(&n.member),
        Some(Usage {
            skills: 0,
            bytes: 77
        }),
        "an emptied store is still a store"
    );
}

#[test]
fn s9_add_refuses_past_the_byte_limit_and_leaves_the_store_as_it_was() {
    let n = node();
    let first = sized(&n, "first", 1000);
    add(&n.stores(), &first, None, T1, Limits::default()).expect("add");
    let now = usage(&n.member).expect("usage");
    let before = snapshot(&n.member);

    let second = sized(&n, "second", 4000);
    let max = now.bytes + 3999;
    let refusal = full(add(&n.stores(), &second, None, T2, limits(max, 256)));
    let StoreFull::Bytes {
        name,
        after,
        now: held,
        max: limit,
    } = &refusal
    else {
        panic!("expected the byte limit, got {refusal:?}");
    };
    assert_eq!(name, "second");
    assert_eq!(*held, now);
    assert_eq!(*limit, max);
    assert!(*after > max, "{after} must be over {max}");
    let text = refusal.to_string();
    for want in [
        "the member store is full".to_owned(),
        format!("it would hold {after} bytes"),
        format!("the limit is {max}"),
        format!("it holds {} bytes in 1 skill(s) now", now.bytes),
        "STRATUM_SKILLS_MEMBER_MAX_BYTES".to_owned(),
        "nothing was added".to_owned(),
    ] {
        assert!(text.contains(&want), "{text:?} should say {want:?}");
    }
    assert_eq!(snapshot(&n.member), before, "a refusal writes nothing");

    // One byte more room and the same skill fits exactly.
    add(&n.stores(), &second, None, T2, limits(*after, 256)).expect("fits exactly");
    assert_eq!(usage(&n.member).expect("usage").bytes, *after);
}

#[test]
fn s9_a_refused_first_add_leaves_no_store() {
    let n = node();
    let dir = sized(&n, "big", 4000);
    let refusal = full(add(&n.stores(), &dir, None, T1, limits(100, 256)));
    assert!(matches!(refusal, StoreFull::Bytes { .. }), "{refusal:?}");
    assert_eq!(usage(&n.member), None, "no index was written");
    assert!(!n.member.join("big").exists(), "no link");
    assert_eq!(
        fs::read_dir(n.member.join("sha256"))
            .expect("read_dir")
            .count(),
        0,
        "no tree, finished or not"
    );
}

#[test]
fn s9_add_refuses_past_the_skill_limit_but_still_replaces() {
    let n = node();
    let first = n.skill("first", PLAIN);
    add(&n.stores(), &first, None, T1, limits(u64::MAX, 1)).expect("the first fits");
    let before = snapshot(&n.member);

    let second = n.skill("second", PLAIN);
    let refusal = full(add(&n.stores(), &second, None, T2, limits(u64::MAX, 1)));
    assert!(
        matches!(&refusal, StoreFull::Skills { name, max: 1, now } if name == "second" && now.skills == 1),
        "{refusal:?}"
    );
    let text = refusal.to_string();
    assert!(
        text.contains("second would be skill 2 of at most 1")
            && text.contains("STRATUM_SKILLS_MEMBER_MAX_SKILLS"),
        "{text:?}"
    );
    assert_eq!(snapshot(&n.member), before, "a refusal writes nothing");

    // Replacing a skill adds none, so the count is no reason to refuse it.
    fs::write(first.join("SKILL.md"), format!("{PLAIN}\nmore\n")).expect("write");
    let replaced = add(&n.stores(), &first, None, T2, limits(u64::MAX, 1)).expect("replace");
    assert!(matches!(replaced, Added::Replaced { .. }), "{replaced:?}");

    // A limit of nought admits nothing: it is a number, not "no limit".
    let m = node();
    let dir = m.skill("any", PLAIN);
    assert!(matches!(
        full(add(&m.stores(), &dir, None, T1, limits(u64::MAX, 0))),
        StoreFull::Skills { .. }
    ));
}

#[test]
fn s9_over_a_lowered_limit_a_skill_may_shrink_or_stay_but_not_grow() {
    let n = node();
    let dir = sized(&n, "notes", 4000);
    add(&n.stores(), &dir, None, T1, Limits::default()).expect("add");
    let tight = limits(100, 0);

    // The same content again writes nothing, so nothing is measured.
    let again = add(&n.stores(), &dir, None, T2, tight).expect("unchanged");
    assert!(matches!(again, Added::Unchanged { .. }), "{again:?}");

    // Smaller: the store ends up nearer the limit than it was.
    fs::write(dir.join("data.bin"), vec![b'x'; 2000]).expect("write");
    let smaller = add(&n.stores(), &dir, None, T2, tight).expect("shrinking is allowed");
    assert!(matches!(smaller, Added::Replaced { .. }), "{smaller:?}");
    let before = snapshot(&n.member);

    // Larger: refused, and the smaller one is still what is stored.
    fs::write(dir.join("data.bin"), vec![b'x'; 3000]).expect("write");
    let refusal = full(add(&n.stores(), &dir, None, T2, tight));
    assert!(matches!(refusal, StoreFull::Bytes { .. }), "{refusal:?}");
    assert_eq!(snapshot(&n.member), before);
}

#[test]
fn s9_a_tree_left_outside_the_index_counts_against_the_limit() {
    let n = node();
    let first = sized(&n, "first", 1000);
    add(&n.stores(), &first, None, T1, Limits::default()).expect("add");
    let stray = n.member.join("sha256/stray.tmp");
    fs::create_dir_all(&stray).expect("mkdir");
    fs::write(stray.join("left-behind"), vec![0u8; 50_000]).expect("write");

    let second = sized(&n, "second", 1000);
    let refusal = full(add(&n.stores(), &second, None, T2, limits(20_000, 256)));
    assert!(
        matches!(&refusal, StoreFull::Bytes { now, .. } if now.bytes > 50_000),
        "what is on disk is what is measured: {refusal:?}"
    );
}

/// S10. Each skill fits alone and the two do not fit together. Without the
/// measurement under the lock both would read an empty store and both pass.
#[test]
fn s10_of_two_concurrent_adds_that_do_not_both_fit_exactly_one_lands() {
    // What one such skill takes, measured on a store of its own.
    let probe = node();
    let dir = sized(&probe, "skill-0", 3000);
    add(&probe.stores(), &dir, None, T1, Limits::default()).expect("add");
    let one = usage(&probe.member).expect("usage").bytes;
    let room = limits(one + one / 2, 256);

    for round in 0..20 {
        let n = node();
        let dirs = [sized(&n, "skill-0", 3000), sized(&n, "skill-1", 3000)];
        let barrier = std::sync::Barrier::new(2);
        let results: Vec<Result<Added>> = std::thread::scope(|s| {
            let handles: Vec<_> = dirs
                .iter()
                .map(|dir| {
                    let (stores, barrier) = (n.stores(), &barrier);
                    s.spawn(move || {
                        barrier.wait();
                        add(&stores, dir, None, T1, room)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("thread"))
                .collect()
        });
        let landed = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(landed, 1, "round {round}: {results:?}");
        let refused = results
            .into_iter()
            .find_map(Result::err)
            .expect("one refusal");
        assert!(
            refused.downcast_ref::<StoreFull>().is_some(),
            "round {round}: the other is refused as full, not broken: {refused:#}"
        );
        let held = usage(&n.member).expect("usage");
        assert_eq!(
            (held.skills, held.bytes),
            (1, one),
            "round {round}: exactly one skill is stored, and nothing of the other"
        );
    }
}
