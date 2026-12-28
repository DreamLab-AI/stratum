//! What the `generation-cache` crate refuses on its own.
//!
//! These tests call the crate's command line ([`generation_cache::run_cli`])
//! directly, with none of this program's checks in front of it. They are the
//! reason `stratum-video` no longer checks a ledger itself, and they record
//! where the crate does not look, which is why the walk of the cache and the
//! resolution of the ledger in `src/cli.rs` are kept. The four tests that
//! assert a refusal fail with version 0.1.0 of the crate.
#![cfg(unix)]

use generation_cache::{Request, run_cli};
use serde_json::json;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

/// A root with a parameters file and a clip, and a directory elsewhere that
/// nothing may reach.
struct Ground {
    _hold: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Ground {
    fn new() -> Self {
        let hold = tempfile::Builder::new()
            .prefix("stratum-video-crate-")
            .tempdir()
            .unwrap();
        let base = hold.path().canonicalize().unwrap();
        let (root, outside) = (base.join("root"), base.join("outside"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(root.join("params.json"), "{}\n").unwrap();
        fs::write(root.join("clip.bin"), "stands for a clip\n").unwrap();
        fs::create_dir(root.join("inside")).unwrap();
        fs::write(root.join("inside/weights.bin"), "stands for weights\n").unwrap();
        fs::write(outside.join("other.bin"), "elsewhere\n").unwrap();
        fs::create_dir(outside.join("bucket")).unwrap();
        Self {
            _hold: hold,
            root,
            outside,
        }
    }

    /// Run the crate's command line: `verb` on the standard request, with
    /// `extra` after it. `Ok(true)` is exit status 0, `Ok(false)` a miss
    /// (status 1), and an error is status 2 with that message.
    fn run(&self, verb: &str, extra: &[&str]) -> Result<bool, String> {
        let mut args: Vec<OsString> = vec!["--root".into(), self.root.clone().into(), verb.into()];
        args.extend(["--provider", "local", "--params", "params.json"].map(OsString::from));
        args.extend(extra.iter().map(OsString::from));
        run_cli(args, "STRATUM_VIDEO_CRATE_CONTRACT_UNSET").map_err(|e| e.to_string())
    }

    /// `verb` on the standard request; `store` is given the clip to keep.
    fn call(&self, verb: &str) -> Result<bool, String> {
        let output: &[&str] = if verb == "store" {
            &["--output", "clip.bin"]
        } else {
            &[]
        };
        self.run(verb, output)
    }

    /// The key of the standard request, worked out by the library.
    fn key() -> String {
        Request::new("local", "", json!({})).hash()
    }

    fn outside_tree(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        tree(&self.outside)
    }
}

/// Every file below `dir` with its bytes, every directory with none, and
/// every symbolic link with its target. No link is followed.
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    use std::os::unix::ffi::OsStringExt;
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        for entry in fs::read_dir(&at).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let holds = if kind.is_symlink() {
                fs::read_link(entry.path())
                    .unwrap()
                    .into_os_string()
                    .into_vec()
            } else if kind.is_dir() {
                pending.push(entry.path());
                Vec::new()
            } else {
                fs::read(entry.path()).unwrap()
            };
            found.insert(entry.path(), holds);
        }
    }
    found
}

fn refused(result: Result<bool, String>, wants: &str, what: &str) {
    match result {
        Err(message) => assert!(message.contains(wants), "{what}: {message}"),
        Ok(status) => panic!("{what}: not refused (returned {status})"),
    }
}

#[test]
fn the_crate_refuses_a_link_on_the_way_to_the_entry() {
    let ground = Ground::new();
    let key = Ground::key();
    let bucket = format!("cache/generation/{}", &key[..2]);
    let entry = format!("{bucket}/{key}");
    let before = ground.outside_tree();
    // (the link, what it points at, directories to make first)
    let cases = [
        ("cache", ground.outside.clone(), ""),
        ("cache/generation", ground.outside.clone(), "cache"),
        (
            bucket.as_str(),
            ground.outside.join("bucket"),
            "cache/generation",
        ),
        (
            entry.as_str(),
            ground.outside.join("bucket"),
            bucket.as_str(),
        ),
        (
            bucket.as_str(),
            ground.root.join("inside"),
            "cache/generation",
        ),
        ("cache", ground.root.join("inside"), ""),
    ];
    for (link, target, parents) in cases {
        if !parents.is_empty() {
            fs::create_dir_all(ground.root.join(parents)).unwrap();
        }
        symlink(&target, ground.root.join(link)).unwrap();
        for verb in ["key", "lookup", "store"] {
            let what = format!("{verb} with {link} -> {}", target.display());
            refused(ground.call(verb), "symbolic link", &what);
        }
        assert_eq!(ground.outside_tree(), before, "{link}");
        assert_eq!(tree(&ground.root.join("inside")).len(), 1, "{link}");
        fs::remove_file(ground.root.join(link)).unwrap();
        let _ = fs::remove_dir_all(ground.root.join("cache"));
        // The ledger is made before the take is cached and is never removed.
        let _ = fs::remove_file(ground.root.join("generation-receipt.jsonl"));
    }
}

#[test]
fn the_crate_refuses_a_listed_output_that_is_a_link() {
    let ground = Ground::new();
    let key = Ground::key();
    let entry = format!("cache/generation/{}/{key}", &key[..2]);
    assert_eq!(ground.call("store"), Ok(true));
    assert_eq!(ground.call("lookup"), Ok(true));
    fs::write(ground.outside.join("clip.bin"), "stands for a clip\n").unwrap();
    fs::remove_file(ground.root.join(&entry).join("clip.bin")).unwrap();
    symlink(
        ground.outside.join("clip.bin"),
        ground.root.join(&entry).join("clip.bin"),
    )
    .unwrap();
    let before = ground.outside_tree();
    for verb in ["lookup", "store"] {
        refused(ground.call(verb), "symbolic link", verb);
    }
    assert_eq!(ground.outside_tree(), before);
    assert!(
        fs::symlink_metadata(ground.root.join(&entry).join("clip.bin"))
            .unwrap()
            .is_symlink(),
        "store replaced the entry"
    );
}

/// Where `stratum-video` is stricter than the crate. If a later version of
/// the crate refuses these as well, this test fails and the checks kept in
/// `src/cli.rs` can be looked at again.
#[test]
fn the_crate_does_not_look_where_the_request_does_not_reach() {
    let ground = Ground::new();
    let key = Ground::key();
    let entry = format!("cache/generation/{}/{key}", &key[..2]);
    let other = if key.starts_with("zz") { "yy" } else { "zz" };
    let before = ground.outside_tree();

    // A link in the place of a bucket this request does not use.
    fs::create_dir_all(ground.root.join("cache/generation")).unwrap();
    symlink(
        ground.outside.join("bucket"),
        ground.root.join("cache/generation").join(other),
    )
    .unwrap();
    assert_eq!(ground.call("key"), Ok(true));
    assert_eq!(ground.call("lookup"), Ok(false));
    assert_eq!(ground.call("store"), Ok(true));
    assert_eq!(ground.call("lookup"), Ok(true));
    assert_eq!(ground.outside_tree(), before);
    fs::remove_file(ground.root.join("cache/generation").join(other)).unwrap();

    // A link in the entry that `complete.json` does not list.
    symlink(
        ground.outside.join("other.bin"),
        ground.root.join(&entry).join("extra.bin"),
    )
    .unwrap();
    assert_eq!(ground.call("lookup"), Ok(true));
    // A listed output that is a link: `key` reads no file of the entry.
    fs::remove_file(ground.root.join(&entry).join("extra.bin")).unwrap();
    fs::remove_file(ground.root.join(&entry).join("clip.bin")).unwrap();
    symlink(
        ground.root.join("clip.bin"),
        ground.root.join(&entry).join("clip.bin"),
    )
    .unwrap();
    assert_eq!(ground.call("key"), Ok(true));
    assert_eq!(ground.outside_tree(), before);

    // A default ledger that is a link out of the root: only `store` opens
    // the ledger, so `key` and `lookup` do not see it.
    fs::remove_dir_all(ground.root.join("cache")).unwrap();
    fs::remove_file(ground.root.join("generation-receipt.jsonl")).unwrap();
    symlink(
        ground.outside.join("other.bin"),
        ground.root.join("generation-receipt.jsonl"),
    )
    .unwrap();
    assert_eq!(ground.call("key"), Ok(true));
    assert_eq!(ground.call("lookup"), Ok(false));
    assert_eq!(ground.outside_tree(), before);
}

#[test]
fn the_crate_refuses_a_file_that_leaves_the_root_or_passes_a_link() {
    let ground = Ground::new();
    symlink(&ground.outside, ground.root.join("away")).unwrap();
    symlink(ground.root.join("inside"), ground.root.join("near")).unwrap();
    let elsewhere = ground.outside.join("other.bin");
    let elsewhere = elsewhere.to_str().unwrap();
    let before = ground.outside_tree();
    for (extra, wants) in [
        // Out of the root through a link.
        (vec!["--output", "away/other.bin"], "symbolic link"),
        (
            vec!["--output", "clip.bin", "--input", "away/other.bin"],
            "symbolic link",
        ),
        (
            vec!["--output", "clip.bin", "--weight", "away/other.bin"],
            "symbolic link",
        ),
        // Through a link that stays inside the root: refused as well.
        (
            vec!["--output", "clip.bin", "--weight", "near/weights.bin"],
            "symbolic link",
        ),
        (
            vec!["--output", "clip.bin", "--input", "near/weights.bin"],
            "symbolic link",
        ),
        // Out of the root by name.
        (
            vec!["--output", "clip.bin", "--input", "../outside/other.bin"],
            "unsafe path",
        ),
        (
            vec!["--output", "clip.bin", "--input", elsewhere],
            "lies outside the root",
        ),
    ] {
        refused(ground.run("store", &extra), wants, &format!("{extra:?}"));
    }
    // The file inside the root is read when it is named without the link.
    assert_eq!(
        ground.run(
            "key",
            &["--weight", "inside/weights.bin", "--input", "clip.bin"]
        ),
        Ok(true)
    );
    assert!(!ground.root.join("cache").exists());
    assert!(!ground.root.join("generation-receipt.jsonl").exists());
    assert_eq!(ground.outside_tree(), before);
}

#[test]
fn the_crate_appends_only_to_a_ledger_with_one_name() {
    let ground = Ground::new();
    let root = &ground.root;
    fs::write(root.join("notes.txt"), "not a ledger\n").unwrap();
    // A line that has a request hash and nothing else is not a receipt line.
    let short = format!("{{\"request_sha256\":\"{}\"}}\n", "b".repeat(64));
    fs::write(root.join("short.jsonl"), &short).unwrap();
    // A ledger elsewhere, under a second name in the root and behind a link.
    let theirs = ground.outside.join("their-ledger.jsonl");
    fs::write(&theirs, "").unwrap();
    fs::hard_link(&theirs, root.join("second-name.jsonl")).unwrap();
    symlink(&theirs, root.join("linked.jsonl")).unwrap();
    symlink(&ground.outside, root.join("away")).unwrap();
    let before = ground.outside_tree();
    let inside = tree(root);
    for (receipt, wants) in [
        ("clip.bin", "the ledger clip.bin is also given as --output"),
        (
            "params.json",
            "the ledger params.json is also given as --params",
        ),
        ("notes.txt", "is not a receipt ledger"),
        ("short.jsonl", "is not a receipt ledger"),
        ("second-name.jsonl", "has 2 hard links"),
        ("linked.jsonl", "symbolic link"),
        ("away/ledger.jsonl", "symbolic link"),
        ("inside", "is not a regular file"),
        ("cache/generation/ledger.jsonl", "inside a generation cache"),
        ("../outside/their-ledger.jsonl", "unsafe path"),
    ] {
        let result = ground.run("store", &["--output", "clip.bin", "--receipt", receipt]);
        refused(result, wants, receipt);
        // Nothing was appended anywhere, and nothing was cached.
        assert_eq!(ground.outside_tree(), before, "{receipt}");
        assert_eq!(tree(root), inside, "{receipt}");
    }
    // An absent ledger is created, and a ledger is appended to.
    for lines in [1, 2] {
        assert_eq!(ground.call("store"), Ok(true));
        let ledger = fs::read_to_string(root.join("generation-receipt.jsonl")).unwrap();
        assert_eq!(ledger.lines().count(), lines);
    }
    assert_eq!(ground.outside_tree(), before);
}
