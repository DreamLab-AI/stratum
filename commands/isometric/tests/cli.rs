//! Drive `stratum-isometric` as a program: its exit statuses, what it
//! prints, and that it writes nothing.
use std::{
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-isometric");

fn corpus(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(name)
        .into_os_string()
        .into_string()
        .expect("UTF-8 path")
}

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/diagrams/fossflow/examples")
}

/// Run in an empty directory with an empty environment and the given bytes
/// on standard input. Nothing may be written to the directory.
fn run(args: &[&str], input: &[u8]) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run stratum-isometric");
    let mut stdin = child.stdin.take().expect("standard input");
    let bytes = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&bytes);
    });
    let out = child.wait_with_output().expect("wait");
    writer.join().expect("writer");
    assert_eq!(
        fs::read_dir(dir.path()).expect("read dir").count(),
        0,
        "{args:?} wrote a file"
    );
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("UTF-8 errors")
}

#[test]
fn help_version_and_usage() {
    let help = run(&["--help"], b"");
    assert_eq!(help.status.code(), Some(0));
    assert!(stdout(&help).starts_with("Usage:\n  stratum-isometric check"));
    let version = run(&["--version"], b"");
    assert_eq!(
        stdout(&version),
        format!("stratum-isometric {}\n", env!("CARGO_PKG_VERSION"))
    );
    for wrong in [
        &[][..],
        &["draw"],
        &["check"],
        &["check", "--fix", "a.json"],
        &["icons", "aws"],
        &["check", "-", "-"],
    ] {
        let out = run(wrong, b"");
        assert_eq!(out.status.code(), Some(2), "{wrong:?}");
        assert!(stdout(&out).is_empty(), "{wrong:?}");
        assert!(stderr(&out).contains("Usage:"), "{wrong:?}");
    }
}

#[test]
fn icons_lists_the_37_ids_in_order() {
    let out = run(&["icons"], b"");
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    let ids: Vec<&str> = text.lines().collect();
    assert_eq!(ids.len(), 37);
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(ids, sorted);
    assert_eq!((ids[0], ids[36]), ("block", "vm"));
}

/// The first `text` block after the line `command` in a document.
fn printed_after(document: &str, command: &str) -> String {
    let after = document
        .split_once(&format!("\n{command}\n"))
        .unwrap_or_else(|| panic!("{command} is not a line of the document"))
        .1;
    let block = after
        .split_once("```text\n")
        .expect("a text block after the command")
        .1;
    block
        .split_once("```")
        .expect("the block ends")
        .0
        .to_owned()
}

#[test]
fn the_documented_command_prints_what_the_documents_show() {
    // Run as the guide and the README say: from the skill's directory.
    let command = "stratum-isometric check examples/bakery-compact.json examples/bakery-full.json";
    let skill = examples().join("..");
    let out = Command::new(BIN)
        .env_clear()
        .current_dir(&skill)
        .args(command.split_whitespace().skip(1))
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(0));
    let printed = stdout(&out);
    assert_eq!(
        printed,
        "examples/bakery-compact.json: accepted (compact form: 6 items, 1 view, 5 connectors)\n\
         examples/bakery-full.json: accepted (full form: 4 items, 1 view, 3 connectors)\n"
    );
    let guide = fs::read_to_string(skill.join("SKILL.md")).expect("SKILL.md");
    assert_eq!(printed_after(&guide, command), printed);
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .expect("README");
    assert_eq!(printed_after(&readme, command), printed);
}

#[test]
fn the_json_report_is_ascii_and_reads_back_the_same() {
    // A right-to-left override, a C1 control and a character outside the
    // Basic Multilingual Plane, in a key of the file and in its name.
    let odd = "\u{202e}\u{85}\u{1f950}";
    let name = format!("odd{odd}.json");
    let dir = tempfile::tempdir().expect("tempdir");
    let model = format!(
        "{{\"title\":\"T\",\"icons\":[],\"colors\":[],\"items\":[],\"views\":[],\"{odd}\":1}}"
    );
    fs::write(dir.path().join(&name), model).expect("write the file");
    let out = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .args(["check", "--json", &name])
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(0));
    let printed = stdout(&out);
    assert!(printed.is_ascii(), "{printed}");
    assert!(
        printed.contains("\"file\": \"odd\\u202e\\u0085\\ud83e\\udd50.json\""),
        "{printed}"
    );
    assert!(
        printed.contains("\"path\": \"\\u202e\\u0085\\ud83e\\udd50\""),
        "{printed}"
    );
    let report: serde_json::Value = serde_json::from_str(&printed).expect("JSON");
    let file = &report["files"][0];
    assert_eq!(file["file"], name.as_str());
    let paths: Vec<&str> = file["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .map(|w| w["path"].as_str().expect("path"))
        .collect();
    assert_eq!(paths, [odd, "views"]);

    // The text report of the same file, for comparison.
    let out = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .args(["check", &name])
        .output()
        .expect("run");
    let text = stdout(&out);
    assert!(text.is_ascii(), "{text}");
    assert!(text.starts_with("odd\\u{202e}\\u{85}\\u{1f950}.json: accepted"));
    assert!(text.contains("  warning unknown_key at \\u{202e}\\u{85}\\u{1f950}: "));
}

#[test]
fn a_named_pipe_is_refused_without_waiting_for_a_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pipe = dir.path().join("pipe.json");
    let made = Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    let mut child = Command::new(BIN)
        .env_clear()
        .args(["check", pipe.to_str().expect("path")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run");
    // Nobody writes to the pipe: a command that opened it would never end.
    let started = std::time::Instant::now();
    while child.try_wait().expect("wait").is_none() {
        if started.elapsed() > std::time::Duration::from_secs(20) {
            child.kill().expect("stop the command");
            panic!("the command waited on a named pipe");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("output");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).ends_with(": not a regular file\n"));
}

#[test]
fn an_output_that_cannot_be_written_is_not_a_success() {
    let file = corpus("compact-ok-plain.json");
    for args in [
        &["--help"][..],
        &["--version"],
        &["icons"],
        &["check", &file],
        &["check", "--json", &file],
    ] {
        // A device that refuses every byte.
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full");
        let out = Command::new(BIN)
            .env_clear()
            .args(args)
            .stdin(Stdio::null())
            .stdout(full)
            .stderr(Stdio::piped())
            .output()
            .expect("run");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            stderr(&out).starts_with("stratum-isometric: cannot write to standard output: "),
            "{args:?}: {}",
            stderr(&out)
        );
        // A reader that left before the command began.
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let out = Command::new(BIN)
            .env_clear()
            .args(args)
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .expect("run");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(
            stderr(&out),
            "stratum-isometric: cannot write to standard output: broken pipe\n",
            "{args:?}"
        );
    }
}

#[test]
fn a_complaint_that_cannot_be_written_changes_no_exit_status() {
    let file = corpus("compact-ok-plain.json");
    // A device that refuses every byte, and a pipe that nobody reads.
    let full = || {
        let device = fs::OpenOptions::new().write(true).open("/dev/full");
        Stdio::from(device.expect("/dev/full"))
    };
    let unread = || Stdio::from(std::io::pipe().expect("pipe").1);
    for stderr in [&full as &dyn Fn() -> Stdio, &unread] {
        let status = |args: &[&str], out: Stdio| {
            let mut command = Command::new(BIN);
            command.env_clear().args(args).stdin(Stdio::null());
            let child = command.stdout(out).stderr(stderr()).spawn().expect("run");
            let out = child.wait_with_output().expect("output");
            (out.status.code(), stdout(&out))
        };
        assert_eq!(status(&["draw"], Stdio::piped()), (Some(2), String::new()));
        let (code, text) = status(&["check", "/none.json", &file], Stdio::piped());
        assert_eq!(code, Some(2));
        assert!(text.contains(": accepted ("), "{text}");
        assert_eq!(status(&["check", &file], full()).0, Some(2));
    }
}

#[test]
fn a_reader_that_has_gone_away_is_not_a_success() {
    // The command waits for its input; the reader of its output leaves
    // before the input arrives, so the report has nowhere to go.
    let mut child = Command::new(BIN)
        .env_clear()
        .args(["check", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run");
    drop(child.stdout.take());
    let model = fs::read(corpus("compact-ok-plain.json")).expect("corpus file");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&model)
        .expect("write the model");
    let out = child.wait_with_output().expect("output");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-isometric: cannot write to standard output: broken pipe\n"
    );
}

#[test]
fn a_rejected_file_exits_1_and_says_where() {
    let file = corpus("full-bad-several.json");
    let out = run(&["check", &file], b"");
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    let mut lines = text.lines();
    assert_eq!(
        lines
            .next()
            .map(|l| l.rsplit_once(": ").expect("a verdict").1),
        Some("rejected (6 errors)")
    );
    let rest: Vec<&str> = lines.collect();
    assert_eq!(
        rest,
        [
            "  error INVALID_MODEL_TO_ICON_REF at items.1.icon: no icon with the id \"server\" is in `icons`",
            "  error INVALID_CONNECTOR_COLOR_REF at views.0.connectors.0.color: no colour with the id \"blue\" is in `colors`",
            "  error CONNECTOR_TOO_FEW_ANCHORS at views.0.connectors.1.anchors: 1 anchors, and a connector needs a first and a last",
            "  error INVALID_ANCHOR_TO_VIEW_ITEM_REF at views.0.connectors.1.anchors.0.ref.item: no item with the id \"ghost2\" is placed in this view",
            "  error INVALID_RECTANGLE_COLOR_REF at views.0.rectangles.0.color: no colour with the id \"navy\" is in `colors`",
            "  error INVALID_VIEW_ITEM_TO_MODEL_ITEM_REF at views.0.items.4.id: no item with the id \"ghost\" is in the top-level `items`",
        ]
    );
}

#[test]
fn a_wrong_type_stops_the_reference_checks() {
    // One item names an icon that is not there and another has a number
    // for a name: the library reports the type and not the reference.
    let out = run(
        &["check", &corpus("full-bad-icon-ref-and-wrong-type.json")],
        b"",
    );
    let text = stdout(&out);
    assert!(text.contains("error invalid_type at items.0.name: expected string, found number"));
    assert!(!text.contains("INVALID_MODEL_TO_ICON_REF"));
    // A name that is only too long does not stop them.
    let out = run(
        &["check", &corpus("full-bad-icon-ref-and-long-name.json")],
        b"",
    );
    let text = stdout(&out);
    assert!(text.contains("error too_big at items.0.name: 101 UTF-16 code units"));
    assert!(text.contains("INVALID_MODEL_TO_ICON_REF"));
}

#[test]
fn warnings_do_not_fail_unless_denied() {
    let file = corpus("full-ok-flat-shape.json");
    let out = run(&["check", &file], b"");
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(text.contains("accepted (full form: 2 items, 0 views, 0 connectors, 6 warnings)"));
    assert!(text.contains("  warning unknown_key at connectors: "));
    assert!(text.contains("  warning unknown_key at items.0.position: "));
    assert!(text.contains("  warning no_view at views: no view: the editor opens an empty canvas"));
    let denied = run(&["check", "--deny-warnings", &file], b"");
    assert_eq!(denied.status.code(), Some(1));
    assert_eq!(stdout(&denied), text);

    for (name, code) in [
        ("full-ok-duplicate-ids.json", "duplicate_id"),
        ("full-ok-shared-tile.json", "shared_tile"),
        ("full-ok-unplaced-item.json", "unplaced_item"),
        ("compact-ok-unknown-icon.json", "unknown_icon"),
        ("compact-ok-version-other.json", "compact_version"),
        ("compact-ok-placed-twice.json", "duplicate_id"),
        ("compact-ok-shared-tile.json", "shared_tile"),
        ("compact-ok-unplaced-item.json", "unplaced_item"),
        ("compact-ok-extra-values.json", "unknown_key"),
    ] {
        let out = run(&["check", &corpus(name)], b"");
        assert_eq!(out.status.code(), Some(0), "{name}");
        assert!(
            stdout(&out).contains(&format!("  warning {code} at ")),
            "{name}"
        );
    }
    for name in [
        "full-ok-everything.json",
        "compact-ok-plain.json",
        "compact-ok-prefixed-icon.json",
    ] {
        let out = run(&["check", "--deny-warnings", &corpus(name)], b"");
        assert_eq!(out.status.code(), Some(0), "{name}: {}", stdout(&out));
    }
}

#[test]
fn standard_input_and_json() {
    let bytes = fs::read(examples().join("bakery-compact.json")).expect("example");
    let out = run(&["check", "--json", "-"], &bytes);
    assert_eq!(out.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let file = &report["files"][0];
    assert_eq!(file["file"], "-");
    assert_eq!(file["form"], "compact");
    assert_eq!(file["accepted"], true);
    assert_eq!(
        (
            file["items"].as_u64(),
            file["views"].as_u64(),
            file["connectors"].as_u64()
        ),
        (Some(6), Some(1), Some(5))
    );

    let out = run(&["check", "--json", "-"], b"{\"title\": ");
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(report["files"][0]["form"], serde_json::Value::Null);
    assert_eq!(report["files"][0]["errors"][0]["code"], "not_json");
}

#[test]
fn a_file_that_cannot_be_read_exits_2_and_the_others_are_still_checked() {
    let good = corpus("compact-ok-plain.json");
    let out = run(&["check", "no-such-file.json", &good], b"");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-isometric: no-such-file.json: cannot open: entity not found\n"
    );
    assert!(stdout(&out).contains("accepted (compact form: 4 items, 1 view, 3 connectors)"));
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let out = run(&["check", dir.to_str().expect("path")], b"");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).ends_with(": not a regular file\n"));
}

#[test]
fn nothing_from_a_file_reaches_the_terminal_unescaped() {
    // An id with an escape character, a right-to-left override and a line
    // break; a file name with a line break.
    let model = "{\"title\":\"T\",\"icons\":[],\"colors\":[],\"items\":[{\"id\":\"a\",\"name\":\"A\",\"icon\":\"x\\u001b[31m\\u202e\\ny\"}],\"views\":[]}";
    let out = run(&["check", "-"], model.as_bytes());
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(text.contains("\"x\\u{1b}[31m\\u{202e}\\u{a}y\""), "{text}");
    assert!(text.is_ascii());
    // The verdict, the error and a warning that there is no view.
    assert_eq!(text.lines().count(), 3);

    let out = run(&["check", "odd\nname\u{202e}.json"], b"");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-isometric: odd\\u{a}name\\u{202e}.json: cannot open: entity not found\n"
    );
}

#[test]
fn lengths_are_counted_as_the_editor_counts_them() {
    // Fifty pastries are fifty characters and a hundred UTF-16 code units.
    let ok = run(&["check", &corpus("full-ok-name-50-astral.json")], b"");
    assert_eq!(ok.status.code(), Some(0));
    let bad = run(&["check", &corpus("full-bad-name-51-astral.json")], b"");
    assert_eq!(bad.status.code(), Some(1));
    assert!(stdout(&bad).contains(
        "error too_big at items.0.name: 102 UTF-16 code units, and at most 100 are allowed"
    ));
}

#[test]
fn the_readme_commands_run_as_printed() {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md"))
        .expect("README");
    let skill_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/diagrams/fossflow");
    let mut ran = 0;
    for text in [
        readme,
        fs::read_to_string(skill_dir.join("SKILL.md")).expect("SKILL.md"),
        fs::read_to_string(skill_dir.join("references/checking.md")).expect("checking.md"),
    ] {
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("stratum-isometric ") else {
                continue;
            };
            if rest.contains('<') || rest.contains("my-") {
                continue;
            }
            let args: Vec<&str> = rest.split_whitespace().collect();
            let out = Command::new(BIN)
                .env_clear()
                .current_dir(&skill_dir)
                .args(&args)
                .output()
                .expect("run");
            assert_eq!(
                out.status.code(),
                Some(0),
                "{line}: {}",
                String::from_utf8_lossy(&out.stdout)
            );
            ran += 1;
        }
    }
    assert!(ran >= 4, "{ran} command lines found");
}
