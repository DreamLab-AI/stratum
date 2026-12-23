//! What may stand in a reference or in text an approver reads.

use url::Url;

/// The longest prompt reference, in bytes (AR13).
const MAX_REFERENCE: usize = 1024;
/// The longest result or run reference, in bytes (AR19).
const MAX_OUTPUT_REFERENCE: usize = 512;

/// An `https` URL with a host and no user information, at most
/// [`MAX_REFERENCE`] bytes of visible ASCII. The URL parser drops some white
/// space and control characters silently and reads `\` as `/`, so what it
/// would rewrite is refused before it sees it.
fn https(reference: &str) -> Option<Url> {
    let authority = reference
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    if reference.len() > MAX_REFERENCE
        || !reference.bytes().all(|b| b.is_ascii_graphic())
        || reference.contains('\\')
        || authority.is_empty()
        || authority.contains('@')
    {
        return None;
    }
    Url::parse(reference).ok()
}

/// The digest of an `https://…#sha256=<64 hex>` reference, as written.
pub(crate) fn digest_of(reference: &str) -> Option<&str> {
    https(reference)?;
    let (_, digest) = reference.split_once("#sha256=")?;
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}

/// Whether `reference` is a result reference: digest in lower case (AR19).
pub(crate) fn is_result_reference(reference: &str) -> bool {
    reference.len() <= MAX_OUTPUT_REFERENCE
        && digest_of(reference).is_some_and(|d| !d.bytes().any(|b| b.is_ascii_uppercase()))
}

/// Whether `reference` is a run reference (AR19).
pub(crate) fn is_run_reference(reference: &str) -> bool {
    reference.len() <= MAX_OUTPUT_REFERENCE && https(reference).is_some()
}

/// Whether `text` shows as what it holds (AR25): no control character, line or
/// paragraph separator, and nothing Unicode renders as nothing or uses to set
/// the direction of text (the format characters, the default-ignorable code
/// points and the blank Braille pattern U+2800). This also refuses emoji built
/// with a joiner or a variation selector.
pub(crate) fn is_plain(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(c,
                '\u{00AD}' | '\u{034F}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}'
                | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
                | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1345F}'
                | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}')
    })
}

/// Whether a title, card id or column id may not hold `c` (AR25).
///
/// Among what is refused are the tag characters, so the flags of England, Scotland and Wales and
/// some rare name variants (the supplementary variation selectors) are.
pub(crate) fn is_refused_request_char(c: char) -> bool {
    matches!(c,
        '\0'..='\u{001F}' | '\u{007F}'..='\u{009F}' | '\u{00AD}' | '\u{034F}'
        | '\u{061C}' | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{200B}'
        | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
        | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}')
}

/// Whether `text` holds at least one visible character (AR25): one that is not
/// white space, not [refused](is_refused_request_char), and not one that shows
/// nothing alone: U+200C, U+200D, the variation selectors U+FE00 to U+FE0F and
/// U+180B to U+180F, the object replacement U+FFFC, the hieroglyph blanks
/// U+13441 and U+13442, the Khitan filler U+16FE4 and the null note head
/// U+1D159. A combining mark counts.
pub(crate) fn has_visible_text(text: &str) -> bool {
    text.chars().any(|c| {
        !c.is_whitespace()
            && !is_refused_request_char(c)
            && !matches!(c,
                '\u{180B}'..='\u{180F}' | '\u{200C}'..='\u{200D}' | '\u{FE00}'..='\u{FE0F}'
                | '\u{FFFC}' | '\u{13441}'..='\u{13442}' | '\u{16FE4}' | '\u{1D159}')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AR25's list, written out so that the two can be compared.
    const REFUSED: &[(u32, u32)] = &[
        (0x0000, 0x001F),
        (0x007F, 0x009F),
        (0x00AD, 0x00AD),
        (0x034F, 0x034F),
        (0x061C, 0x061C),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x200B, 0x200B),
        (0x200E, 0x200F),
        (0x2028, 0x202E),
        (0x2060, 0x206F),
        (0x2800, 0x2800),
        (0x3164, 0x3164),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF0, 0xFFFB),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0000, 0xE0FFF),
    ];

    /// Allowed, but not text on their own.
    const UNSEEN: &[(u32, u32)] = &[
        (0x180B, 0x180F),
        (0x200C, 0x200D),
        (0xFE00, 0xFE0F),
        (0xFFFC, 0xFFFC),
        (0x13441, 0x13442),
        (0x16FE4, 0x16FE4),
        (0x1D159, 0x1D159),
    ];

    fn within(ranges: &[(u32, u32)], c: char) -> bool {
        ranges
            .iter()
            .any(|&(from, to)| (from..=to).contains(&u32::from(c)))
    }

    #[test]
    fn ar25_the_refused_characters_are_exactly_the_list() {
        for c in '\0'..=char::MAX {
            assert_eq!(
                is_refused_request_char(c),
                within(REFUSED, c),
                "U+{:04X}",
                u32::from(c)
            );
        }
    }

    #[test]
    fn ar25_one_character_is_visible_unless_it_is_space_refused_or_unseen() {
        for c in '\0'..=char::MAX {
            let visible = !c.is_whitespace() && !within(REFUSED, c) && !within(UNSEEN, c);
            assert_eq!(
                has_visible_text(c.encode_utf8(&mut [0; 4])),
                visible,
                "U+{:04X}",
                u32::from(c)
            );
        }
    }

    #[test]
    fn ar25_a_text_is_visible_if_any_of_it_is() {
        for unseen in [
            "",
            "   ",
            "\u{3000}",
            "\u{200d}\u{200c}",
            " \u{fe0f} \u{180b}",
            "\u{fffc} \u{13441}\u{16fe4}\u{1d159}",
        ] {
            assert!(!has_visible_text(unseen), "{unseen:?}");
        }
        for seen in ["Fix the gate", " x ", "\u{301}", "\u{200d}x", "\u{13440}"] {
            assert!(has_visible_text(seen), "{seen:?}");
        }
    }

    #[test]
    fn ar25_plain_text_holds_nothing_hidden() {
        for plain in ["Fix the gate", "Žluťoučký kůň — 3 €", "日本語 🎉", ""] {
            assert!(is_plain(plain), "{plain:?}");
        }
        for hidden in [
            '\0',
            '\t',
            '\n',
            '\r',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200d}',
            '\u{200e}',
            '\u{2028}',
            '\u{202e}',
            '\u{2066}',
            '\u{2069}',
            '\u{2800}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{fffb}',
            '\u{e0041}',
        ] {
            assert!(!is_plain(&format!("a{hidden}b")), "{hidden:?}");
        }
    }
}
