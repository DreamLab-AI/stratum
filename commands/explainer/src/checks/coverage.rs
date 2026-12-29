//! `coverage`: which parts of a system no document mentions.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use regex::Regex;
use serde_json::{json, Value};

use super::{checkout, NOT_SOURCE};
use crate::{
    docs::Docs,
    markdown::{Full, Room, ITEM_BYTES},
    report::{count, escape, Refusal, Report},
    tree::Tree,
};

const PART_LIMIT: usize = 5_000;
/// Bytes of documents looked through in one run, counting each part's look.
const WORK_LIMIT: usize = 4 << 30;
/// The most bytes the names of the parts, and of the documents listed for
/// each, take in the report, counting [`ITEM_BYTES`] beside each.
const NAMED_BYTES: usize = 32 << 20;
/// The most documents listed for one part. All are counted.
const LISTED: usize = 20;
const NOTE: &str = "A mention is the name written anywhere in a document. It does not show that the part is explained.";

/// Where to look for the parts of the system, each relative to `--repo`.
#[derive(Default)]
pub struct Places<'a> {
    /// Directories whose own directories are parts.
    pub dirs: Vec<&'a str>,
    /// Files that register HTTP routes.
    pub routes: Vec<&'a str>,
    /// Compose files, whose services are parts.
    pub compose: Vec<&'a str>,
    /// Directories of numbered records, `ADR-021-name.md`.
    pub records: Vec<&'a str>,
    /// Parts left out on purpose, by the name the report gives them.
    pub omit: Vec<&'a str>,
}

pub fn run(docs: &str, repo: &str, places: &Places) -> Result<Report, Refusal> {
    run_within(docs, repo, places, NAMED_BYTES)
}

fn run_within(docs: &str, repo: &str, places: &Places, named: usize) -> Result<Report, Refusal> {
    let docs = Docs::open(docs)?;
    let tree = checkout(repo)?;
    // The name of a part and its kind, with the word to look for.
    let mut parts: BTreeMap<(&str, String), String> = BTreeMap::new();
    let mut room = Room(named);
    let too_long = |Full| {
        Refusal(format!("names of parts, and of the documents that hold them, that take more than {named} bytes, counting {ITEM_BYTES} beside each; compare fewer parts at a time"))
    };
    let mut add = |kind, name: String, word: String| {
        let taken = name.len();
        if parts.insert((kind, name), word).is_none() {
            room.take(taken).map_err(too_long)?;
        }
        Ok::<(), Refusal>(())
    };
    for dir in &places.dirs {
        for path in children(&tree, dir)? {
            add("directory", path.clone(), path)?;
        }
    }
    for file in &places.routes {
        for (method, route) in routes(&read(&tree, file)?) {
            add("route", format!("{method} {route}"), route)?;
        }
    }
    for file in &places.compose {
        for service in services(&read(&tree, file)?) {
            add("service", service.clone(), service)?;
        }
    }
    for dir in &places.records {
        for id in records(&tree, dir)? {
            add("record", id.clone(), id)?;
        }
    }
    if parts.len() > PART_LIMIT {
        return Err(Refusal(format!("more than {PART_LIMIT} parts")));
    }
    // In a citation `[x](src:app/x.rs)` the scheme is not a mention of a
    // directory `src`; the path after it is one of `app`. The scheme stands
    // after the opening of a link, of a definition or of an address.
    let scheme = pattern(r"(?i)(\]\(\s*<?|\]:\s*<?|<)src:")?;
    let texts: Vec<(&String, Cow<str>)> = docs
        .pages
        .iter()
        .map(|(file, page)| (file, scheme.replace_all(&page.text, "$1")))
        .collect();
    let bytes: usize = texts.iter().map(|(_, text)| text.len()).sum();
    if bytes.saturating_mul(parts.len()) > WORK_LIMIT {
        return Err(Refusal(
            "too many parts for documents this large; compare fewer at a time".to_owned(),
        ));
    }

    let mut out = String::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut tally = [0usize; 3];
    let mut unused: BTreeSet<&str> = places.omit.iter().copied().collect();
    for ((kind, name), word) in &parts {
        let within: Vec<&String> = texts
            .iter()
            .filter(|(_, text)| mentions(text, word))
            .map(|(file, _)| *file)
            .collect();
        for file in within.iter().take(LISTED) {
            room.take(file.len()).map_err(too_long)?;
        }
        let omitted = unused.remove(name.as_str());
        let state = match (within.is_empty(), omitted) {
            (false, _) => 0,
            (true, true) => 1,
            (true, false) => 2,
        };
        tally[state] += 1;
        let state = ["mentioned", "omitted", "MISSING"][state];
        out.push_str(&format!("{state:<9} {kind:<9} {}", escape(name)));
        if let Some(first) = within.first() {
            out.push_str(&format!(" in {}", escape(first)));
            if within.len() > 1 {
                out.push_str(&format!(" and {} more", within.len() - 1));
            }
        }
        out.push('\n');
        rows.push(json!({"kind": kind, "name": name, "state": state.to_ascii_lowercase(), "documents": within[..within.len().min(LISTED)], "documents_not_listed": within.len().saturating_sub(LISTED)}));
    }
    for name in &unused {
        out.push_str(&format!("--omit {}: no such part\n", escape(name)));
    }
    if parts.is_empty() {
        out.push_str("no part was found, so nothing was compared\n");
    }
    let not_read = docs.not_read();
    for item in &not_read {
        out.push_str(&format!("not read: {item}\n"));
    }
    let [mentioned, omitted, missing] = tally;
    out.push_str(&format!(
        "{}: {mentioned} mentioned, {omitted} omitted, {missing} missing, in {}. {NOTE}\n",
        count(parts.len(), "part"),
        count(docs.pages.len(), "document")
    ));
    Ok(Report {
        text: out,
        findings: missing + unused.len() + not_read.len() + usize::from(parts.is_empty()),
        json: json!({"check": "coverage", "parts": rows, "unknown_omissions": unused, "not_read": not_read, "note": NOTE}),
    })
}

fn read(tree: &Tree, file: &str) -> Result<String, Refusal> {
    tree.text(file)
        .map_err(|e| Refusal(format!("{}: {}", escape(file), e.reason())))
}

/// The directories directly inside `dir` that hold a file at any depth.
fn children(tree: &Tree, dir: &str) -> Result<BTreeSet<String>, Refusal> {
    let dir = dir.trim_end_matches('/');
    let found = listing(tree, dir)?;
    let prefix = if dir == "." {
        String::new()
    } else {
        format!("{dir}/")
    };
    Ok(found
        .iter()
        .filter_map(|path| {
            let (child, _) = path.strip_prefix(&prefix)?.split_once('/')?;
            Some(format!("{prefix}{child}"))
        })
        .collect())
}

fn listing(tree: &Tree, dir: &str) -> Result<Vec<String>, Refusal> {
    if dir.is_empty() || dir.starts_with('/') || dir.split('/').any(|p| p == "..") {
        return Err(Refusal(format!(
            "{}: not a relative path inside the root",
            escape(dir)
        )));
    }
    tree.list(dir, NOT_SOURCE)
        .map(|l| l.files)
        .map_err(|e| Refusal(format!("{}: {e}", escape(dir))))
}

fn records(tree: &Tree, dir: &str) -> Result<BTreeSet<String>, Refusal> {
    let id = pattern(r"^[A-Z]+-[0-9]+")?;
    Ok(listing(tree, dir.trim_end_matches('/'))?
        .iter()
        .filter_map(|path| id.find(path.rsplit('/').next()?))
        .map(|m| m.as_str().to_owned())
        .collect())
}

fn routes(text: &str) -> Vec<(String, String)> {
    let Ok(call) = pattern(r#"\.(get|post|put|patch|delete)\(\s*['"`](/[^'"`\s]*)['"`]"#) else {
        return Vec::new();
    };
    call.captures_iter(text)
        .map(|c| (c[1].to_ascii_uppercase(), c[2].to_owned()))
        .collect()
}

/// The keys one level below `services:`, read by indentation.
fn services(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut indent: Option<usize> = None;
    let mut inside = false;
    for line in text.lines() {
        let bare = line.trim_start();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        let depth = line.len() - bare.len();
        if depth == 0 {
            inside = bare.trim_end() == "services:";
            continue;
        }
        if !inside || *indent.get_or_insert(depth) != depth {
            continue;
        }
        if let Some((name, _)) = bare.split_once(':') {
            let name = name.trim_matches(['"', '\'']);
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
            {
                found.push(name.to_owned());
            }
        }
    }
    found
}

fn pattern(text: &str) -> Result<Regex, Refusal> {
    Regex::new(text).map_err(|_| Refusal("a built-in pattern did not compile".to_owned()))
}

/// Whether a text holds a name whole: `src/ab` does not mention `src/a`.
fn mentions(text: &str, name: &str) -> bool {
    let joined = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    text.match_indices(name).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(joined)
            && !text[at + name.len()..].chars().next().is_some_and(joined)
    })
}

#[cfg(test)]
mod tests {
    use super::{mentions, routes, run_within, services, Places, ITEM_BYTES, NAMED_BYTES};

    #[test]
    fn the_names_kept_are_limited() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.md"), "/ab\n").expect("write");
        std::fs::write(dir.path().join("r.js"), "a.get('/ab')\na.get('/c')\n").expect("write");
        let root = dir.path().to_str().expect("UTF-8");
        let places = Places {
            // Named twice, its routes are parts once.
            routes: vec!["r.js", "r.js"],
            ..Places::default()
        };
        let within = |named| run_within(root, root, &places, named).map(|r| r.findings);
        let need = 3 * ITEM_BYTES + "GET /ab".len() + "GET /c".len() + "a.md".len();
        assert_eq!(within(need).expect("report"), 1);
        for named in [need - 1, ITEM_BYTES] {
            let why = within(named).expect_err("refused").0;
            let limit = format!("that take more than {named} bytes, counting 128 beside each");
            assert!(why.contains(&limit), "{why}");
        }
    }

    /// Through `run`, with the limit README.md gives.
    #[test]
    fn a_name_as_long_as_its_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.md"), "x\n").expect("write");
        let names: Vec<String> = (0..5).map(|i| format!("{i}.yml")).collect();
        for name in &names {
            let text = format!(
                "services:\n  {name}{}:\n",
                "r".repeat(NAMED_BYTES / 4 - 200)
            );
            std::fs::write(dir.path().join(name), text).expect("write");
        }
        let root = dir.path().to_str().expect("UTF-8");
        let look = |files: &[String]| {
            let places = Places {
                compose: files.iter().map(String::as_str).collect(),
                ..Places::default()
            };
            super::run(root, root, &places).map(|r| r.findings)
        };
        assert_eq!(look(&names[..4]).expect("report"), 4);
        let why = look(&names).expect_err("refused").0;
        assert!(why.contains("more than 33554432 bytes"), "{why}");
    }

    #[test]
    fn names_are_matched_whole() {
        assert!(mentions("see src/a.", "src/a"));
        assert!(mentions("`src/a/x.rs`", "src/a"));
        assert!(!mentions("see src/ab", "src/a"));
        assert!(!mentions("the web-front", "web"));
    }

    #[test]
    fn routes_and_services() {
        let text = "app.get('/timers', a)\ncache.get('key')\nr.post(\n  \"/timers\")";
        assert_eq!(
            routes(text),
            [
                ("GET".to_owned(), "/timers".to_owned()),
                ("POST".to_owned(), "/timers".to_owned())
            ]
        );
        let text = "services:\n    web: &w\n        image: x\n    # no\n    \"db\":\nvolumes:\n    data:\n";
        assert_eq!(services(text), ["web", "db"]);
    }
}
