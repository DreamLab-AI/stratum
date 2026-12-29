//! `prose`: phrases that talk about the making of a document, not about its
//! subject, and phrases that say nothing.

use serde_json::{json, Value};

use crate::{
    docs::{check_size, read_alone},
    report::{count, escape, escape_short, short, Refusal, Report},
    tree::named_text,
};

/// Each group, why it is looked for, and its phrases. `*` at the end of a
/// word stands for any ending, and `_` alone for any one word.
const GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "self",
        "the document talks about itself",
        &[
            "this chapter",
            "this page",
            "this guide",
            "this section",
            "this site",
            "this walkthrough",
            "this explainer",
            "the reader",
        ],
    ),
    (
        "evidence",
        "how a claim was checked, which belongs in the ledger",
        &[
            "evidence",
            "receipt",
            "receipts",
            "provenance",
            "fixture",
            "fixtures",
            "drill",
            "drills",
            "verified",
            "reproducible",
            "demonstrates",
            "demonstrated",
        ],
    ),
    (
        "history",
        "a past fault, where the reader has the present product",
        &[
            "earlier regression",
            "was corrected",
            "after the fix",
            "before the fix",
            "now works",
            "now passes",
            "remediated",
            "remediation",
        ],
    ),
    (
        "hedge",
        "what the author could prove, not what the product does",
        &[
            "does not establish",
            "does not itself establish",
            "does not prove",
            "does not itself prove",
            "cannot prove",
            "is not proof",
            "actually runs",
            "actually does",
            "actually happens",
            "what this really",
        ],
    ),
    (
        "emphasis",
        "a word that asks for trust: name the thing alone",
        &["the actual _", "the real _"],
    ),
    (
        "media",
        "how a picture or a film was made",
        &[
            "narrator",
            "narration",
            "narrated",
            "transcript",
            "screenshot",
            "screenshots",
            "recording",
            "recordings",
            "caption",
            "captions",
            "video",
            "videos",
            "clip",
            "clips",
        ],
    ),
    (
        "filler",
        "words that can go",
        &[
            "delve*",
            "delving",
            "seamless",
            "seamlessly",
            "robust",
            "robustly",
            "leverage*",
            "leveraging",
            "worth noting",
            "it is important to note",
            "tapestry",
            "game changer",
            "cutting edge",
            "unlock",
            "dive into",
            "deep dive",
        ],
    ),
];

/// The most hits listed for one file.
const LISTED: usize = 200;
/// The most hits listed in one run. All are counted.
const LISTED_ALL: usize = 5_000;
/// The most characters kept of the words found. A word can be as long as
/// the document.
const SHOWN: usize = 200;

struct Word {
    text: String,
    at: usize,
    /// Whether a code span or the start of the block stands before it.
    fresh: bool,
}

pub fn run(files: &[&str], allow: Option<&str>) -> Result<Report, Refusal> {
    let allowed = match allow {
        None => Vec::new(),
        Some(file) => allow_list(file)?,
    };
    let phrases: Vec<(&str, &str, Vec<&str>)> = GROUPS
        .iter()
        .flat_map(|(group, _, list)| {
            list.iter()
                .map(move |p| (*group, *p, p.split(' ').collect()))
        })
        .collect();
    let mut out = String::new();
    let (mut findings, mut kept) = (0usize, 0usize);
    let mut listed: Vec<Value> = Vec::new();
    let mut groups_seen = std::collections::BTreeSet::new();
    for file in files {
        let text =
            named_text(file).map_err(|e| Refusal(format!("{}: {}", escape(file), e.reason())))?;
        check_size(file, &text)?;
        let doc = read_alone(&text)
            .map_err(|why| Refusal(format!("{}: {why}; split the document", escape(file))))?;
        let mut total = 0usize;
        let mut hits: Vec<Value> = Vec::new();
        let mut cut = false;
        let mut shown = String::new();
        for block in doc.prose {
            let words = words(&block.text);
            total += words.len();
            // A word covered by an allowed phrase is not looked at.
            let mut covered = vec![false; words.len()];
            for phrase in &allowed {
                let phrase: Vec<&str> = phrase.iter().map(String::as_str).collect();
                for at in 0..words.len() {
                    if starts(&words[at..], &phrase) {
                        covered[at..at + phrase.len()].fill(true);
                    }
                }
            }
            for at in 0..words.len() {
                for (group, _, phrase) in &phrases {
                    if !starts(&words[at..], phrase)
                        || covered[at..at + phrase.len()].contains(&true)
                    {
                        continue;
                    }
                    findings += 1;
                    groups_seen.insert(*group);
                    if cut {
                        continue;
                    }
                    if hits.len() == LISTED || kept == LISTED_ALL {
                        cut = true;
                        let most = if hits.len() == LISTED {
                            format!("more than {LISTED}")
                        } else {
                            format!("more than {LISTED_ALL} in all files")
                        };
                        shown.push_str(&format!("{}: {most}, the rest not listed\n", escape(file)));
                        hits.push(json!({"not_listed": true}));
                        continue;
                    }
                    kept += 1;
                    let line = block.line_at(words[at].at);
                    let found: Vec<&str> = words[at..at + phrase.len()]
                        .iter()
                        .map(|w| w.text.as_str())
                        .collect();
                    let found = found.join(" ");
                    shown.push_str(&format!(
                        "{}:{line}: {group}: {}\n",
                        escape(file),
                        escape_short(&found, SHOWN)
                    ));
                    let (phrase, phrase_cut) = short(&found, SHOWN);
                    hits.push(json!({"line": line, "group": group, "phrase": phrase, "phrase_cut": phrase_cut}));
                }
            }
        }
        out.push_str(&shown);
        out.push_str(&format!("{}: {}\n", escape(file), count(total, "word")));
        listed.push(json!({"file": file, "words": total, "phrases": hits}));
    }
    for (group, why, _) in GROUPS {
        if groups_seen.contains(group) {
            out.push_str(&format!("{group}: {why}\n"));
        }
    }
    out.push_str(&format!("{} to look at\n", count(findings, "phrase")));
    Ok(Report {
        text: out,
        findings,
        json: json!({"check": "prose", "found": findings, "files": listed}),
    })
}

/// Words are runs of letters, digits and apostrophes, in lower case.
fn words(text: &str) -> Vec<Word> {
    let mut found: Vec<Word> = Vec::new();
    let mut fresh = true;
    let mut open = false;
    for (at, c) in text.char_indices() {
        if c.is_alphanumeric() || ((c == '\'' || c == '\u{2019}') && open) {
            if !open {
                found.push(Word {
                    text: String::new(),
                    at,
                    fresh,
                });
                open = true;
                fresh = false;
            }
            if let Some(word) = found.last_mut() {
                word.text.extend(c.to_lowercase());
            }
        } else {
            open = false;
            // The mark that stands for a code span, or the end of a sentence.
            fresh |= matches!(c, '\0' | '.' | '!' | '?');
        }
    }
    found
}

/// Whether the words begin with the phrase, without a code span or the end
/// of a sentence between two of its words.
fn starts(words: &[Word], phrase: &[&str]) -> bool {
    words.len() >= phrase.len()
        && phrase.iter().zip(words).enumerate().all(|(i, (p, w))| {
            (i == 0 || !w.fresh)
                && match p.strip_suffix('*') {
                    Some(stem) => w.text.starts_with(stem),
                    None => *p == "_" || *p == w.text,
                }
        })
}

/// The phrases of an `--allow` file: one to a line, `#` for a comment.
fn allow_list(file: &str) -> Result<Vec<Vec<String>>, Refusal> {
    let refuse = |why: String| Refusal(format!("{}: {why}", escape(file)));
    let text = named_text(file).map_err(|e| refuse(e.reason()))?;
    let mut list = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let phrase: Vec<String> = words(line).into_iter().map(|w| w.text).collect();
        if phrase.len() < 2 {
            return Err(refuse(format!(
                "line {}: an allowed phrase has two words or more, so that the single word is still found elsewhere",
                i + 1
            )));
        }
        list.push(phrase);
        if list.len() > 200 {
            return Err(refuse("more than 200 phrases".to_owned()));
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::{starts, words};

    fn has(text: &str, phrase: &str) -> bool {
        let words = words(text);
        let phrase: Vec<&str> = phrase.split(' ').collect();
        (0..words.len()).any(|i| starts(&words[i..], &phrase))
    }

    #[test]
    fn phrases_are_matched_word_by_word() {
        assert!(has("It is Worth\nnoting that", "worth noting"));
        assert!(has("the actual renderer", "the actual _"));
        assert!(!has("the actual. Renderer", "the actual _"));
        assert!(!has("the actual \0 thing", "the actual _"));
        assert!(has("leveraged", "leverage*"));
        assert!(!has("beverage", "leverage*"));
        assert!(!has("unlocked", "unlock"));
        assert!(!has("the", "the actual _"));
    }
}
