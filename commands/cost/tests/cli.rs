//! Drive `stratum-cost` as a program: what it prints, its exit statuses,
//! what it refuses, and that it writes nothing.
use std::{
    ffi::{OsStr, OsString},
    fs,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_stratum-cost");

/// A direction override, a C1 control and a character outside the Basic
/// Multilingual Plane.
const ODD: &str = "\u{202e}\u{85}\u{1f950}";
const ODD_TEXT: &str = "\\u{202e}\\u{85}\\u{1f950}";
const ODD_JSON: &str = "\\u202e\\u0085\\ud83e\\udd50";

fn skill() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/engineering/cost-estimation")
}

fn golden(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Run in `dir` with an empty environment and nothing on standard input.
fn run_in<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Output {
    Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run stratum-cost")
}

/// Run from the skill's directory, as its guide does.
fn run(args: &[&str]) -> Output {
    run_in(&skill(), args)
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("UTF-8 output")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("UTF-8 errors")
}

fn printable(text: &str) -> bool {
    text.bytes()
        .all(|b| b == b'\n' || (b' '..=b'~').contains(&b))
}

/// A scratch directory holding `card.json` with the given bytes.
fn with_card(bytes: &[u8]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("card.json"), bytes).expect("write card");
    dir
}

/// The card is refused: status 2, nothing on standard output, and a
/// printable reason that holds `expect`.
fn refused(bytes: &[u8], expect: &str) {
    let dir = with_card(bytes);
    let out = run_in(dir.path(), &["card.json", "quote", "a", "1"]);
    let said = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    assert!(said.starts_with("stratum-cost: card.json: "), "{said}");
    assert!(said.contains(expect), "{said}");
    assert!(printable(&said), "{said:?}");
    assert!(said.len() < 2_500, "{}", said.len());
}

const SMALL: &str = r#"{"revision":"r","base_sats":5,"hold_buffer_bps":2500,"tiers":{"a":{"unit":"call","multiplier":3}},"conversion":{"unit":"credit","units":7,"sats":3}}"#;

#[test]
fn golden_reports() {
    let cases: [(&[&str], i32, &str); 8] = [
        (
            &[
                "examples/card.json",
                "batch",
                "examples/job.json",
                "--budget-sats",
                "23000",
            ],
            0,
            "batch.txt",
        ),
        (
            &[
                "--json",
                "examples/card.json",
                "batch",
                "examples/job.json",
                "--budget-sats",
                "23000",
            ],
            0,
            "batch.json",
        ),
        (
            &[
                "examples/card.json",
                "quote",
                "render",
                "20",
                "--actual",
                "26",
                "--budget-sats",
                "24000",
            ],
            1,
            "quote-over.txt",
        ),
        (
            &[
                "examples/card.json",
                "quote",
                "render",
                "20",
                "--actual",
                "26",
                "--budget-sats",
                "24000",
                "--json",
            ],
            1,
            "quote-over.json",
        ),
        (
            &["examples/card.json", "units-for", "101"],
            0,
            "units-for.txt",
        ),
        (
            &["examples/card.json", "sats-for", "152", "--json"],
            0,
            "sats-for.json",
        ),
        (
            &["examples/card-plain.json", "quote", "review", "40"],
            0,
            "plain.txt",
        ),
        (
            &[
                "examples/card-plain.json",
                "--json",
                "quote",
                "summary",
                "3",
                "--budget-sats",
                "36",
            ],
            0,
            "plain.json",
        ),
    ];
    for (args, status, file) in cases {
        let out = run(args);
        assert_eq!(
            out.status.code(),
            Some(status),
            "{args:?}: {}",
            stderr(&out)
        );
        assert_eq!(stdout(&out), golden(file), "{args:?}");
        assert!(printable(&stdout(&out)));
        assert_eq!(
            stderr(&out),
            if status == 1 {
                "stratum-cost: the proposed hold or the metered cost exceeds the budget\n"
            } else {
                ""
            }
        );
    }
}

/// The `sh` blocks of a Markdown file whose lines all start the command,
/// each with the `text` block that follows it.
fn documented(markdown: &str) -> Vec<(Vec<String>, String)> {
    let mut found = Vec::new();
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in markdown.lines() {
        match &mut open {
            None => {
                if let Some(kind) = line.strip_prefix("```") {
                    open = Some((kind.to_owned(), String::new()));
                }
            }
            Some((_, body)) => {
                if line == "```" {
                    blocks.extend(open.take());
                } else {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }
    for pair in blocks.windows(2) {
        let (kind, commands) = &pair[0];
        let (next, printed) = &pair[1];
        if kind == "sh" && commands.lines().all(|l| l.starts_with("stratum-cost ")) {
            assert_eq!(next, "text", "no output shown after:\n{commands}");
            found.push((
                commands.lines().map(str::to_owned).collect(),
                printed.clone(),
            ));
        }
    }
    found
}

/// Every command line that the guide and the README print is run as it is
/// printed, from the skill's directory, and prints what they show.
#[test]
fn the_documented_examples_run_as_printed() {
    let readme = Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
    for (file, blocks) in [(skill().join("SKILL.md"), 2), (readme, 1)] {
        let text = fs::read_to_string(&file).expect("read");
        let examples = documented(&text);
        assert_eq!(examples.len(), blocks, "{}", file.display());
        for (commands, printed) in examples {
            let mut shown = String::new();
            for command in &commands {
                let args: Vec<&str> = command.split(' ').skip(1).collect();
                let out = run(&args);
                assert!(matches!(out.status.code(), Some(0 | 1)), "{command}");
                shown.push_str(&stdout(&out));
            }
            assert_eq!(shown, printed, "{}: {commands:?}", file.display());
        }
    }
}

#[test]
fn help_version_and_a_wrong_command_line() {
    let help = run(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(stdout(&help).starts_with("Estimate a job's cost from a local rate card."));
    assert!(stdout(&help).contains("Exit status: 0 a report was printed; 1 "));
    let version = run(&["--version"]);
    assert_eq!(
        stdout(&version),
        format!("stratum-cost {}\n", env!("CARGO_PKG_VERSION"))
    );
    let wrong: [&[&str]; 12] = [
        &[],
        &["examples/card.json"],
        &["examples/card.json", "pay", "1"],
        &["examples/card.json", "quote", "render"],
        &["examples/card.json", "quote", "render", "-1"],
        &["examples/card.json", "quote", "render", "1.5"],
        &[
            "examples/card.json",
            "quote",
            "render",
            "18446744073709551616",
        ],
        &["examples/card.json", "quote", "render", "1", "--actual"],
        &[
            "examples/card.json",
            "quote",
            "render",
            "1",
            "--budget-sats",
            "x",
        ],
        &["examples/card.json", "units-for", "1", "2"],
        &["examples/card.json", "batch"],
        &["examples/card.json", "quote", "render", "1", "--pay"],
    ];
    for args in wrong {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn what_the_command_line_quotes_is_escaped() {
    let out = run(&["examples/card.json", ODD]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains(ODD_TEXT), "{}", stderr(&out));
    assert!(printable(&stderr(&out)));
    let out = run(&["examples/card.json", "quote", ODD, "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        format!("stratum-cost: the card has no tier named {ODD_TEXT}\n")
    );
    let out = run(&[ODD, "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        format!("stratum-cost: {ODD_TEXT}: cannot open: entity not found\n")
    );
    // An argument that is not UTF-8, where text is wanted and as a file.
    let raw = OsString::from(OsStr::from_bytes(b"\xff\xfe"));
    let args = [
        OsString::from("examples/card.json"),
        "quote".into(),
        raw.clone(),
        "1".into(),
    ];
    let out = run_in(&skill(), &args);
    assert_eq!(out.status.code(), Some(2));
    assert!(printable(&stderr(&out)));
    let args = [raw, "quote".into(), "a".into(), "1".into()];
    let out = run_in(&skill(), &args);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: \\u{fffd}\\u{fffd}: cannot open: entity not found\n"
    );
}

#[test]
fn a_card_under_a_name_that_is_not_utf8_is_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let name = OsString::from(OsStr::from_bytes(b"card-\xff.json"));
    fs::write(dir.path().join(&name), SMALL).expect("write card");
    let args = [name, "units-for".into(), "4".into()];
    let out = run_in(dir.path(), &args);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).ends_with("4 sats are covered by 10 credit (rounded up)\n"));
}

#[test]
fn odd_characters_in_a_card_are_escaped_in_both_reports() {
    let card = SMALL
        .replace("\"r\"", &format!("\"r{ODD}\""))
        .replace("\"a\"", &format!("\"a{ODD}\""))
        .replace("\"call\"", &format!("\"call{ODD}\\u0007\""))
        .replace("\"credit\"", &format!("\"credit{ODD}\""));
    let dir = with_card(card.as_bytes());
    let tier = format!("a{ODD}");
    let out = run_in(
        dir.path(),
        &["card.json", "quote", &tier, "2", "--actual", "1"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(printable(&text), "{text:?}");
    assert!(text.contains(&format!("card revision: r{ODD_TEXT}\n")));
    assert!(text.contains(&format!(
        "line 1: a{ODD_TEXT}, 2 call{ODD_TEXT}\\u{{7}} at 15 sats = 30 sats estimated; 1 metered = 15 sats\n"
    )));
    assert!(text.contains(&format!("hold in credit{ODD_TEXT}: 89 (rounded up)\n")));

    let out = run_in(dir.path(), &["card.json", "--json", "quote", &tier, "2"]);
    let json = stdout(&out);
    assert!(printable(&json), "{json:?}");
    assert!(json.contains(&format!("\"revision\": \"r{ODD_JSON}\"")));
    assert!(json.contains(&format!("\"unit\": \"call{ODD_JSON}\\u0007\"")));
    let read: Value = serde_json::from_str(&json).expect("JSON");
    assert_eq!(read["revision"], format!("r{ODD}"));
    assert_eq!(read["result"]["lines"][0]["tier"], tier);
    assert_eq!(
        read["result"]["lines"][0]["unit"],
        format!("call{ODD}\u{7}")
    );
    assert_eq!(read["result"]["conversion_unit"], format!("credit{ODD}"));
    assert_eq!(read["result"]["hold_units"], 89);

    let out = run_in(dir.path(), &["card.json", "--json", "sats-for", "88"]);
    assert!(printable(&stdout(&out)));
    let read: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(read["result"]["unit"], format!("credit{ODD}"));
    assert_eq!(read["result"]["sats"], 37);
}

#[test]
fn malformed_cards_are_refused_with_a_reason() {
    refused(b"", "not a rate card: EOF while parsing");
    refused(
        &SMALL.as_bytes()[..SMALL.len() / 2],
        "not a rate card: EOF while parsing",
    );
    refused(b"\0\0\0\0", "not a rate card: expected value");
    refused(
        SMALL.replace("\"r\"", "\"r\0\"").as_bytes(),
        "control character",
    );
    refused(b"\xff\xfe{}", "not a rate card: expected value");
    refused(
        SMALL.replace("\"r\"", "\"\\ud800\"").as_bytes(),
        "not a rate card",
    );
    refused(
        format!("\u{feff}{SMALL}").as_bytes(),
        "not a rate card: expected value",
    );
    refused(format!("{SMALL}{SMALL}").as_bytes(), "trailing characters");
    refused(b"[]", "expected an object");
    refused(b"null", "expected an object");
    refused(
        SMALL
            .replace("\"base_sats\":5", "\"base_sats\":-5")
            .as_bytes(),
        "invalid value",
    );
    refused(
        SMALL
            .replace("\"base_sats\":5", "\"base_sats\":5.5")
            .as_bytes(),
        "invalid type",
    );
    refused(
        SMALL
            .replace("\"base_sats\":5", "\"base_sats\":1e999")
            .as_bytes(),
        "out of range",
    );
    refused(
        SMALL
            .replace("\"base_sats\":5", "\"base_sats\":99999999999999999999")
            .as_bytes(),
        "invalid type",
    );
    refused(
        SMALL
            .replace("\"base_sats\":5", "\"base_sats\":0")
            .as_bytes(),
        "base_sats is zero",
    );
    refused(
        SMALL.replace("\"conversion\"", "\"rate\"").as_bytes(),
        "unknown field `rate`, expected one of `revision`, `base_sats`, `hold_buffer_bps`, `tiers`, `conversion`",
    );
    refused(
        SMALL
            .replace("\"units\":7", "\"units\":7,\"fee_bps\":1")
            .as_bytes(),
        "unknown field `fee_bps`, expected one of `unit`, `units`, `sats`",
    );
    refused(
        SMALL
            .replace("\"a\":{", "\"a\":{\"unit\":\"x\",\"multiplier\":9},\"a\":{")
            .as_bytes(),
        "a tier is named twice",
    );
    refused(
        SMALL.replace("\"units\":7", "\"units\":0").as_bytes(),
        "the conversion's rate has a zero",
    );
    // Nesting far deeper than any card, where a value and where a key's
    // value is expected.
    let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    refused(deep.as_bytes(), "not a rate card");
    refused(
        SMALL
            .replace("\"tiers\":", &format!("\"tiers\":{deep},\"x\":"))
            .as_bytes(),
        "not a rate card",
    );
    let braces = "{\"tiers\":".repeat(50_000);
    refused(braces.as_bytes(), "not a rate card");
    // What a reason quotes from the card is escaped and cut short.
    let key = format!("{ODD}{}", "k".repeat(5_000));
    let said = SMALL.replace("\"conversion\"", &format!("\"{key}\""));
    refused(said.as_bytes(), &format!("unknown field `{ODD_TEXT}kkk"));
}

#[test]
fn only_a_regular_file_within_the_limit_is_read() {
    let dir = with_card(SMALL.as_bytes());
    let here = dir.path();
    // Exactly at the limit, padded with spaces, and one byte over it.
    let mut padded = SMALL.as_bytes().to_vec();
    padded.resize(1 << 20, b' ');
    fs::write(here.join("limit.json"), &padded).expect("write");
    let out = run_in(here, &["limit.json", "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    padded.push(b' ');
    fs::write(here.join("over.json"), &padded).expect("write");
    let out = run_in(here, &["over.json", "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: over.json: larger than 1048576 bytes\n"
    );
    let out = run_in(here, &["card.json", "batch", "over.json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: over.json: larger than 1048576 bytes\n"
    );

    fs::create_dir(here.join("folder")).expect("mkdir");
    let out = run_in(here, &["folder", "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(stderr(&out), "stratum-cost: folder: not a regular file\n");

    // A named pipe with no writer would hold a command that opened it.
    let made = Command::new("mkfifo").arg(here.join("pipe")).status();
    if made.is_ok_and(|s| s.success()) {
        for args in [
            ["pipe", "quote", "a", "1"],
            ["card.json", "batch", "pipe", "--json"],
        ] {
            let out = run_in(here, &args);
            assert_eq!(out.status.code(), Some(2));
            assert_eq!(stderr(&out), "stratum-cost: pipe: not a regular file\n");
        }
    }
    let out = run_in(here, &["/dev/zero", "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: /dev/zero: not a regular file\n"
    );

    // `-` is a file name like any other: standard input is never read.
    let out = run_in(here, &["-", "quote", "a", "1"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: -: cannot open: entity not found\n"
    );
    let out = run_in(here, &["card.json", "batch", "-"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: -: cannot open: entity not found\n"
    );
}

#[test]
fn malformed_jobs_are_refused_with_a_reason() {
    let dir = with_card(SMALL.as_bytes());
    let here = dir.path();
    let cases: [(&str, &str); 10] = [
        ("", "job.json: not a job: EOF while parsing"),
        ("[]", "the job has no line"),
        (
            "{}",
            "job.json: not a job: invalid type: map, expected a sequence",
        ),
        (
            r#"[{"tier":"a","units":1,"note":"x"}]"#,
            "unknown field `note`, expected one of `tier`, `units`, `actual`",
        ),
        (r#"[{"tier":"a"}]"#, "missing field `units`"),
        (
            r#"[{"tier":"a","units":-1}]"#,
            "job.json: not a job: invalid value",
        ),
        (r#"[["a",1,null]]"#, "expected an object"),
        (
            r#"[{"tier":"b","units":1}]"#,
            "the card has no tier named b",
        ),
        (
            r#"[{"tier":"a","units":1,"actual":1},{"tier":"a","units":1}]"#,
            "give metered units for every line of the job or for none",
        ),
        (
            r#"[{"tier":"a","units":1229782938247303442}]"#,
            "a line's cost does not fit in 64 bits",
        ),
    ];
    for (job, expect) in cases {
        fs::write(here.join("job.json"), job).expect("write job");
        let out = run_in(here, &["card.json", "batch", "job.json"]);
        assert_eq!(out.status.code(), Some(2), "{job}");
        assert!(out.stdout.is_empty(), "{job}");
        assert!(stderr(&out).contains(expect), "{job}: {}", stderr(&out));
        assert!(printable(&stderr(&out)));
    }
}

#[test]
fn amounts_that_do_not_fit_are_refused_and_nothing_is_printed() {
    let dir = with_card(SMALL.as_bytes());
    let here = dir.path();
    // A unit is 15 sats, the buffer a quarter and 7 credit are 3 sats.
    for (args, expect) in [
        (
            vec!["card.json", "quote", "a", "18446744073709551615"],
            "a line's cost does not fit in 64 bits",
        ),
        (
            vec!["card.json", "quote", "a", "1229782938247303441"],
            "the hold does not fit in 64 bits",
        ),
        (
            vec!["card.json", "quote", "a", "983826350597842752"],
            "the hold in the card's second unit does not fit in 64 bits",
        ),
        (
            vec!["card.json", "units-for", "7905747460161236407"],
            "an amount does not fit in 64 bits",
        ),
    ] {
        let out = run_in(here, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert_eq!(
            stderr(&out),
            format!("stratum-cost: {expect}\n"),
            "{args:?}"
        );
    }
    let out = run_in(here, &["card.json", "units-for", "7905747460161236406"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).contains("are covered by 18446744073709551614 credit"));
    let out = run_in(here, &["card.json", "sats-for", "18446744073709551615"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout(&out).contains("are worth 7905747460161236406 sats"));
    // Without the second unit, the largest hold that fits is printed whole.
    let plain = SMALL.replace(r#","conversion":{"unit":"credit","units":7,"sats":3}"#, "");
    fs::write(here.join("plain.json"), plain).expect("write card");
    let out = run_in(
        here,
        &["plain.json", "--json", "quote", "a", "983826350597842752"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let read: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(
        read["result"]["estimated_sats"],
        14_757_395_258_967_641_280u64
    );
    assert_eq!(read["result"]["hold_sats"], 18_446_744_073_709_551_600u64);
    assert_eq!(read["result"]["hold_units"], Value::Null);
    assert_eq!(read["result"]["conversion_unit"], Value::Null);
}

#[test]
fn the_budget_is_met_at_equality_and_judges_hold_and_metered_cost() {
    let dir = with_card(SMALL.as_bytes());
    let here = dir.path();
    // 4 units at 15 sats: estimate 60, hold 75.
    for (args, status) in [
        (
            vec!["card.json", "quote", "a", "4", "--budget-sats", "75"],
            0,
        ),
        (
            vec!["card.json", "quote", "a", "4", "--budget-sats", "74"],
            1,
        ),
        (
            vec![
                "card.json",
                "quote",
                "a",
                "4",
                "--actual",
                "5",
                "--budget-sats",
                "75",
            ],
            0,
        ),
        (
            vec![
                "card.json",
                "quote",
                "a",
                "4",
                "--actual",
                "6",
                "--budget-sats",
                "89",
            ],
            1,
        ),
        (
            vec![
                "card.json",
                "quote",
                "a",
                "4",
                "--actual",
                "6",
                "--budget-sats",
                "90",
            ],
            0,
        ),
        (vec!["card.json", "quote", "a", "4", "--actual", "600"], 0),
        (
            vec!["card.json", "quote", "a", "0", "--budget-sats", "0"],
            0,
        ),
    ] {
        let out = run_in(here, &args);
        assert_eq!(out.status.code(), Some(status), "{args:?}");
        assert!(stdout(&out).starts_with("Estimate only: nothing is paid, held or metered.\n"));
    }
}

#[test]
fn a_report_that_cannot_be_written_is_a_failure() {
    let full = fs::OpenOptions::new().write(true).open("/dev/full");
    let Ok(full) = full else { return };
    let out = Command::new(BIN)
        .env_clear()
        .current_dir(skill())
        .args(["examples/card.json", "units-for", "1"])
        .stdin(Stdio::null())
        .stdout(full)
        .output()
        .expect("run stratum-cost");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        stderr(&out),
        "stratum-cost: cannot write to standard output: no storage space\n"
    );
}

/// A standard error that cannot be written to does not change the exit
/// status: a refusal is still 2, an exceeded budget still 1 with its
/// report, and a wrong command line still 2.
#[test]
fn a_full_standard_error_keeps_the_exit_status() {
    if fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .is_err()
    {
        return;
    }
    let cases: [(&[&str], i32, bool); 4] = [
        (&["examples/card.json", "quote", "missing", "1"], 2, false),
        (&["examples/missing.json", "quote", "render", "1"], 2, false),
        (&["examples/card.json", "pay"], 2, false),
        (
            &[
                "examples/card.json",
                "quote",
                "render",
                "20",
                "--actual",
                "26",
                "--budget-sats",
                "24000",
            ],
            1,
            true,
        ),
    ];
    for (args, status, printed) in cases {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("open /dev/full");
        let out = Command::new(BIN)
            .env_clear()
            .current_dir(skill())
            .args(args)
            .stdin(Stdio::null())
            .stderr(full)
            .output()
            .expect("run stratum-cost");
        assert_eq!(out.status.code(), Some(status), "{args:?}");
        assert_eq!(!out.stdout.is_empty(), printed, "{args:?}");
        if printed {
            assert_eq!(stdout(&out), golden("quote-over.txt"));
        }
    }
}

#[test]
fn nothing_is_written_and_the_inputs_are_left_as_they_were() {
    let dir = with_card(SMALL.as_bytes());
    let here = dir.path();
    fs::write(
        here.join("job.json"),
        r#"[{"tier":"a","units":2,"actual":3}]"#,
    )
    .expect("write job");
    for args in [
        vec!["card.json", "batch", "job.json", "--budget-sats", "1"],
        vec!["card.json", "--json", "batch", "job.json"],
        vec!["card.json", "units-for", "9"],
        vec!["card.json", "sats-for", "9"],
        vec!["card.json", "quote", "missing", "1"],
    ] {
        run_in(here, &args);
    }
    let mut names: Vec<_> = fs::read_dir(here)
        .expect("read dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["card.json", "job.json"]);
    assert_eq!(
        fs::read(here.join("card.json")).expect("read"),
        SMALL.as_bytes()
    );
}

/// The digest printed is that of the card file's bytes; the value here is
/// what `sha256sum examples/card.json` prints.
#[test]
fn the_card_digest_is_that_of_the_file() {
    let out = run(&["--json", "examples/card.json", "units-for", "0"]);
    let read: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    assert_eq!(
        read["card_sha256"],
        "bc22bfca625f64ac1f67c7503ab4d377d5bb38ee14c1942fc2e9f0a26d20c49f"
    );
    assert_eq!(read["estimate_only"], true);
    assert_eq!(read["revision"], "made-up-example-1");
    assert_eq!(read["result"]["units"], 0);
}
