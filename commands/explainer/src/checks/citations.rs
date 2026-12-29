//! `citations`: every `src:` link of the documents against the checkout.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::{checkout, READ_THEM};
use crate::{
    cite::{judge, Range, TooMuch, Verdict, Work},
    docs::{Docs, Target},
    report::{count, escape, escape_short, short, Refusal, Report},
};

const CITATION_LIMIT: usize = 5_000;
/// The most characters shown of an address.
const SHOWN: usize = 300;
/// Bytes of source looked at in one run, counting each look.
const WORK_LIMIT: u64 = 1 << 30;

/// The verdicts in the order they are printed: the word, what it means,
/// and whether it is a fault.
const VERDICTS: [(&str, &str, bool); 9] = [
    ("name-in-range", "the cited lines hold the name", false),
    (
        "part-in-range",
        "the cited lines hold the last part of the name",
        false,
    ),
    (
        "inside-block",
        "the cited lines seem to be inside the block of that name",
        false,
    ),
    ("file", "the link names the cited file, which exists", false),
    (
        "prose",
        "the link names nothing that can be looked for",
        false,
    ),
    (
        "name-elsewhere",
        "the file holds the name, the cited lines do not",
        true,
    ),
    ("name-absent", "the file does not hold the name", true),
    ("bad-range", "the cited lines are not in the file", true),
    ("bad-reference", "the reference cannot be followed", true),
];

struct Row<'a> {
    file: String,
    line: usize,
    words: String,
    /// Whole, where the documents hold it.
    target: &'a str,
    verdict: &'static str,
    detail: String,
}

pub fn run(docs: &str, repo: &str, all: bool) -> Result<Report, Refusal> {
    let docs = Docs::open(docs)?;
    let tree = checkout(repo)?;
    let mut rows: Vec<Row> = Vec::new();
    // The rows that cite each file, with the range each gives.
    let mut by_file: BTreeMap<String, Vec<(usize, Option<Range>)>> = BTreeMap::new();

    let too_many = || Refusal(format!("more than {CITATION_LIMIT} citations"));
    for (file, page) in &docs.pages {
        for line in &page.doc.broken {
            if rows.len() >= CITATION_LIMIT {
                return Err(too_many());
            }
            rows.push(Row {
                file: file.clone(),
                line: *line,
                words: String::new(),
                target: "",
                verdict: "bad-reference",
                detail:
                    "`](src:` here is not part of a Markdown link: write a space in a path as %20, and leave a blank line after an HTML tag"
                        .to_owned(),
            });
        }
        for link in &page.doc.links {
            if !link
                .dest
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("src:"))
            {
                continue;
            }
            if rows.len() >= CITATION_LIMIT {
                return Err(too_many());
            }
            let detail = match docs.resolve(file, &link.dest) {
                Target::Source(reference) => {
                    by_file
                        .entry(reference.path)
                        .or_default()
                        .push((rows.len(), reference.range));
                    String::new()
                }
                Target::Broken(why) => why,
                _ => "not a source reference".to_owned(),
            };
            rows.push(Row {
                file: file.clone(),
                line: link.line,
                words: link.text.clone(),
                target: &link.dest,
                verdict: "bad-reference",
                detail,
            });
        }
    }

    let mut work = Work(WORK_LIMIT);
    for (path, cited) in &by_file {
        let text = match tree.text(path) {
            Ok(text) => text,
            Err(fault) => {
                for (row, _) in cited {
                    rows[*row].detail = fault.reason();
                }
                continue;
            }
        };
        let asked: Vec<_> = cited
            .iter()
            .map(|(row, range)| (rows[*row].words.as_str(), *range))
            .collect();
        let verdicts = judge(path, &text, &asked, &mut work).map_err(|TooMuch| {
            Refusal(format!(
                "{}: too many names to look for in files this large; check fewer documents at a time",
                escape(path)
            ))
        })?;
        for ((row, _), verdict) in cited.iter().zip(verdicts) {
            (rows[*row].verdict, rows[*row].detail) = say(verdict);
        }
    }

    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        *tally.entry(row.verdict).or_default() += 1;
    }
    let fault = |word: &str| VERDICTS.iter().any(|(w, _, bad)| *w == word && *bad);
    let faults = rows.iter().filter(|r| fault(r.verdict)).count();

    let mut out = format!(
        "{} in {}\n",
        count(rows.len(), "citation"),
        count(docs.pages.len(), "document")
    );
    for (word, meaning, _) in VERDICTS {
        if let Some(n) = tally.get(word) {
            out.push_str(&format!("{n:>6}  {word:<14}  {meaning}\n"));
        }
    }
    for row in rows.iter().filter(|r| all || fault(r.verdict)) {
        let link = if row.target.is_empty() {
            String::new()
        } else {
            format!(
                " [{}]({})",
                escape_short(&row.words, 120),
                escape_short(row.target, SHOWN)
            )
        };
        out.push_str(&format!(
            "{}:{}: {}{link}{}{}\n",
            escape(&row.file),
            row.line,
            row.verdict,
            if row.detail.is_empty() { "" } else { ": " },
            escape_short(&row.detail, 400)
        ));
    }
    if rows.is_empty() {
        out.push_str("no source citation found: write each as [words](src:path#L3-L5)\n");
    }
    let not_read = docs.not_read();
    for item in &not_read {
        out.push_str(&format!("not read: {item}\n"));
    }
    let faults = faults + not_read.len();
    out.push_str(&format!(
        "{}. {} no name to look for. {READ_THEM}\n",
        count(faults, "fault"),
        match tally.get("prose").copied().unwrap_or(0) {
            1 => "1 citation has".to_owned(),
            n => format!("{n} citations have"),
        }
    ));
    let listed: Vec<Value> = rows
        .iter()
        .map(|r| {
            let (target, target_cut) = short(r.target, SHOWN);
            json!({"file": r.file, "line": r.line, "words": r.words, "target": target, "target_cut": target_cut, "verdict": r.verdict, "detail": r.detail})
        })
        .collect();
    Ok(Report {
        text: out,
        findings: faults + usize::from(rows.is_empty()),
        json: json!({"check": "citations", "documents": docs.pages.len(), "tally": tally, "faults": faults, "citations": listed, "not_read": not_read, "note": READ_THEM}),
    })
}

fn say(verdict: Verdict) -> (&'static str, String) {
    match verdict {
        Verdict::File => ("file", String::new()),
        Verdict::InRange(_) => ("name-in-range", String::new()),
        Verdict::PartInRange(part) => ("part-in-range", format!("only {part}")),
        Verdict::InsideBlock(name, span) => (
            "inside-block",
            format!(
                "{name} seems to run from line {} to {}",
                span.start, span.end
            ),
        ),
        Verdict::Prose => ("prose", String::new()),
        Verdict::Elsewhere(name, line) => {
            ("name-elsewhere", format!("{name} is first on line {line}"))
        }
        Verdict::Absent(name) => ("name-absent", format!("{name} is not in the file")),
        Verdict::BadRange(lines) => (
            "bad-range",
            format!("the file has {}", count(lines, "line")),
        ),
    }
}
