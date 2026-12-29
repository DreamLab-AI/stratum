//! The two printed forms of a report.

use serde_json::{json, Value};

use crate::check::{FileReport, Issue};

/// Make a string from a file, or a file's name, safe to print on a line:
/// printable ASCII is kept and every other character is written as its
/// code point, so that no control, joining or direction character reaches
/// a terminal or a log.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if c == ' ' || c.is_ascii_graphic() {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        }
    }
    out
}

fn place(issue: &Issue) -> String {
    if issue.path.is_empty() {
        "the file".to_owned()
    } else {
        escape(&issue.path)
    }
}

fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

pub fn text(reports: &[FileReport]) -> String {
    let mut out = String::new();
    for report in reports {
        let file = escape(&report.file);
        let warnings = match report.warnings.len() {
            0 => String::new(),
            1 => ", 1 warning".to_owned(),
            n => format!(", {n} warnings"),
        };
        if report.accepted() {
            let form = report.form.map_or("unknown", |f| f.name());
            out.push_str(&format!(
                "{file}: accepted ({form} form: {}, {}, {}{warnings})\n",
                count(report.counts.items, "item"),
                count(report.counts.views, "view"),
                count(report.counts.connectors, "connector"),
            ));
        } else {
            let errors = match report.errors.len() {
                1 => "1 error".to_owned(),
                n => format!("{n} errors"),
            };
            out.push_str(&format!("{file}: rejected ({errors}{warnings})\n"));
        }
        for issue in &report.errors {
            out.push_str(&format!(
                "  error {} at {}: {}\n",
                issue.code,
                place(issue),
                issue.message
            ));
        }
        for issue in &report.warnings {
            out.push_str(&format!(
                "  warning {} at {}: {}\n",
                issue.code,
                place(issue),
                issue.message
            ));
        }
    }
    out
}

fn issues(list: &[Issue]) -> Value {
    Value::Array(
        list.iter()
            .map(|i| json!({"code": i.code, "path": i.path, "message": i.message}))
            .collect(),
    )
}

/// The report as JSON, with every character other than a line feed, a
/// space and printable ASCII written as `\uXXXX` escapes, one for each
/// UTF-16 code unit, so that the JSON report shows no more of a file's
/// control, joining or direction characters than the text report does. A
/// reader that parses it gets the same strings.
///
/// The replacement is made on the finished text and cannot damage it:
/// outside strings the serialiser writes only ASCII punctuation, digits,
/// the three literals, spaces and line feeds, and inside a string it has
/// already escaped U+0000 to U+001F. So a line feed is always structure,
/// and any other such character is inside a string, where the escape
/// means the same character.
pub fn json(reports: &[FileReport]) -> String {
    let files: Vec<Value> = reports
        .iter()
        .map(|r| {
            json!({
                "file": r.file,
                "form": r.form.map(|f| f.name()),
                "accepted": r.accepted(),
                "items": r.counts.items,
                "views": r.counts.views,
                "connectors": r.counts.connectors,
                "errors": issues(&r.errors),
                "warnings": issues(&r.warnings),
            })
        })
        .collect();
    let pretty = serde_json::to_string_pretty(&json!({ "files": files }))
        .unwrap_or_else(|_| "{}".to_owned());
    let mut out = String::with_capacity(pretty.len() + 1);
    let mut units = [0u16; 2];
    for c in pretty.chars() {
        if c == '\n' || c == ' ' || c.is_ascii_graphic() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::{escape, json};
    use crate::check::{Counts, FileReport, Issue};

    #[test]
    fn text_escape_keeps_printable_ascii_only() {
        assert_eq!(escape("a b\\c"), "a b\\\\c");
        assert_eq!(
            escape("x\u{202e}\u{85}\u{1f950}\n"),
            "x\\u{202e}\\u{85}\\u{1f950}\\u{a}"
        );
    }

    #[test]
    fn json_is_ascii_and_reads_back_the_same() {
        let name = "odd\u{202e}\u{85}\u{1f950}\u{7f} name.json";
        let path = "items.0.\u{202e}\u{85}\u{1f950}";
        let report = FileReport {
            file: name.to_owned(),
            form: None,
            counts: Counts::default(),
            errors: Vec::new(),
            warnings: vec![Issue {
                code: "unknown_key",
                path: path.to_owned(),
                message: "m".to_owned(),
            }],
        };
        let printed = json(&[report]);
        assert!(printed.is_ascii());
        assert!(printed.contains("odd\\u202e\\u0085\\ud83e\\udd50\\u007f name.json"));
        let read: serde_json::Value = serde_json::from_str(&printed).expect("JSON");
        assert_eq!(read["files"][0]["file"], name);
        assert_eq!(read["files"][0]["warnings"][0]["path"], path);
    }
}
