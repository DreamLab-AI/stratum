//! `diagrams`: an inventory of the diagram sources a repository carries.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::{checkout, NOT_SOURCE};
use crate::{
    docs::{check_size, PAGE_LIMIT},
    markdown,
    report::{count, escape, Refusal, Report},
};

const USUAL: [&str; 5] = [
    "docs/diagrams",
    "docs/diagram",
    "docs/architecture/diagrams",
    "docs/design/diagrams",
    "diagrams",
];
/// The most source files named by all the documents together.
const SOURCE_LIMIT: usize = 5_000;
const NOTE: &str = "Nothing was drawn, and no diagram was compared with the code.";

/// The languages of a fenced block that stand for a picture.
pub fn is_diagram(language: &str) -> bool {
    matches!(
        language,
        "mermaid" | "plantuml" | "puml" | "dot" | "graphviz" | "d2"
    )
}

pub fn run(repo: &str, dir: Option<&str>) -> Result<Report, Refusal> {
    let tree = checkout(repo)?;
    let found = match dir {
        Some(dir) if tree.is_dir(dir) => Some(dir),
        Some(dir) => {
            return Err(Refusal(format!(
                "{}: no such directory inside the root",
                escape(dir)
            )))
        }
        None => USUAL.into_iter().find(|d| tree.is_dir(d)),
    };
    let Some(root) = found else {
        let text = format!("no diagram directory: looked for {}\n", USUAL.join(", "));
        return Ok(Report {
            text,
            findings: 0,
            json: json!({"check": "diagrams", "directory": null, "looked_for": USUAL}),
        });
    };
    let listing = tree
        .list(root.trim_end_matches('/'), NOT_SOURCE)
        .map_err(|e| Refusal(format!("{}: {e}", escape(root))))?;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut pictures = 0usize;
    let mut topics: Vec<Value> = Vec::new();
    let mut shown = String::new();
    let mut unread: Vec<Value> = Vec::new();
    let mut read = 0usize;
    // Whether each source named so far leads to a file of the checkout.
    let mut known: BTreeMap<String, bool> = BTreeMap::new();
    for file in &listing.files {
        let end = file.rsplit_once('.').map_or("", |(_, e)| e);
        match end.to_ascii_lowercase().as_str() {
            "svg" | "png" | "pdf" | "webp" => pictures += 1,
            end @ ("mmd" | "puml" | "dot" | "d2" | "drawio") => {
                *kinds.entry(format!(".{end}")).or_default() += 1;
            }
            "md" => {
                read += 1;
                if read > PAGE_LIMIT {
                    return Err(Refusal(format!("more than {PAGE_LIMIT} documents")));
                }
                let text = match tree.text(file) {
                    Ok(text) if check_size(file, &text).is_ok() => text,
                    Ok(_) => {
                        unread.push(json!({"file": file, "reason": "larger than the limit"}));
                        continue;
                    }
                    Err(e) => {
                        unread.push(json!({"file": file, "reason": e.reason()}));
                        continue;
                    }
                };
                let doc = markdown::read(&text);
                let mut here = 0usize;
                for language in doc.fences.iter().filter(|l| is_diagram(l)) {
                    *kinds.entry(language.clone()).or_default() += 1;
                    here += 1;
                }
                let one = |key: &str| doc.meta.get(key).and_then(|m| m.one());
                let title = one("title").or(doc.title.as_deref()).unwrap_or("");
                let revision = ["verified_commit", "commit", "revision"]
                    .iter()
                    .find_map(|k| one(k));
                let sources: BTreeSet<&String> = doc
                    .meta
                    .get("sources")
                    .map_or(&[][..], |m| m.many())
                    .iter()
                    .collect();
                for source in &sources {
                    if !known.contains_key(*source) {
                        if known.len() == SOURCE_LIMIT {
                            return Err(Refusal(format!("more than {SOURCE_LIMIT} source files")));
                        }
                        known.insert((*source).clone(), tree.is_file(source).is_ok());
                    }
                }
                let gone: Vec<&String> = sources.iter().copied().filter(|s| !known[*s]).collect();
                if here == 0 && sources.is_empty() {
                    continue;
                }
                shown.push_str(&format!(
                    "{}: {}: {}, {} named{}\n",
                    escape(file),
                    if title.is_empty() {
                        "no title".to_owned()
                    } else {
                        escape(title)
                    },
                    count(here, "diagram"),
                    count(sources.len(), "source file"),
                    match revision {
                        Some(r) => format!(", at revision {}", escape(r)),
                        None => ", no revision".to_owned(),
                    }
                ));
                for source in &gone {
                    shown.push_str(&format!(
                        "  no such file in the checkout: {}\n",
                        escape(source)
                    ));
                }
                topics.push(json!({"file": file, "title": title, "diagrams": here, "sources": sources, "sources_not_found": gone, "revision": revision}));
            }
            _ => {}
        }
    }
    let total: usize = kinds.values().sum();
    let by_kind: Vec<String> = kinds
        .iter()
        .map(|(k, n)| format!("{} {n}", escape(k)))
        .collect();
    let mut out = shown;
    for item in &unread {
        out.push_str(&format!(
            "not read: {}: {}\n",
            escape(item["file"].as_str().unwrap_or("")),
            escape(item["reason"].as_str().unwrap_or(""))
        ));
    }
    out.push_str(&format!(
        "{}: {}{}, {}. {NOTE}\n",
        escape(root),
        count(total, "diagram source"),
        if by_kind.is_empty() {
            String::new()
        } else {
            format!(" ({})", by_kind.join(", "))
        },
        count(pictures, "picture file")
    ));
    Ok(Report {
        text: out,
        findings: 0,
        json: json!({"check": "diagrams", "directory": root, "sources_by_kind": kinds, "picture_files": pictures, "documents": topics, "not_read": unread, "note": NOTE}),
    })
}

#[cfg(test)]
mod tests {
    use super::{run, SOURCE_LIMIT};

    #[test]
    fn the_sources_of_all_documents_together_are_limited() {
        let dir = tempfile::tempdir().expect("tempdir");
        let topics = dir.path().join("diagrams");
        std::fs::create_dir(&topics).expect("mkdir");
        let write = |name: &str, sources: std::ops::Range<usize>| {
            let list: String = sources.map(|i| format!("  - {i}.rs\n")).collect();
            let text = format!("---\nsources:\n{list}---\n");
            std::fs::write(topics.join(name), text).expect("write");
        };
        let repo = dir.path().to_str().expect("UTF-8");
        // A source that two documents name counts once.
        write("a.md", 0..SOURCE_LIMIT - 1);
        write("b.md", 1..SOURCE_LIMIT);
        assert!(run(repo, None).is_ok());
        write("b.md", 1..SOURCE_LIMIT + 1);
        let refused = run(repo, None).map(|_| ()).expect_err("refused");
        assert_eq!(refused.0, "more than 5000 source files");
    }
}
