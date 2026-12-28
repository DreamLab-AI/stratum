//! A symbolic link at any level of the cache, or in a path given on the command line, is
//! refused by every command and by the library, and nothing is read or written through it.
//!
//! Reproduces the faults of 0.1.0, where `store` wrote the entry through a bucket-level
//! link, `lookup` then reported a hit through it, and `key` and `lookup` did not look at
//! the cache directory at all.
#![cfg(unix)]

mod common;

use common::{KEY, Scratch, listing, stderr, stdout};
use generation_cache::{Cache, Lookup, Request};
use std::{fs, os::unix::fs::symlink, path::PathBuf};

/// The library request with the same key as [`common::REQUEST`].
fn request() -> Request {
    let mut request = Request::new("pocket", "m", serde_json::json!({}));
    request.text = Some("hi".to_owned());
    assert_eq!(request.hash(), KEY);
    request
}

/// Plant a link to `outside/target` at `level` of the cache; return the link's path.
fn plant(s: &Scratch, level: &str) -> PathBuf {
    let target = s.outside.join("target");
    fs::create_dir_all(&target).unwrap();
    let link = match level {
        "cache" => s.root.join("cache"),
        "generation" => s.root.join("cache/generation"),
        "bucket" => s.bucket(),
        "entry" => s.entry(),
        other => panic!("{other}"),
    };
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(&target, &link).unwrap();
    link
}

const LEVELS: [&str; 4] = ["cache", "generation", "bucket", "entry"];

#[test]
fn every_command_refuses_a_link_at_every_cache_level() {
    for level in LEVELS {
        for verb in ["key", "lookup", "store"] {
            let s = Scratch::new("link-cli");
            let link = plant(&s, level);
            let extra: &[&str] = if verb == "store" {
                &["--output", "out.wav"]
            } else {
                &[]
            };
            let output = s.verb(verb, extra);
            let what = format!("{verb} with a {level}-level link");
            assert_eq!(output.status.code(), Some(2), "{what}: {output:?}");
            assert!(stdout(&output).is_empty(), "{what} printed a result");
            let message = stderr(&output);
            assert!(
                message.contains(link.to_str().unwrap()) && message.contains("symbolic link"),
                "{what} must name the link: {message}"
            );
            assert!(
                listing(&s.outside.join("target")).is_empty(),
                "{what} wrote outside the root"
            );
            assert!(
                link.symlink_metadata().unwrap().is_symlink(),
                "{what} replaced the link"
            );
            assert!(
                !s.root.join("generation-receipt.jsonl").exists(),
                "{what} wrote a receipt"
            );
        }
    }
}

#[test]
fn the_library_refuses_a_link_at_every_cache_level() {
    for level in LEVELS {
        let s = Scratch::new("link-lib");
        let link = plant(&s, level);
        let cache = Cache::in_root(&s.root);
        let lookup = cache.lookup(&request()).unwrap_err().to_string();
        assert!(lookup.contains(link.to_str().unwrap()), "{level}: {lookup}");
        let store = cache
            .store(&request(), &[("out.wav", b"RIFF")])
            .unwrap_err()
            .to_string();
        assert!(store.contains(link.to_str().unwrap()), "{level}: {store}");
        assert!(listing(&s.outside.join("target")).is_empty(), "{level}");
        assert!(link.symlink_metadata().unwrap().is_symlink(), "{level}");
    }
}

#[test]
fn a_hit_is_not_reported_through_a_bucket_link() {
    // What 0.1.0 did: the entry is real, but it lives outside and is reached by a link.
    let s = Scratch::new("link-hit");
    let elsewhere = Scratch::new("link-hit-elsewhere");
    assert_eq!(
        elsewhere
            .verb("store", &["--output", "out.wav"])
            .status
            .code(),
        Some(0)
    );
    fs::create_dir_all(s.root.join("cache/generation")).unwrap();
    symlink(elsewhere.bucket(), s.bucket()).unwrap();
    let output = s.verb("lookup", &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stdout(&output).is_empty());
    assert!(Cache::in_root(&s.root).lookup(&request()).is_err());
}

#[test]
fn a_link_that_stays_inside_the_root_and_a_dangling_link_are_refused_too() {
    let s = Scratch::new("link-inside");
    fs::create_dir_all(s.root.join("real-cache")).unwrap();
    symlink(s.root.join("real-cache"), s.root.join("cache")).unwrap();
    for verb in ["key", "lookup"] {
        assert_eq!(s.verb(verb, &[]).status.code(), Some(2), "{verb}");
    }
    assert_eq!(
        s.verb("store", &["--output", "out.wav"]).status.code(),
        Some(2)
    );
    assert!(listing(&s.root.join("real-cache")).is_empty());

    let d = Scratch::new("link-dangling");
    fs::create_dir_all(d.bucket()).unwrap();
    symlink(d.outside.join("not-there"), d.entry()).unwrap();
    for verb in ["key", "lookup"] {
        assert_eq!(d.verb(verb, &[]).status.code(), Some(2), "{verb}");
    }
    assert_eq!(
        d.verb("store", &["--output", "out.wav"]).status.code(),
        Some(2)
    );
    assert!(!d.outside.join("not-there").exists());
}

#[test]
fn a_linked_file_inside_an_entry_is_an_error_not_a_hit() {
    for name in ["out.wav", "complete.json"] {
        let s = Scratch::new("link-file");
        let cache = Cache::in_root(&s.root);
        let entry = cache.store(&request(), &[("out.wav", b"RIFF")]).unwrap();
        // Move the real file outside and leave a link to it: the bytes still match.
        let moved = s.outside.join(name);
        fs::rename(entry.path(name), &moved).unwrap();
        symlink(&moved, entry.path(name)).unwrap();
        let error = cache.lookup(&request()).unwrap_err().to_string();
        assert!(
            error.contains(entry.path(name).to_str().unwrap()),
            "{error}"
        );
        assert_eq!(s.verb("lookup", &[]).status.code(), Some(2));
    }
}

#[test]
fn replacing_a_stale_entry_does_not_follow_links_inside_it() {
    let s = Scratch::new("link-stale");
    fs::create_dir_all(s.entry()).unwrap();
    fs::write(s.outside.join("keep.txt"), b"keep").unwrap();
    symlink(&s.outside, s.entry().join("escape")).unwrap();
    let cache = Cache::in_root(&s.root);
    assert!(matches!(
        cache.lookup(&request()).unwrap(),
        Lookup::Stale(_)
    ));
    let entry = cache.store(&request(), &[("out.wav", b"RIFF")]).unwrap();
    assert_eq!(fs::read(entry.path("out.wav")).unwrap(), b"RIFF");
    assert!(!entry.path("escape").exists());
    assert_eq!(fs::read(s.outside.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn files_named_on_the_command_line_are_not_read_through_links() {
    let s = Scratch::new("link-input");
    fs::write(s.outside.join("secret.json"), b"{}").unwrap();
    fs::create_dir_all(s.outside.join("dir")).unwrap();
    fs::write(s.outside.join("dir/secret.json"), b"{}").unwrap();
    symlink(s.outside.join("secret.json"), s.root.join("file-link.json")).unwrap();
    symlink(s.outside.join("dir"), s.root.join("dir-link")).unwrap();
    fs::write(s.root.join("real.json"), b"{}").unwrap();
    symlink(s.root.join("real.json"), s.root.join("inside-link.json")).unwrap();
    let outside_absolute = s.outside.join("secret.json");
    let through_root = s.root.join("dir-link/secret.json");
    let paths = [
        "file-link.json",
        "dir-link/secret.json",
        "inside-link.json",
        outside_absolute.to_str().unwrap(),
        through_root.to_str().unwrap(),
        "../outside/secret.json",
    ];
    for flag in ["--params", "--input", "--weight"] {
        for path in paths {
            for verb in ["key", "lookup"] {
                let output = s.verb(verb, &[flag, path]);
                assert_eq!(
                    output.status.code(),
                    Some(2),
                    "{verb} {flag} {path}: {output:?}"
                );
            }
        }
    }
    for path in paths {
        let output = s.verb("store", &["--output", path]);
        assert_eq!(output.status.code(), Some(2), "--output {path}: {output:?}");
    }
    assert!(
        !s.root.join("cache").exists(),
        "a refused store cached a take"
    );
    assert!(!s.root.join("generation-receipt.jsonl").exists());
    // The same files by their real names are accepted.
    assert_eq!(
        s.verb("key", &["--params", "real.json"]).status.code(),
        Some(0)
    );
}

#[test]
fn the_root_itself_may_be_reached_through_a_link() {
    // Choosing the root is the caller's decision; only what lies below it is confined.
    let s = Scratch::new("link-root");
    let alias = s.outside.join("alias");
    symlink(&s.root, &alias).unwrap();
    let mut args = vec!["--root", alias.to_str().unwrap(), "store"];
    args.extend(common::REQUEST);
    args.extend(["--output", "out.wav"]);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_generation-cache"))
        .args(&args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(s.entry().join("out.wav").is_file());
    assert!(matches!(
        Cache::in_root(&alias).lookup(&request()).unwrap(),
        Lookup::Hit(_)
    ));
}

#[test]
fn an_absolute_path_may_reach_the_root_by_another_spelling() {
    // The one documented exception to "no FILE through a link": an absolute path that does
    // not start with the canonical root is canonicalised, which follows links, and must
    // then lie inside the root. What is opened is the canonical path, by handle, with no
    // link below the root.
    let s = Scratch::new("link-spelling");
    fs::write(s.root.join("real.json"), b"{}").unwrap();
    fs::create_dir(s.root.join("sub")).unwrap();
    fs::write(s.root.join("sub/real.json"), b"{}").unwrap();
    let alias = s.outside.join("alias");
    symlink(&s.root, &alias).unwrap();
    let by_name = stdout(&s.verb("key", &["--params", "real.json"]));
    for path in [alias.join("real.json"), alias.join("sub/../real.json")] {
        let output = s.verb("key", &["--params", path.to_str().unwrap()]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}: {output:?}",
            path.display()
        );
        assert_eq!(stdout(&output), by_name);
    }
    // The other spelling does not let a link below the root through, or a path out of it.
    symlink(s.outside.join("secret.json"), s.root.join("link.json")).unwrap();
    fs::write(s.outside.join("secret.json"), b"{}").unwrap();
    for path in [
        alias.join("link.json"),
        alias.join("../outside/secret.json"),
    ] {
        let output = s.verb("key", &["--params", path.to_str().unwrap()]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}: {output:?}",
            path.display()
        );
    }
}
