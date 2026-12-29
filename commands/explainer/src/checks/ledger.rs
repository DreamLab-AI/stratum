//! `ledger`: every source reference in a claims ledger, with the lines it
//! names printed for a reader.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::checkout;
use crate::{
    cite::{Range, Reference},
    docs::{check_size, read_alone},
    report::{count, escape, escape_short, Refusal, Report},
    tree::{named_text, Fault},
};

/// The most lines of one range that are printed, and characters of a line.
const SHOWN_LINES: usize = 40;
const SHOWN_WIDTH: usize = 200;
/// The sentence the report ends with.
const NOTE: &str =
    "The lines exist. Whether they say what the claim says is for a reader to judge.";
const REFERENCE_LIMIT: usize = 5_000;

/// A text and where some of its lines begin: enough of them that any line
/// is found by a short search, and few enough that a file of empty lines
/// takes no more room than its text.
struct Indexed {
    text: String,
    /// The number of a line, from 0, and its offset.
    marks: Vec<(usize, usize)>,
    lines: usize,
}

impl Indexed {
    fn new(text: String) -> Self {
        let mut marks = vec![(0, 0)];
        let (mut lines, mut last) = (0usize, (0usize, 0usize));
        for (at, _) in text.match_indices('\n') {
            lines += 1;
            if lines - last.0 >= 256 || at + 1 - last.1 >= 4096 {
                last = (lines, at + 1);
                marks.push(last);
            }
        }
        // The last line may have no line end. After one there is no line.
        let lines = lines + usize::from(!text.is_empty() && !text.ends_with('\n'));
        Self { text, marks, lines }
    }

    /// The beginning of the line `number`, from 1, at most `width` + 1
    /// characters of it.
    fn head(&self, number: usize, width: usize) -> String {
        let number = number.saturating_sub(1);
        let mark = self.marks.partition_point(|(line, _)| *line <= number);
        let (line, start) = self.marks[mark.saturating_sub(1)];
        let mut rest = &self.text[start..];
        for _ in line..number {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        }
        let mut head: String = rest
            .chars()
            .take_while(|c| *c != '\n')
            .take(width + 2)
            .collect();
        if head.ends_with('\r') {
            head.pop();
        }
        head
    }
}

pub fn run(file: &str, repo: &str) -> Result<Report, Refusal> {
    let text =
        named_text(file).map_err(|e| Refusal(format!("{}: {}", escape(file), e.reason())))?;
    check_size(file, &text)?;
    let doc = read_alone(&text)
        .map_err(|why| Refusal(format!("{}: {why}; split the document", escape(file))))?;
    let tree = checkout(repo)?;
    let mut sources: HashMap<String, Result<Indexed, Fault>> = HashMap::new();
    let mut out = String::new();
    let mut cited: Vec<Value> = Vec::new();
    let mut faults: Vec<Value> = Vec::new();
    let mut passed_over: Vec<Value> = Vec::new();

    for (line, span) in doc.spans {
        let Some((path, spec)) = span.rsplit_once(':') else {
            continue;
        };
        let ranges = Reference::ranges(spec);
        let looks_like_a_path = path.contains(['.', '/']) && !span.contains("://");
        let ranges: Vec<Range> = match ranges {
            Some(ranges) => ranges,
            None if looks_like_a_path => {
                faults.push(json!({"line": line, "reference": span, "reason": "the part after the colon is not 3, 3-5 or 3-5,9"}));
                continue;
            }
            None => {
                passed_over.push(json!({"line": line, "text": span}));
                continue;
            }
        };
        let body = match sources
            .entry(path.to_owned())
            .or_insert_with(|| tree.text(path).map(Indexed::new))
        {
            Ok(body) => body,
            Err(e) => {
                faults.push(json!({"line": line, "reference": span, "reason": e.reason()}));
                continue;
            }
        };
        for range in ranges {
            if cited.len() + faults.len() >= REFERENCE_LIMIT {
                return Err(Refusal(format!("more than {REFERENCE_LIMIT} references")));
            }
            if !range.fits(body.lines) {
                faults.push(json!({"line": line, "reference": format!("{path}:{}-{}", range.start, range.end), "reason": format!("not in the file, which has {}", count(body.lines, "line"))}));
                continue;
            }
            let lines = range.end - range.start + 1;
            let shown: Vec<String> = (range.start..=range.end)
                .take(SHOWN_LINES)
                .map(|n| body.head(n, SHOWN_WIDTH))
                .collect();
            out.push_str(&format!(
                "line {line}: {}:{}-{}\n",
                escape(path),
                range.start,
                range.end
            ));
            for text in &shown {
                out.push_str(&format!("  | {}\n", escape_short(text, SHOWN_WIDTH)));
            }
            if shown.len() < lines {
                out.push_str(&format!("  [{} more]\n", lines - shown.len()));
            }
            let shown: Vec<String> = shown
                .iter()
                .map(|l| l.chars().take(SHOWN_WIDTH).collect())
                .collect();
            cited.push(json!({"line": line, "path": path, "start": range.start, "end": range.end, "text": shown, "lines_not_shown": lines - shown.len()}));
        }
    }

    for fault in &faults {
        out.push_str(&format!(
            "line {}: FAULT {}: {}\n",
            fault["line"],
            escape(fault["reference"].as_str().unwrap_or("")),
            escape(fault["reason"].as_str().unwrap_or(""))
        ));
    }
    for item in &passed_over {
        out.push_str(&format!(
            "line {}: not read as a reference: {}\n",
            item["line"],
            escape(item["text"].as_str().unwrap_or(""))
        ));
    }
    let none = cited.is_empty() && faults.is_empty();
    if none {
        out.push_str("no source reference found: write each as `path:3-5` in backticks\n");
    }
    out.push_str(&format!(
        "{} found in the checkout, {}. {NOTE}\n",
        count(cited.len(), "range"),
        count(faults.len(), "fault")
    ));
    Ok(Report {
        text: out,
        findings: faults.len() + usize::from(none),
        json: json!({"check": "ledger", "ranges": cited, "faults": faults, "not_read_as_references": passed_over, "note": NOTE}),
    })
}

#[cfg(test)]
mod tests {
    use super::Indexed;

    #[test]
    fn lines_are_found_as_the_standard_library_counts_them() {
        let long = "x".repeat(5000);
        for text in [
            String::new(),
            "\n".to_owned(),
            "a".to_owned(),
            "a\nb\r\n\nc".to_owned(),
            "a\r\nb\r".to_owned(),
            "\n".repeat(1000) + "end",
            format!("{long}\n{long}\nb\n{long}"),
            "ab\u{e9}\n".repeat(3000),
        ] {
            let indexed = Indexed::new(text.clone());
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(indexed.lines, lines.len());
            for (i, line) in lines.iter().enumerate() {
                let head: String = line.trim_end_matches('\r').chars().take(12).collect();
                assert_eq!(indexed.head(i + 1, 10), head, "line {}", i + 1);
            }
        }
        // One mark for 256 lines, so the index is far smaller than the text.
        assert!(Indexed::new("\n".repeat(1 << 20)).marks.len() <= (1 << 12) + 1);
    }
}
