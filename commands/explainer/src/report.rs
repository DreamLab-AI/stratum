//! What a check hands back, and the escaping that both printed forms share.

use serde_json::Value;

/// The result of one subcommand: the two forms of its report and the exit
/// status, 0 for a pass and 1 for findings.
pub struct Report {
    pub text: String,
    pub json: Value,
    pub findings: usize,
}

/// A run that could not be made: a wrong command line, an input that is
/// refused or a file that could not be read. The sentence is printable as
/// it is: whoever builds it has escaped every string it quotes.
#[derive(Debug)]
pub struct Refusal(pub String);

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

/// The beginning of a string, at most `limit` characters, and whether there
/// was more.
pub fn short(text: &str, limit: usize) -> (&str, bool) {
    match text.char_indices().nth(limit) {
        Some((at, _)) => (&text[..at], true),
        None => (text, false),
    }
}

/// [`escape`], cut to `limit` characters with a mark where it was cut.
pub fn escape_short(text: &str, limit: usize) -> String {
    match short(text, limit) {
        (head, true) => format!("{} [cut]", escape(head)),
        (whole, false) => escape(whole),
    }
}

/// `1 file`, `2 files`.
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// A JSON report, with every character other than a line feed, a space and
/// printable ASCII written as `\uXXXX`, one for each UTF-16 code unit. A
/// reader that parses it gets the same strings. The replacement cannot
/// damage the text: outside strings the serialiser writes only ASCII, and
/// inside a string it has already escaped U+0000 to U+001F.
pub fn json(value: &Value) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned());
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
    use super::{escape, escape_short, json};

    #[test]
    fn text_keeps_printable_ascii_only() {
        assert_eq!(escape("a b\\c"), "a b\\\\c");
        assert_eq!(
            escape("x\u{202e}\u{1b}\u{1f950}\n"),
            "x\\u{202e}\\u{1b}\\u{1f950}\\u{a}"
        );
        assert_eq!(
            escape_short("\u{e9}\u{e9}\u{e9}", 2),
            "\\u{e9}\\u{e9} [cut]"
        );
    }

    #[test]
    fn json_is_ascii_and_reads_back_the_same() {
        let value = serde_json::json!({ "odd\u{202e}": "\u{7f}\u{1f950}\"\\" });
        let printed = json(&value);
        assert!(printed.is_ascii());
        let read: serde_json::Value = serde_json::from_str(&printed).expect("JSON");
        assert_eq!(read, value);
    }
}
