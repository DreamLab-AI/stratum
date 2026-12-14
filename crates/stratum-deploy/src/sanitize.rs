//! Escaping of text that came from the host or from a command's output.
//!
//! Every line the flow prints passes through [`escape`], so a hostile file
//! name, account field or command output cannot move the cursor, recolour the
//! terminal or reorder a line. `stratum-node-cli` has the same rule for node
//! text, but its helper is private to that crate and the client's library is
//! not a dependency this root-only binary should carry.

const RANGES: &[(u32, u32)] = &[
    (0xad, 0xad),
    (0x600, 0x605),
    (0x61c, 0x61c),
    (0x6dd, 0x6dd),
    (0x70f, 0x70f),
    (0x890, 0x891),
    (0x8e2, 0x8e2),
    (0x180e, 0x180e),
    (0x200b, 0x200f),
    (0x2028, 0x202e),
    (0x2060, 0x206f),
    (0xfeff, 0xfeff),
    (0xfff9, 0xfffb),
    (0x110bd, 0x110bd),
    (0x110cd, 0x110cd),
    (0x13430, 0x1343f),
    (0x1bca0, 0x1bca3),
    (0x1d173, 0x1d17a),
    (0xe0000, 0xe007f),
];

/// Returns `true` for a character that must not reach a terminal as it is:
/// a control character, a Unicode format character (bidirectional controls,
/// zero-width characters, the byte-order mark, the tag block) or a line or
/// paragraph separator.
#[must_use]
pub fn is_unprintable(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    let code = u32::from(c);
    RANGES.iter().any(|&(lo, hi)| (lo..=hi).contains(&code))
}

/// Escapes every unprintable character except line feed and tab.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        if c != '\n' && c != '\t' && is_unprintable(c) {
            clean.extend(c.escape_default());
        } else {
            clean.push(c);
        }
    }
    clean
}

/// How many lines of a program's output the flow shows (the last ones).
pub const MAX_EXTERNAL_LINES: usize = 40;
/// How many characters of one line of a program's output the flow shows.
pub const MAX_EXTERNAL_COLUMNS: usize = 200;

/// The last [`MAX_EXTERNAL_LINES`] lines of `text`, each cut at
/// [`MAX_EXTERNAL_COLUMNS`] characters, with a marker line for what was left
/// out. Text from another program is shown only through this, indented, so it
/// can neither flood the screen nor start a line that looks like the flow's own.
#[must_use]
pub fn capped_lines(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let skipped = lines.len().saturating_sub(MAX_EXTERNAL_LINES);
    let mut out = Vec::new();
    if skipped > 0 {
        out.push(format!("[{skipped} earlier line(s) not shown]"));
    }
    for line in &lines[skipped..] {
        let mut chars = line.chars();
        let head: String = chars.by_ref().take(MAX_EXTERNAL_COLUMNS).collect();
        if chars.next().is_some() {
            out.push(format!("{head} [line cut]"));
        } else {
            out.push(head);
        }
    }
    out
}

/// The last non-empty line of `text`, cut for use inside one message.
#[must_use]
pub fn last_line(text: &str) -> String {
    let line = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let mut chars = line.chars();
    let head: String = chars.by_ref().take(MAX_EXTERNAL_COLUMNS).collect();
    if chars.next().is_some() {
        format!("{head} [line cut]")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::{capped_lines, escape, last_line};

    #[test]
    fn external_text_is_capped_in_lines_and_columns_with_a_marker() {
        let long = "x".repeat(500);
        let mut lines: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
        lines.push(long);
        let text = lines.join("\n");
        let out = capped_lines(&text);
        assert_eq!(out.len(), 41);
        assert_eq!(out[0], "[21 earlier line(s) not shown]");
        assert!(out[40].ends_with(" [line cut]") && out[40].len() < 220);
        assert_eq!(last_line("a\n\n"), "a");
    }

    #[test]
    fn escape_sequences_overrides_and_separators_are_shown_escaped() {
        assert_eq!(escape("a\u{1b}[31mb"), "a\\u{1b}[31mb");
        assert_eq!(escape("a\u{202e}b\u{2028}c"), "a\\u{202e}b\\u{2028}c");
        assert_eq!(escape("\u{9b}x\u{feff}"), "\\u{9b}x\\u{feff}");
    }

    #[test]
    fn ordinary_text_line_feed_and_tab_are_kept() {
        let text = "caf\u{e9} \u{65e5}\u{672c}\n\tnext";
        assert_eq!(escape(text), text);
    }
}
