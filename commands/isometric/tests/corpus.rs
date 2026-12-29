//! Hold the command to the library whose rules it restates.
//!
//! `corpus/` is 166 made-up files, in the two forms, right and wrong in
//! one way each. `golden/upstream.tsv` is what the FossFLOW library itself
//! said of each of them: every file was passed through the library's own
//! path for an opened file (its compact transform when `_.f` is
//! `"compact"`, then `modelSchema.safeParse`) at the commit `NOTICE`
//! names, under Node 22.23.3 with zod 3.25.76, by a short test file run
//! with the library's own Jest configuration. A line is the file's name,
//! the verdict and, for a rejected file, the library's issues: the schema
//! library's code and the path for a fault of shape, `custom:` and the
//! name of the issue's type for a fault of reference, `THROW` where the
//! library threw before validating, `JSON` where the bytes did not parse.
//!
//! The command must give the same verdict on every file but the nine in
//! `golden/differences.tsv`, where it is stricter on purpose, and for the
//! full form the same issues at the same paths. Nothing here needs Node.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-isometric");
/// The codes that are the schema library's own names for a fault of shape.
const SHAPE: [&str; 6] = [
    "invalid_type",
    "too_big",
    "too_small",
    "invalid_enum_value",
    "invalid_union",
    "invalid_string",
];

fn here(part: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(part)
}

/// The command's JSON report on every `.json` file of a directory, by name.
fn reports(dir: &Path) -> BTreeMap<String, Value> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read the directory")
        .map(|e| {
            e.expect("entry")
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    let out = Command::new(BIN)
        .env_clear()
        .current_dir(dir)
        .args(["check", "--json", "--"])
        .args(&names)
        .output()
        .expect("run stratum-isometric");
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).expect("a JSON report");
    report["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|f| (f["file"].as_str().expect("file").to_owned(), f.clone()))
        .collect()
}

/// Lines of a tab-separated file as lists of fields; `#` starts a comment.
fn table(path: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(path)
        .expect("read the table")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

fn verdict(report: &Value) -> &'static str {
    if report["accepted"].as_bool().expect("accepted") {
        "accept"
    } else {
        "reject"
    }
}

/// The command's errors in the form of the kept table.
fn issues(report: &Value) -> String {
    let mut list: Vec<String> = report["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .map(|e| {
            let code = e["code"].as_str().expect("code");
            if SHAPE.contains(&code) {
                format!("{code}@{}", e["path"].as_str().expect("path"))
            } else {
                format!("custom:{code}")
            }
        })
        .collect();
    list.sort();
    list.join(" ")
}

#[test]
fn the_corpus_is_the_one_the_library_was_asked_about() {
    let mine = reports(&here("corpus"));
    let upstream = table(&here("golden/upstream.tsv"));
    assert_eq!(upstream.len(), 166);
    let named: Vec<&str> = upstream.iter().map(|l| l[0].as_str()).collect();
    let present: Vec<&str> = mine.keys().map(String::as_str).collect();
    assert_eq!(named, present);
}

#[test]
fn verdicts_agree_with_the_library_except_where_listed() {
    let mine = reports(&here("corpus"));
    let listed: BTreeMap<String, Vec<String>> = table(&here("golden/differences.tsv"))
        .into_iter()
        .map(|l| (l[0].clone(), l))
        .collect();
    assert_eq!(listed.len(), 9);
    let mut differing = Vec::new();
    for line in table(&here("golden/upstream.tsv")) {
        let (file, theirs) = (&line[0], line[1].as_str());
        let ours = verdict(&mine[file]);
        if ours != theirs {
            let row = listed
                .get(file)
                .unwrap_or_else(|| panic!("{file}: {ours} here, {theirs} there, and not listed"));
            assert_eq!((row[1].as_str(), row[2].as_str()), (ours, theirs), "{file}");
            differing.push(file.clone());
        }
    }
    let expected: Vec<String> = listed.keys().cloned().collect();
    assert_eq!(differing, expected, "a listed difference is one no longer");
}

#[test]
fn the_full_form_reports_the_librarys_issues_at_its_paths() {
    let mine = reports(&here("corpus"));
    let mut compared = 0;
    for line in table(&here("golden/upstream.tsv")) {
        let (file, theirs, detail) = (&line[0], line[1].as_str(), line[2].as_str());
        let report = &mine[file];
        if theirs != "reject" || report["form"].as_str() != Some("full") {
            continue;
        }
        if detail == "THROW" || detail == "JSON" {
            continue;
        }
        assert_eq!(issues(report), detail, "{file}");
        compared += 1;
    }
    assert_eq!(compared, 81);
}

#[test]
fn a_name_says_what_its_file_is() {
    for (file, report) in reports(&here("corpus")) {
        let ours = verdict(&report);
        let form = report["form"].as_str();
        if file.starts_with("notjson-") {
            assert_eq!((ours, form), ("reject", None), "{file}");
        } else if file.starts_with("differ-") {
            assert_eq!(ours, "reject", "{file}");
        } else {
            let (kind, rest) = file.split_once('-').expect("a form");
            let expected = if rest.starts_with("ok-") {
                "accept"
            } else {
                "reject"
            };
            assert_eq!(ours, expected, "{file}");
            // A file whose marker is not exactly "compact" is a full one,
            // and is named so.
            assert_eq!(form, Some(kind), "{file}");
        }
    }
}

#[test]
fn the_skills_examples_pass_here_and_passed_there() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/diagrams/fossflow/examples");
    let mine = reports(&dir);
    let upstream = table(&here("golden/examples.upstream.tsv"));
    assert_eq!(upstream.len(), 2);
    assert_eq!(mine.len(), 2);
    for line in upstream {
        let report = &mine[&line[0]];
        assert_eq!(line[1], "accept", "{}", line[0]);
        assert_eq!(verdict(report), "accept", "{}", line[0]);
        assert_eq!(
            report["form"].as_str(),
            Some(line[2].as_str()),
            "{}",
            line[0]
        );
        assert_eq!(
            report["warnings"].as_array().map(Vec::len),
            Some(0),
            "{}",
            line[0]
        );
    }
}
