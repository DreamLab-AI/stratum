//! Drive the built command against the tables it embeds. Nothing here needs
//! a network, and the command is run with an empty environment in an empty
//! directory.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::{Command, Output},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-uiux");

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run stratum-uiux")
}

fn run(args: &[&str]) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = run_in(dir.path(), args);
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

/// The JSON report of a search that must succeed.
fn found(args: &[&str]) -> Value {
    let mut all = vec!["search"];
    all.extend(args);
    all.push("--json");
    let out = run(&all);
    assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
    serde_json::from_str(&stdout(&out)).expect("JSON report")
}

fn refused(args: &[&str], message: &str) {
    let out = run(args);
    assert_eq!(out.status.code(), Some(2), "{args:?}");
    assert!(out.stdout.is_empty(), "{args:?} printed a result");
    assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
}

#[test]
fn the_carried_files_are_the_pinned_ones() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let source = fs::read_to_string(data.join("SOURCE")).expect("SOURCE");
    assert!(source.contains("commit   336a501bafa5d34c3d91f39b45d35636d410252b"));
    let mut listed = BTreeSet::new();
    for line in source.lines().filter(|line| line.starts_with("sha256  ")) {
        let mut parts = line.split_whitespace().skip(1);
        let (digest, file) = (parts.next().expect("digest"), parts.next().expect("file"));
        let bytes = fs::read(data.join(file)).expect(file);
        let actual: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(actual, digest, "{file} differs from the pinned file");
        listed.insert(file.to_owned());
    }
    let mut present = BTreeSet::new();
    for dir in ["", "stacks"] {
        for entry in fs::read_dir(data.join(dir)).expect("data") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "csv") {
                let name = path.file_name().expect("name").to_string_lossy();
                present.insert(Path::new(dir).join(&*name).to_string_lossy().into_owned());
            }
        }
    }
    assert_eq!(listed, present, "SOURCE and data/ name different files");
    // 33 tables that are searched, and the rules table of `design-system`.
    assert_eq!(listed.len(), 34);
    assert!(listed.contains("ui-reasoning.csv"));
    let licence = fs::read(data.join("LICENSE")).expect("LICENSE");
    let digest: String = Sha256::digest(&licence)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert!(
        source.contains(&digest),
        "LICENSE differs from the pinned file"
    );
}

#[test]
fn list_reports_the_row_counts_of_the_pinned_tables() {
    let out = run(&["list", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).expect("JSON");
    let rows = |kind: &str| -> Vec<(String, u64)> {
        report[kind]
            .as_array()
            .expect(kind)
            .iter()
            .map(|table| {
                (
                    table["name"].as_str().expect("name").to_owned(),
                    table["rows"].as_u64().expect("rows"),
                )
            })
            .collect()
    };
    let expected = [
        ("product", 194),
        ("style", 89),
        ("colour", 194),
        ("typography", 74),
        ("ux", 141),
        ("chart", 25),
        ("landing", 34),
        ("icons", 105),
        ("motion", 20),
        ("app", 32),
    ]
    .map(|(name, count)| (name.to_owned(), count));
    assert_eq!(rows("domains"), expected);
    let stacks = rows("stacks");
    assert_eq!(stacks.len(), 23);
    assert_eq!(stacks.iter().map(|stack| stack.1).sum::<u64>(), 1355);
    let style = &report["domains"][1]["statuses"];
    assert_eq!(style["active"], 51);
    assert_eq!(style["supplemental"], 29);
    assert_eq!(style["deprecated"], 9);
    let deprecated: u64 = report["stacks"]
        .as_array()
        .expect("stacks")
        .iter()
        .filter_map(|stack| stack["statuses"]["deprecated"].as_u64())
        .sum();
    assert_eq!(deprecated, 71);
    // Every table parses and the plain listing names each one.
    let plain = stdout(&run(&["list"]));
    for (name, _) in rows("domains").iter().chain(&stacks) {
        assert!(plain.contains(&format!("  {name} ")), "{name}");
    }
}

#[test]
fn each_kind_of_table_answers_a_plain_query() {
    let top = |args: &[&str], column: &str| -> String {
        found(args)["results"][0]["row"][column]
            .as_str()
            .unwrap_or_else(|| panic!("{args:?}: no {column}"))
            .to_owned()
    };
    assert_eq!(
        top(&["bento grid", "--domain", "style"], "Style ID"),
        "bento-box-grid"
    );
    assert_eq!(
        top(&["fintech banking", "--domain", "colour"], "Product Type"),
        "Fintech/Crypto"
    );
    assert_eq!(
        top(
            &["elegant luxury serif", "--domain", "typography"],
            "Font Pairing Name"
        ),
        "Luxury Serif"
    );
    assert_eq!(
        top(&["keyboard focus modal", "--domain", "ux"], "Issue"),
        "Focus States"
    );
    assert_eq!(
        top(&["trend over time", "--domain", "chart"], "Best Chart Type"),
        "Line Chart"
    );
    assert_eq!(
        top(&["law firm", "--domain", "product"], "Product Type"),
        "Legal Services"
    );
    assert_eq!(
        top(&["pricing comparison", "--domain", "landing"], "Pattern ID"),
        "pricing-page-cta"
    );
    assert_eq!(
        top(&["delete trash", "--domain", "icons"], "Category"),
        "Action"
    );
    assert_eq!(
        top(&["scroll reveal", "--domain", "motion"], "Category"),
        "Scroll Reveal"
    );
    assert_eq!(
        top(&["safe area insets", "--domain", "app"], "Category"),
        "Safe Areas"
    );
    assert_eq!(
        top(&["memo props", "--stack", "react"], "Guideline"),
        "Use React.memo wisely"
    );
    assert_eq!(
        top(&["data binding", "--stack", "wpf"], "Category"),
        "Data Binding"
    );
}

#[test]
fn ranking_is_ordered_bounded_and_repeatable() {
    let report = found(&["dashboard", "--domain", "product", "-n", "7"]);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 7);
    assert!(report["matched"].as_u64().expect("matched") >= 7);
    assert_eq!(report["rows_searched"], 194);
    let scores: Vec<f64> = results
        .iter()
        .map(|result| result["score"].as_f64().expect("score"))
        .collect();
    assert!(scores.windows(2).all(|pair| pair[0] >= pair[1]));
    assert!(scores.iter().all(|score| *score > 0.0));
    for (place, result) in results.iter().enumerate() {
        assert_eq!(result["rank"], place as u64 + 1);
    }
    // Default of three rows, and the same bytes on every run.
    let args = ["search", "glass blur", "--domain", "style"];
    let first = run(&args);
    assert_eq!(stdout(&first).matches(" (score ").count(), 3);
    for _ in 0..3 {
        assert_eq!(run(&args).stdout, first.stdout);
    }
    let json = ["search", "glass blur", "--domain", "style", "--json"];
    assert_eq!(run(&json).stdout, run(&json).stdout);
}

#[test]
fn only_active_rows_are_searched_unless_asked() {
    let usual = found(&["brutalism", "--domain", "style", "-n", "50"]);
    assert_eq!(usual["rows_searched"], 51);
    for result in usual["results"].as_array().expect("results") {
        assert_eq!(result["row"]["Status"], "active");
    }
    let every = found(&["brutalism", "--domain", "style", "-n", "50", "--any-status"]);
    assert_eq!(every["rows_searched"], 89);
    assert!(every["matched"].as_u64() > usual["matched"].as_u64());
    // One stack is deprecated throughout: say so instead of printing nothing.
    let out = run(&["search", "binding", "--stack", "uwp"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).contains("55 rows that are not active were left out"));
    let asked = found(&["binding", "--stack", "uwp", "--any-status"]);
    assert_eq!(asked["results"][0]["row"]["Status"], "deprecated");
}

#[test]
fn a_hex_value_finds_the_palettes_that_use_it() {
    let exact = found(&["#2563eb", "--domain", "colour", "-n", "50"]);
    let results = exact["results"].as_array().expect("results");
    assert!(!results.is_empty());
    assert_eq!(exact["matched"].as_u64(), Some(results.len() as u64));
    for result in results {
        assert!(result["score"].is_null());
        let row = result["row"].as_object().expect("row");
        assert!(row.values().any(|value| value == "#2563EB"), "{row:?}");
    }
    // Row order, the American spelling of the table and the short form.
    assert_eq!(results[0]["row"]["No"], "1");
    assert_eq!(
        found(&["#FFF", "--domain", "color", "-n", "1"])["table"],
        "colour"
    );
    refused(
        &["search", "#12", "--domain", "colour"],
        "three or six hexadecimal digits",
    );
    refused(
        &["search", "#zzzzzz", "--domain", "colour"],
        "three or six hexadecimal digits",
    );
    let none = run(&["search", "#123456", "--domain", "colour"]);
    assert_eq!(none.status.code(), Some(1));
}

#[test]
fn bad_requests_are_refused_with_a_reason() {
    refused(&["search", "modal", "--domain", "fonts"], "unknown domain");
    refused(&["search", "modal", "--domain", "fonts"], "typography");
    refused(&["search", "modal", "--stack", "cobol"], "unknown stack");
    refused(&["search", "modal"], "--domain NAME or --stack NAME");
    refused(
        &["search", "modal", "--domain", "ux", "--stack", "react"],
        "cannot be used with",
    );
    refused(&["search", "  ", "--domain", "ux"], "the query is empty");
    refused(&["search", "! ? a", "--domain", "ux"], "no searchable word");
    refused(
        &["search", "line\nbreak", "--domain", "ux"],
        "control character",
    );
    let long = "modal ".repeat(40);
    refused(
        &["search", &long, "--domain", "ux"],
        "longer than 200 characters",
    );
    refused(&["search", "modal", "--domain", "ux", "-n", "0"], "0");
    refused(&["search", "modal", "--domain", "ux", "-n", "51"], "51");
    refused(
        &["search", "modal", "--domain", "ux", "--design-system"],
        "--design-system",
    );
    refused(&["search", "modal", "--domain", "../ux"], "unknown domain");
}

#[test]
fn no_match_is_reported_and_is_not_an_error() {
    let out = run(&["search", "zzzz modal", "--domain", "chart"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let message = stderr(&out);
    assert!(
        message.contains("no row of domain chart matches"),
        "{message}"
    );
    assert!(
        message.contains("not in this table: zzzz, modal"),
        "{message}"
    );
    let json = run(&["search", "zzzz", "--domain", "chart", "--json"]);
    assert_eq!(json.status.code(), Some(1));
    let report: Value = serde_json::from_str(&stdout(&json)).expect("JSON");
    assert_eq!(report["matched"], 0);
    assert_eq!(report["unknown_terms"][0], "zzzz");
    assert!(report["results"].as_array().expect("results").is_empty());
}

/// `stratum-uiux ... | head -1`: the reader closes the pipe before the
/// command has written. That is not a failure and prints no complaint.
#[test]
fn a_closed_output_pipe_is_not_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["source"],
        &["search", "focus", "--domain", "ux", "-n", "50"],
        &["search", "focus", "--domain", "ux", "-n", "50", "--json"],
        &["search", "#2563EB", "--domain", "colour", "-n", "50"],
    ] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let out = Command::new(BIN)
            .env_clear()
            .current_dir(dir.path())
            .args(args)
            .stdout(writer)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{args:?}: {}", stderr(&out));
    }
    // With nothing found the status is still 1, and a closed error stream
    // is tolerated too.
    let (reader, writer) = std::io::pipe().expect("pipe");
    let (error_reader, error_writer) = std::io::pipe().expect("pipe");
    drop((reader, error_reader));
    let status = Command::new(BIN)
        .env_clear()
        .current_dir(dir.path())
        .args(["search", "zzzz", "--domain", "ux", "--json"])
        .stdout(writer)
        .stderr(error_writer)
        .status()
        .expect("run stratum-uiux");
    assert_eq!(status.code(), Some(1));
}

/// A real write failure, here a full device, is reported in one line and
/// the status is 2 whatever the search found.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    for args in [
        &["list"][..],
        &["search", "focus", "--domain", "ux"],
        &["search", "zzzz", "--domain", "ux", "--json"],
    ] {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full");
        let out = Command::new(BIN)
            .env_clear()
            .current_dir(dir.path())
            .args(args)
            .stdout(full)
            .output()
            .expect("run stratum-uiux");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let message = stderr(&out);
        let last = message.lines().last().expect("a message");
        assert!(
            last.starts_with("error: cannot write the output: "),
            "{args:?}: {message}"
        );
    }
}

#[test]
fn source_prints_the_pin_and_the_licence() {
    let out = run(&["source"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("https://github.com/nextlevelbuilder/ui-ux-pro-max-skill"));
    assert!(text.contains("336a501bafa5d34c3d91f39b45d35636d410252b"));
    assert!(text.contains("Copyright (c) 2024 Next Level Builder"));
    assert!(text.contains("Permission is hereby granted, free of charge"));
}
