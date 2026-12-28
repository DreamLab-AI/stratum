//! The receipt ledger is only appended to when it is a ledger: a regular file with one hard
//! link whose lines are receipt lines, not reached through a symbolic link, and not a file
//! the same command reads. It is created when absent.
//!
//! Reproduces the faults of 0.1.0, where `store --receipt FILE` appended to any file named
//! (an input included) and a hard-linked default ledger was appended to through the shared
//! inode.

mod common;

use common::{KEY, LEDGER_LINE, Scratch, listing, stderr};
use generation_cache::{CacheState, ReceiptLine, Tier, append_receipt, ledger_spend};
use std::fs;

const DEFAULT: &str = "generation-receipt.jsonl";

fn line() -> ReceiptLine {
    serde_json::from_str(LEDGER_LINE).unwrap()
}

/// A refused store must leave no take in the cache.
fn assert_nothing_cached(s: &Scratch, what: &str) {
    assert!(!s.entry().exists(), "{what}: a refused store cached a take");
}

#[test]
fn a_ledger_that_is_an_input_of_the_same_call_is_refused() {
    for flag in ["--input", "--params", "--weight", "--output"] {
        let s = Scratch::new("ledger-input");
        // Shaped like a ledger and valid as --params, so only the same-call rule refuses it.
        let before = format!("{LEDGER_LINE}\n");
        fs::write(s.root.join("notes.jsonl"), &before).unwrap();
        let mut extra = vec!["--output", "out.wav", "--receipt", "notes.jsonl"];
        extra.extend([flag, "notes.jsonl"]);
        let output = s.verb("store", &extra);
        assert_eq!(output.status.code(), Some(2), "{flag}: {output:?}");
        let message = stderr(&output);
        assert!(
            message.contains("notes.jsonl") && message.contains(flag),
            "{flag}: {message}"
        );
        assert_eq!(
            fs::read_to_string(s.root.join("notes.jsonl")).unwrap(),
            before
        );
        assert!(!s.root.join("cache").exists(), "{flag}: cached a take");
    }
    // Another spelling of the same name is the same file.
    let s = Scratch::new("ledger-input-spelling");
    fs::write(s.root.join("notes.txt"), "my notes\n").unwrap();
    let absolute = s.root.join("notes.txt");
    let output = s.verb(
        "store",
        &[
            "--output",
            "out.wav",
            "--input",
            "./notes.txt",
            "--receipt",
            absolute.to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(fs::read_to_string(&absolute).unwrap(), "my notes\n");
}

#[test]
fn a_file_that_is_not_a_ledger_is_refused_and_left_alone() {
    let contents = [
        ("text", "# Read me\n".to_owned()),
        (
            "json",
            "{\"request_sha256\": \"only one field\"}\n".to_owned(),
        ),
        ("mixed", format!("{LEDGER_LINE}\nnot a receipt\n")),
        ("binary", "\u{0}\u{1}\u{2}".to_owned()),
    ];
    for (what, content) in &contents {
        for named in [true, false] {
            let s = Scratch::new("ledger-shape");
            let file = if named { "README.md" } else { DEFAULT };
            fs::write(s.root.join(file), content).unwrap();
            let extra: &[&str] = if named {
                &["--output", "out.wav", "--receipt", "README.md"]
            } else {
                &["--output", "out.wav"]
            };
            let output = s.verb("store", extra);
            assert_eq!(output.status.code(), Some(2), "{what}: {output:?}");
            let message = stderr(&output);
            assert!(
                message.contains(s.root.join(file).to_str().unwrap())
                    && message.contains("not a receipt ledger"),
                "{what}: {message}"
            );
            assert_eq!(&fs::read_to_string(s.root.join(file)).unwrap(), content);
            assert_nothing_cached(&s, what);
        }
    }
    // A directory is not a ledger either.
    let s = Scratch::new("ledger-dir");
    fs::create_dir(s.root.join(DEFAULT)).unwrap();
    let output = s.verb("store", &["--output", "out.wav"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("not a regular file"));
    assert_nothing_cached(&s, "directory");
}

#[cfg(unix)]
#[test]
fn a_ledger_that_is_a_symbolic_link_is_refused() {
    use std::os::unix::fs::symlink;
    for named in [true, false] {
        for target_exists in [true, false] {
            let s = Scratch::new("ledger-symlink");
            let target = s.outside.join("elsewhere.jsonl");
            if target_exists {
                fs::write(&target, format!("{LEDGER_LINE}\n")).unwrap();
            }
            let file = if named { "ledger.jsonl" } else { DEFAULT };
            symlink(&target, s.root.join(file)).unwrap();
            let extra: &[&str] = if named {
                &["--output", "out.wav", "--receipt", "ledger.jsonl"]
            } else {
                &["--output", "out.wav"]
            };
            let output = s.verb("store", extra);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            let message = stderr(&output);
            assert!(
                message.contains(s.root.join(file).to_str().unwrap())
                    && message.contains("symbolic link"),
                "{message}"
            );
            if target_exists {
                assert_eq!(
                    fs::read_to_string(&target).unwrap(),
                    format!("{LEDGER_LINE}\n")
                );
            } else {
                assert!(!target.exists(), "created a file through a dangling link");
            }
            assert_nothing_cached(&s, "symlink");
        }
    }
    // A ledger below a linked directory is refused as well.
    let s = Scratch::new("ledger-dir-symlink");
    fs::create_dir(s.outside.join("logs")).unwrap();
    symlink(s.outside.join("logs"), s.root.join("logs")).unwrap();
    let output = s.verb(
        "store",
        &["--output", "out.wav", "--receipt", "logs/ledger.jsonl"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!s.outside.join("logs/ledger.jsonl").exists());
    assert_nothing_cached(&s, "directory symlink");
}

#[test]
fn a_ledger_with_a_second_hard_link_is_refused() {
    for named in [true, false] {
        let s = Scratch::new("ledger-hardlink");
        let other = s.outside.join("other.jsonl");
        let before = format!("{LEDGER_LINE}\n");
        fs::write(&other, &before).unwrap();
        let file = if named { "ledger.jsonl" } else { DEFAULT };
        fs::hard_link(&other, s.root.join(file)).unwrap();
        let extra: &[&str] = if named {
            &["--output", "out.wav", "--receipt", "ledger.jsonl"]
        } else {
            &["--output", "out.wav"]
        };
        let output = s.verb("store", extra);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let message = stderr(&output);
        assert!(
            message.contains(s.root.join(file).to_str().unwrap())
                && message.contains("2 hard links"),
            "{message}"
        );
        assert_eq!(fs::read_to_string(&other).unwrap(), before);
        assert_nothing_cached(&s, "hard link");
    }
}

#[test]
fn an_absent_ledger_is_created_and_a_real_one_is_appended_to() {
    let s = Scratch::new("ledger-ok");
    fs::create_dir(s.root.join("logs")).unwrap();
    let ledger = s.root.join("logs/ledger.jsonl");
    let extra = ["--output", "out.wav", "--receipt", "logs/ledger.jsonl"];
    assert_eq!(s.verb("store", &extra).status.code(), Some(0));
    assert_eq!(s.verb("store", &extra).status.code(), Some(0));
    let text = fs::read_to_string(&ledger).unwrap();
    assert_eq!(text.lines().count(), 2);
    for row in text.lines() {
        let receipt: ReceiptLine = serde_json::from_str(row).unwrap();
        assert_eq!(receipt.request_sha256, KEY);
        assert_eq!(receipt.cache, CacheState::Miss);
        assert_eq!(receipt.tier, Tier::Local);
    }
    assert!(text.ends_with('\n'));
    // The directory the ledger is to be created in must exist; none is made for it.
    let output = s.verb(
        "store",
        &["--output", "out.wav", "--receipt", "missing/ledger.jsonl"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!s.root.join("missing").exists());
}

#[cfg(unix)]
#[test]
fn a_store_that_fails_leaves_at_most_an_empty_ledger() {
    // The ledger is created before the take is cached and is never removed again, because
    // another writer may already hold it open. A store that then fails leaves it empty.
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("ledger-failed-store");
    fs::create_dir_all(s.bucket()).unwrap();
    fs::set_permissions(s.bucket(), fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(s.bucket().join("probe"), b"").is_ok() {
        // Running with a privilege that ignores directory modes: nothing to observe.
        return;
    }
    let output = s.verb("store", &["--output", "out.wav"]);
    fs::set_permissions(s.bucket(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains(s.bucket().to_str().unwrap()));
    assert_eq!(fs::read(s.root.join(DEFAULT)).unwrap(), b"");
    // The empty file is a ledger: the next store appends to it.
    assert_eq!(
        s.verb("store", &["--output", "out.wav"]).status.code(),
        Some(0)
    );
    assert_eq!(
        fs::read_to_string(s.root.join(DEFAULT))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn concurrent_first_stores_all_succeed_and_each_leaves_one_line() {
    // In 0.2.0 as first read, two processes that both found no ledger raced to create it
    // and the loser failed with "File exists".
    use std::process::{Command, Stdio};
    const PROCESSES: usize = 24;
    const ROUNDS: usize = 12;
    for round in 0..ROUNDS {
        let s = Scratch::new("ledger-concurrent");
        let children: Vec<_> = (0..PROCESSES)
            .map(|i| {
                // Half the processes store one request, the rest a request each.
                let text = if i % 2 == 0 {
                    "shared".to_owned()
                } else {
                    format!("take {i}")
                };
                Command::new(env!("CARGO_BIN_EXE_generation-cache"))
                    .arg("--root")
                    .arg(&s.root)
                    .args(["store", "--provider", "pocket", "--text", &text])
                    .args(["--output", "out.wav"])
                    .env_remove("GENERATION_ROOT")
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let output = child.wait_with_output().unwrap();
            assert_eq!(
                output.status.code(),
                Some(0),
                "round {round}: {}",
                stderr(&output)
            );
        }
        let text = fs::read_to_string(s.root.join(DEFAULT)).unwrap();
        assert!(text.ends_with('\n'), "round {round}");
        let lines: Vec<ReceiptLine> = text
            .lines()
            .map(|row| {
                serde_json::from_str(row).unwrap_or_else(|e| panic!("round {round}: {e}: {row}"))
            })
            .collect();
        assert_eq!(lines.len(), PROCESSES, "round {round}");
        assert_eq!(ledger_spend(&s.root.join(DEFAULT), "pocket").unwrap(), 0.0);
    }
}

#[test]
fn a_ledger_inside_the_cache_is_refused() {
    // 0.2.0 as first read created a ledger at the entry path, removed it as a stale entry
    // and wrote the receipt line to the unlinked file, with exit status 0.
    let entry = format!("cache/generation/{}/{KEY}", &KEY[..2]);
    let in_entry = format!("{entry}/ledger.jsonl");
    let bucket = format!("cache/generation/{}/ledger.jsonl", &KEY[..2]);
    for receipt in [
        entry.as_str(),
        in_entry.as_str(),
        bucket.as_str(),
        "cache/generation/ledger.jsonl",
        "cache/generation",
        "./cache//generation/ledger.jsonl",
    ] {
        for cached_first in [false, true] {
            let s = Scratch::new("ledger-in-cache");
            if cached_first {
                assert_eq!(
                    s.verb("store", &["--output", "out.wav"]).status.code(),
                    Some(0)
                );
            }
            let before = listing(&s.root);
            for path in [
                receipt.to_owned(),
                s.root.join(receipt).to_str().unwrap().to_owned(),
            ] {
                let output = s.verb("store", &["--output", "out.wav", "--receipt", &path]);
                let what = format!("--receipt {path} (cached first: {cached_first})");
                assert_eq!(output.status.code(), Some(2), "{what}: {output:?}");
                assert!(
                    stderr(&output).contains("inside a generation cache"),
                    "{what}: {}",
                    stderr(&output)
                );
            }
            assert_eq!(listing(&s.root), before, "{receipt}: the root changed");
        }
    }
    // Beside the cache is not inside it.
    let s = Scratch::new("ledger-beside-cache");
    fs::create_dir(s.root.join("cache")).unwrap();
    let output = s.verb(
        "store",
        &["--output", "out.wav", "--receipt", "cache/ledger.jsonl"],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fs::read_to_string(s.root.join("cache/ledger.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );

    // The library does not know the root and goes by the names in the path.
    let s = Scratch::new("ledger-in-cache-lib");
    fs::create_dir_all(s.entry()).unwrap();
    for path in [
        s.entry(),
        s.entry().join("ledger.jsonl"),
        s.bucket().join("ledger.jsonl"),
        s.root.join("cache/generation/ledger.jsonl"),
    ] {
        let error = append_receipt(&path, &line()).unwrap_err().to_string();
        assert!(error.contains("inside a generation cache"), "{error}");
        assert!(path == s.entry() || !path.exists());
    }
    assert!(listing(&s.entry()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_fifo_is_not_read_as_an_input_or_a_ledger() {
    let s = Scratch::new("ledger-fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(s.root.join("pipe"))
        .status();
    if !made.is_ok_and(|status| status.success()) {
        // No `mkfifo` program here.
        return;
    }
    // Each of these returns at once: nothing waits for a writer on the FIFO.
    for extra in [
        &["--output", "out.wav", "--input", "pipe"][..],
        &["--output", "pipe"][..],
        &["--output", "out.wav", "--receipt", "pipe"][..],
    ] {
        let output = s.verb("store", extra);
        assert_eq!(output.status.code(), Some(2), "{extra:?}: {output:?}");
        assert!(
            stderr(&output).contains("not a regular file"),
            "{extra:?}: {}",
            stderr(&output)
        );
    }
    assert!(!s.root.join("cache").exists());
}

#[test]
fn the_library_appends_only_to_a_ledger() {
    let s = Scratch::new("ledger-lib");
    let ledger = s.root.join(DEFAULT);
    // Created when absent, then appended to.
    append_receipt(&ledger, &line()).unwrap();
    append_receipt(&ledger, &line()).unwrap();
    assert_eq!(
        fs::read_to_string(&ledger).unwrap(),
        format!("{LEDGER_LINE}\n{LEDGER_LINE}\n")
    );
    assert_eq!(ledger_spend(&ledger, "fal").unwrap(), 1.0);

    // A last line without its newline is completed, not run into the next one.
    fs::write(&ledger, LEDGER_LINE).unwrap();
    append_receipt(&ledger, &line()).unwrap();
    assert_eq!(
        fs::read_to_string(&ledger).unwrap(),
        format!("{LEDGER_LINE}\n{LEDGER_LINE}\n")
    );

    // Not a ledger.
    let notes = s.root.join("notes.txt");
    fs::write(&notes, "my notes\n").unwrap();
    let error = append_receipt(&notes, &line()).unwrap_err().to_string();
    assert!(error.contains(notes.to_str().unwrap()), "{error}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "my notes\n");

    // A second hard link.
    let other = s.outside.join("other.jsonl");
    fs::hard_link(&ledger, &other).unwrap();
    let before = fs::read_to_string(&ledger).unwrap();
    let error = append_receipt(&ledger, &line()).unwrap_err().to_string();
    assert!(
        error.contains(ledger.to_str().unwrap()) && error.contains("hard links"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&other).unwrap(), before);
    fs::remove_file(&other).unwrap();
    append_receipt(&ledger, &line()).unwrap();

    // A directory, and a missing parent directory.
    assert!(append_receipt(&s.root, &line()).is_err());
    assert!(append_receipt(&s.root.join("missing/ledger.jsonl"), &line()).is_err());
    assert!(!s.root.join("missing").exists());

    // The path may be anywhere: this function is not confined to a root.
    append_receipt(&s.outside.join("elsewhere.jsonl"), &line()).unwrap();
}

#[cfg(unix)]
#[test]
fn the_library_refuses_a_ledger_that_is_a_symbolic_link() {
    use std::os::unix::fs::symlink;
    let s = Scratch::new("ledger-lib-symlink");
    let target = s.outside.join("elsewhere.jsonl");
    fs::write(&target, format!("{LEDGER_LINE}\n")).unwrap();
    let link = s.root.join(DEFAULT);
    symlink(&target, &link).unwrap();
    let error = append_receipt(&link, &line()).unwrap_err().to_string();
    assert!(
        error.contains(link.to_str().unwrap()) && error.contains("symbolic link"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        format!("{LEDGER_LINE}\n")
    );
    let dangling = s.root.join("dangling.jsonl");
    symlink(s.outside.join("not-there.jsonl"), &dangling).unwrap();
    assert!(append_receipt(&dangling, &line()).is_err());
    assert!(!s.outside.join("not-there.jsonl").exists());
}
