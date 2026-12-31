//! Text from a file somebody else can write, made safe to print.
//!
//! Catalogues, profiles, tool groups files, a member store's index and the
//! answers of a server all end up in messages. A control character among
//! them (ASCII, or U+007F to U+009F, which some terminals also obey) would
//! act on the terminal, and a line end would start a line of its own in a
//! log. These functions write them as escapes and leave all other text as
//! it is. The characters that change the direction of text (U+202A to U+202E,
//! U+2066 to U+2069) are not control characters and are left as they are.

use std::fmt::Write as _;

/// `text` with its control characters written as escapes, except line ends:
/// for text that is meant to have several lines.
pub(crate) fn escaped(text: &str) -> String {
    escape(text, |c| c.is_control() && c != '\n')
}

/// `text` with all its control characters written as escapes, line ends too.
pub(crate) fn escaped_line(text: &str) -> String {
    escape(text, char::is_control)
}

fn escape(text: &str, unsafe_to_print: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if unsafe_to_print(c) {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}

/// `e` with each message of its chain on one line.
pub(crate) fn one_line_error(e: &anyhow::Error) -> anyhow::Error {
    let mut causes = e
        .chain()
        .rev()
        .map(|cause| escaped_line(&cause.to_string()));
    let root = anyhow::Error::msg(causes.next().unwrap_or_default());
    causes.fold(root, anyhow::Error::context)
}

/// The error of the TOML parser: it quotes the line it stopped at, below
/// which its message can quote a value.
pub(crate) fn toml_error(e: &toml::de::Error) -> anyhow::Error {
    let shown = e
        .to_string()
        .replace(e.message(), &escaped_line(e.message()));
    anyhow::Error::msg(escaped(&shown))
}

/// `json` with U+007F to U+009F written as `\u` escapes, which JSON does not
/// ask for and `serde_json` leaves out. They can only stand inside strings,
/// so it reads back to the same value.
pub(crate) fn json_escaped(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(c, '\u{7f}'..='\u{9f}') {
            // Writing to a string cannot fail.
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every control character there is, in both ranges.
    fn controls() -> String {
        ('\0'..='\u{9f}').filter(|c| c.is_control()).collect()
    }

    #[test]
    fn every_control_character_is_escaped_and_nothing_else() {
        let all = controls();
        assert_eq!(all.chars().count(), 65);
        assert!(!escaped_line(&all).contains(char::is_control));
        assert_eq!(
            escaped(&all).chars().filter(|c| c.is_control()).count(),
            1,
            "only the line end is left"
        );
        assert_eq!(escaped_line("\u{9b}31m\u{1b}\n"), r"\u{9b}31m\u{1b}\n");
        let plain = r#"a "b" `c` \d é — 中"#;
        assert_eq!(escaped_line(plain), plain);
    }

    #[test]
    fn escaped_json_reads_back_to_the_same_value() {
        let value = serde_json::json!({ "é": controls(), "\u{9b}": ["\\\u{85}\""] });
        let json = json_escaped(&serde_json::to_string_pretty(&value).expect("json"));
        assert!(!json.contains(|c: char| c.is_control() && c != '\n'));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).expect("valid JSON"),
            value
        );
    }
}
