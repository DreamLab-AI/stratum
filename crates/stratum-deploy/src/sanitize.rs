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

#[cfg(test)]
mod tests {
    use super::escape;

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
