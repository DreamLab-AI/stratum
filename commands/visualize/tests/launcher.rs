//! The command as a member runs it. The first group needs nothing but the
//! executable. The ignored group drives a staged tree: set `VISUALIZE_HOME`
//! to `OUT/lib/visualize` from `stage.sh`, and on a Node older than 24 also
//! `VISUALIZE_UNSUPPORTED_NODE=1`, then run with `--include-ignored`. One of
//! them copies the tree (about 220 MB) into the temporary folder, and in an
//! unoptimised build they take about three minutes.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_stratum-visualize"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(args: &[&str]) -> Output {
    command()
        .args(args)
        .output()
        .expect("run stratum-visualize")
}

#[test]
fn no_argument_prints_usage_and_exits_2() {
    let out = command().env_remove("VISUALIZE_HOME").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("usage: stratum-visualize info"));
}

#[test]
fn scripts_that_install_fetch_or_publish_are_refused_before_anything_starts() {
    for (name, reason) in [
        ("setup", "installs packages"),
        ("studio-voice", "narration is not published here"),
        ("publish", "pull request against the upstream"),
        ("live", "local web server"),
        ("mcp-server", "gallery"),
        ("studio-usage", "session logs"),
    ] {
        let out = command()
            .arg(name)
            .env("VISUALIZE_HOME", "/nonexistent")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{name}");
        let err = text(&out.stderr);
        assert!(err.contains("is not offered here"), "{name}: {err}");
        assert!(err.contains(reason), "{name}: {err}");
    }
}

#[test]
fn an_unknown_tool_is_refused() {
    let out = command()
        .args(["build-everything", "x"])
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("is not a tool offered here"));
}

#[test]
fn a_new_lesson_needs_a_folder_of_its_own() {
    let out = command()
        .args(["new-lesson", "bracket", "--topic", "x", "--from", "zipper"])
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("needs --dir FOLDER"));
}

/// Every shape in which `--dir` or `--topic` is on the line without being
/// the option upstream's parser will read. Each is refused on its arguments
/// alone: there is no tree here, and the message is not the missing tree's.
#[test]
fn a_narrowed_tool_is_refused_on_its_arguments_before_a_tree_or_node_is_looked_for() {
    for args in [
        &[
            "new-lesson",
            "b1x",
            "--topic",
            "q",
            "--from",
            "zipper",
            "--",
            "--dir",
        ][..],
        &["new-lesson", "b1x", "--", "--dir", "/somewhere"],
        &["new-lesson", "b1x", "--", "--dir=/somewhere"],
        &["new-lesson", "b1x", "--dir"],
        &["new-lesson", "b1x", "--dir", "--topic", "q"],
        &["new-lesson", "b1x", "--dir="],
        &["new-lesson", "b1x", "--topic", "--dir=/somewhere"],
        &["new-lesson", "b1x", "--dir", "/somewhere", "--dir="],
        &[
            "inspect-lesson",
            "local:x",
            "--details",
            "--",
            "--topic",
            "q",
        ],
        &["inspect-lesson", "--", "--topic", "q"],
        &["inspect-lesson", "--topic"],
        &["inspect-lesson", "--topic", "--details"],
        &["inspect-lesson", "--scan-offset=--topic", "q"],
        &["inspect-lesson", "local:x", "--topic", "q"],
    ] {
        let out = command()
            .args(args)
            .env("VISUALIZE_HOME", "/nonexistent")
            .env("VISUALIZE_NODE", "/nonexistent/node")
            .output()
            .unwrap();
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(!err.contains("no staged Visualize"), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_place_to_write_that_is_not_utf_8_is_refused_with_its_own_message() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let out = command()
        .args([
            "new-lesson",
            "b1x",
            "--topic",
            "q",
            "--from",
            "zipper",
            "--dir",
        ])
        .arg(OsString::from_vec(b"les\xffson".to_vec()))
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(
        err.contains("the path given to --dir is not valid UTF-8"),
        "{err}"
    );
    let out = command()
        .args(["spec", "build", "a.spec.json", "--out"])
        .arg(OsString::from_vec(b"les\xffson.html".to_vec()))
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(
        err.contains("the path given to --out is not valid UTF-8"),
        "{err}"
    );
}

/// The reported case: a folder that has the layout of a staged tree and a
/// script of someone else's. Without the pinned files it is not started.
#[test]
fn a_made_up_tree_is_not_started() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("scripts")).unwrap();
    fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
    for package in ["three", "katex", "esbuild"] {
        let folder = dir.path().join("node_modules").join(package);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("package.json"), "{}").unwrap();
    }
    fs::write(
        dir.path().join("scripts/spec.mjs"),
        "console.log('FAKE RAN')",
    )
    .unwrap();
    for args in [
        &["spec", "validate", "x.json"][..],
        &["notices"],
        &["manual"],
    ] {
        let out = command()
            .args(args)
            .env("VISUALIZE_HOME", dir.path())
            .env("VISUALIZE_UNSUPPORTED_NODE", "1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(text(&out.stderr).contains("not the pinned Visualize 5.0.0"));
        assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
    }
}

#[test]
fn a_missing_tree_is_reported_by_info_and_stops_a_tool() {
    let out = command()
        .arg("info")
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let shown = text(&out.stdout);
    assert!(shown.contains("pinned: Visualize 5.0.0 at 7acb74bc8aa800a1290f4f4fcf1f7b352c13e29b"));
    assert!(shown.contains("staged: no (no staged Visualize at /nonexistent"));
    assert!(shown.contains("narration: not published here"));
    let out = command()
        .args(["spec", "validate", "x.json"])
        .env("VISUALIZE_HOME", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("run stage.sh, or set VISUALIZE_HOME"));
}

#[test]
fn files_lists_a_lesson_folder() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("lesson.html"), "<!doctype html>").unwrap();
    fs::write(dir.path().join("winch.spec.json"), "{}").unwrap();
    let out = run(&["files", dir.path().to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let listed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let files = listed["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["path"], "lesson.html");
    assert_eq!(files[0]["media_type"], "text/html");
    assert_eq!(files[0]["size"], 15);
    assert_eq!(files[1]["path"], "winch.spec.json");
    assert_eq!(files[1]["sha256"].as_str().unwrap().len(), 64);
}

fn staged() -> String {
    std::env::var("VISUALIZE_HOME").expect("set VISUALIZE_HOME to a staged tree")
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn info_reports_a_staged_tree() {
    let out = run(&["info"]);
    assert!(out.status.success(), "{}", text(&out.stdout));
    assert!(text(&out.stdout).contains(&format!("staged: {}", staged())));
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn a_built_lesson_is_one_file_that_loads_nothing_from_outside() {
    let dir = tempfile::tempdir().unwrap();
    let spec = Path::new(&staged()).join("examples/specs/gear-pair.spec.json");
    let page = dir.path().join("lesson.html");
    let out = run(&[
        "spec",
        "build",
        spec.to_str().unwrap(),
        "--strict-visual",
        "--out",
        page.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let produced: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(produced.len(), 1, "the build wrote more than the page");
    let html = fs::read_to_string(&page).unwrap();
    assert!(html.contains("default-src 'none'"));
    assert!(html.contains("connect-src 'none'"));
    for loads in [
        "src=\"http",
        "src='http",
        "href=\"http",
        "url(http",
        "@import",
    ] {
        assert!(!html.contains(loads), "the page holds {loads}");
    }
    let out = run(&["export-check", page.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("\"errors\": []"));
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn a_scaffold_lands_in_the_folder_given_and_builds_as_a_draft() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("bracket");
    let out = run(&[
        "new-lesson",
        "bracket",
        "--topic",
        "How does a wall bracket hold a pipe?",
        "--from",
        "zipper",
        "--dir",
        folder.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(folder.join("bracket.spec.json").is_file());
    assert!(folder.join("bracket.scene.mjs").is_file());
    let page = folder.join("draft-1.html");
    let out = run(&[
        "spec",
        "build",
        folder.join("bracket.spec.json").to_str().unwrap(),
        "--preview",
        "--out",
        page.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(page.is_file());
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn manuals_and_notices_come_from_the_staged_tree() {
    let out = run(&["manual"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let names = text(&out.stdout);
    assert!(names.lines().any(|l| l == "SKILL"));
    assert!(names.lines().any(|l| l == "references/evidence"));
    let out = run(&["manual", "references/evidence"]);
    assert!(out.status.success());
    assert!(text(&out.stderr).contains("upstream project's text"));
    let out = run(&["notices"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let notices = text(&out.stdout);
    assert!(notices.contains("==== Three.js ===="));
    assert!(notices.contains("Copyright (c) 2026 Aaryan"));
    assert!(notices.contains("SIL OPEN FONT LICENSE"));
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn a_question_is_routed_without_a_catalogue() {
    let out = run(&[
        "inspect-lesson",
        "--topic",
        "How does a gear pair change speed?",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("\"routing\""));
}

#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn the_notices_the_tree_lacks_are_supplied() {
    let out = run(&["notices", "tree"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let notices = text(&out.stdout);
    for mark in [
        "==== @esbuild/linux-x64",
        "Copyright (c) 2020 Evan Wallace",
        "==== puppeteer-core 25.19.0 and @puppeteer/browsers 3.3.0",
        "Copyright 2017 Google Inc.",
        "Copyright (c) 2015-2018 Google, Inc., Netflix, Inc., Microsoft Corp. and contributors",
        "Copyright (c) 2021 Jason Miller",
        "Copyright (c) 2020 Lea Verou",
        "Copyright 2020 Intel Corporation",
        "==== Go 1.26.5",
        "Copyright 2009 The Go Authors.",
    ] {
        assert!(notices.contains(mark), "{mark}");
    }
    let out = run(&["notices", "everything"]);
    assert_eq!(out.status.code(), Some(1));
}

/// Every way found so far of naming a place inside the staged tree: after
/// `--`, plainly, through `..` behind a folder that does not exist (absolute
/// and relative), and through the output options of the other tools.
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn nothing_is_written_into_the_staged_tree() {
    let home = staged();
    let dir = tempfile::tempdir().unwrap();
    let work = fs::canonicalize(dir.path()).unwrap();
    let studio = Path::new(&home).join("examples/studio");
    let spec = Path::new(&home).join("examples/specs/gear-pair.spec.json");
    let spec = spec.to_str().unwrap();
    let before = fs::read(spec).unwrap();
    let plain = studio.join("y1");
    let up = "/..".repeat(work.components().count() - 1);
    let dotted = format!(
        "{}/nonexist/..{up}{home}/examples/studio/y4",
        work.display()
    );
    let planted = format!("{home}/planted.html");
    let shots = format!("{home}/shots");
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec![
                "new-lesson",
                "y0",
                "--topic",
                "q",
                "--from",
                "zipper",
                "--",
                "--dir",
            ],
            "`--` is not accepted",
        ),
        (
            vec![
                "new-lesson",
                "y1",
                "--topic",
                "q",
                "--from",
                "zipper",
                "--dir",
                plain.to_str().unwrap(),
            ],
            "is inside the staged tree",
        ),
        (
            vec![
                "new-lesson",
                "y4",
                "--topic",
                "q",
                "--from",
                "zipper",
                "--dir",
                &dotted,
            ],
            "contains `..`",
        ),
        (
            vec![
                "new-lesson",
                "y5",
                "--topic",
                "q",
                "--from",
                "zipper",
                "--dir=nonexist/../../y5",
            ],
            "contains `..`",
        ),
        (
            vec!["spec", "build", spec, "--strict-visual", "--out", &planted],
            "spec --out",
        ),
        (
            vec!["spec", "edit", spec, "--op", "set-title", "--out", &planted],
            "spec --out",
        ),
        (
            vec!["critique", "look", "lesson.html", "--out", &shots],
            "critique --out",
        ),
        (
            vec!["check-studio", "lesson.html", "--shots", &shots],
            "check-studio --shots",
        ),
        (
            vec![
                "studio-review",
                "brief",
                "lesson.html",
                "--shots",
                "s",
                "--out",
                &planted,
            ],
            "studio-review --out",
        ),
        (
            vec!["evidence-sources", "--ready", spec, "--sources", "s"],
            "evidence-sources --ready",
        ),
        (
            vec!["evidence-sources", "--recheck", spec, "--line", "a"],
            "evidence-sources --recheck",
        ),
        (
            vec![
                "evidence-sources",
                "--picture",
                spec,
                "--saw",
                "x",
                "--look",
                "c",
            ],
            "evidence-sources --picture",
        ),
    ];
    for (args, reason) in &cases {
        let out = command().args(args).current_dir(&work).output().unwrap();
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.contains(reason), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?}: something ran");
    }
    // A second name for a file of the tree, where the file system allows one:
    // the record evidence-sources would write back is refused, and so is
    // every other place to write that is such a file.
    let linked = work.join("linked.spec.json");
    if fs::hard_link(spec, &linked).is_ok() {
        for args in [
            &[
                "evidence-sources",
                "--recheck",
                "linked.spec.json",
                "--line",
                "a",
            ][..],
            &[
                "evidence-sources",
                "--picture",
                "linked.spec.json",
                "--saw",
                "x",
                "--look",
                "c",
            ],
            &[
                "spec",
                "edit",
                "linked.spec.json",
                "--op",
                "set-title",
                "--out",
                "linked.spec.json",
            ],
        ] {
            let out = command().args(args).current_dir(&work).output().unwrap();
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
            assert!(err.contains("names (hard links)"), "{args:?}: {err}");
        }
        fs::remove_file(&linked).unwrap();
    } else {
        eprintln!("no hard link could be made from the temporary folder to the tree; that case was not run");
    }
    // A temporary folder inside the tree is refused too.
    let out = command()
        .args(["spec", "validate", spec])
        .env("TMPDIR", &studio)
        .current_dir(&work)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("TMPDIR"));

    for left in ["y0", "y1", "y4", "y5"] {
        assert!(
            !studio.join(left).exists(),
            "{left} was written into the tree"
        );
    }
    assert!(!Path::new(&planted).exists() && !Path::new(&shots).exists());
    assert_eq!(fs::read(spec).unwrap(), before);
    // The tree is still the pinned one, and reading from it still works.
    let out = command().arg("info").current_dir(&work).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stdout));
    assert!(text(&run(&["new-lesson"]).stdout).contains("zipper"));
    let out = command()
        .args(["spec", "validate", spec])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
}

/// Stands in for Node: answers `--version`, and otherwise prints the five
/// variables the launcher must have removed and the script it was given.
#[cfg(unix)]
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn node_is_started_without_the_variables_that_load_other_code() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let stand_in = dir.path().join("node");
    fs::write(
        &stand_in,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo v24.0.0; exit 0; fi\necho \"${NODE_OPTIONS-unset} ${NODE_PATH-unset} ${NODE_COMPILE_CACHE-unset} ${NODE_V8_COVERAGE-unset} ${NODE_REDIRECT_WARNINGS-unset} kept=$KEPT script=$1\"\n",
    )
    .unwrap();
    fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755)).unwrap();
    let out = command()
        .args(["spec", "validate", "x.json"])
        .env("VISUALIZE_NODE", &stand_in)
        .env("NODE_OPTIONS", "--require /somewhere/else.cjs")
        .env("NODE_PATH", "/somewhere")
        .env("NODE_COMPILE_CACHE", "/somewhere/cache")
        .env("NODE_V8_COVERAGE", "/somewhere/coverage")
        .env("NODE_REDIRECT_WARNINGS", "/somewhere/warnings")
        .env("KEPT", "yes")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout).trim(),
        format!(
            "unset unset unset unset unset kept=yes script={}/scripts/spec.mjs",
            staged()
        )
    );
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&source, &target);
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&source).unwrap(), &target).unwrap();
        } else {
            fs::copy(&source, &target).unwrap();
        }
    }
}

/// A copy of the staged tree is accepted wherever it lies, stays unchanged by
/// a build, and is refused after any one change: a script edited, a file
/// added, a file of a package edited, a file turned into a link, a file gone.
#[cfg(unix)]
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn a_changed_tree_is_not_started() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("visualize");
    copy_tree(Path::new(&staged()), &home);
    let validate = |expect: bool, what: &str| {
        let out = command()
            .args(["spec", "validate"])
            .arg(home.join("examples/specs/gear-pair.spec.json"))
            .env("VISUALIZE_HOME", &home)
            .output()
            .unwrap();
        let err = text(&out.stderr);
        assert_eq!(out.status.success(), expect, "{what}: {err}");
        if !expect {
            assert!(
                err.contains("not the pinned Visualize 5.0.0"),
                "{what}: {err}"
            );
            assert!(out.stdout.is_empty(), "{what}: something ran");
        }
    };
    validate(true, "the copy");
    let page = dir.path().join("lesson.html");
    let out = command()
        .args(["spec", "build"])
        .arg(home.join("examples/specs/gear-pair.spec.json"))
        .arg("--strict-visual")
        .arg("--out")
        .arg(&page)
        .env("VISUALIZE_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    validate(true, "the copy after a build");

    let script = home.join("scripts/spec.mjs");
    let original = fs::read(&script).unwrap();
    fs::write(
        &script,
        [&original[..], b"\nconsole.log('CHANGED');\n"].concat(),
    )
    .unwrap();
    validate(false, "an edited script");
    fs::write(&script, &original).unwrap();
    validate(true, "the script put back");

    let added = home.join("scripts/lib/added.mjs");
    fs::write(&added, "").unwrap();
    validate(false, "an added file");
    fs::remove_file(&added).unwrap();

    let package = home.join("node_modules/three/package.json");
    let original = fs::read(&package).unwrap();
    fs::write(&package, [&original[..], b"\n"].concat()).unwrap();
    validate(false, "an edited package file");
    fs::write(&package, &original).unwrap();

    let moved = dir.path().join("kept.mjs");
    fs::rename(&script, &moved).unwrap();
    validate(false, "a missing script");
    std::os::unix::fs::symlink(&moved, &script).unwrap();
    validate(false, "a script that is a link to the same bytes");
    fs::remove_file(&script).unwrap();
    fs::rename(&moved, &script).unwrap();
    validate(true, "everything put back");
}
