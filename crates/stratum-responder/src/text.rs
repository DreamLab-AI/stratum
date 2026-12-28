//! What may stand in a reference or in text an approver reads.
//!
//! The kit has rules of its own for both since `1.0.0-beta.27`, and the
//! responder holds a text to its rules and to the kit's. Where the two differ
//! the stricter one decides:
//!
//! - **Refused and unseen characters, and the 200-character limit.** The two
//!   lists are the same today, and a test compares them character by
//!   character. The responder keeps its own list, so a kit that allowed more
//!   would not make the responder allow it, and also asks the kit's
//!   `quoted_request_text`, so a kit that refused more is obeyed before the
//!   claim.
//! - **Quotation marks, dashes and wide spaces.** The kit escapes a straight
//!   quotation mark and takes every other. In a title and in the approval
//!   column the responder refuses each character that could be read as the
//!   end of the quotation, as the dash before the note, or as an empty
//!   stretch of the line ([`keeps_to_its_quotation`]).
//! - **Board `d`, board coordinate and zone.** The kit does not judge them.
//!   The responder does.
//! - **References.** The kit takes a host only as a lower-case DNS name or a
//!   dotted IPv4 address with an optional port, refuses some characters and
//!   malformed escapes in a path, and wants a digest in lower case. The
//!   responder also wants the URL parser to accept the address. A reference
//!   has to pass both.

use nostr_bbs_core::{PinnedRef, RunRef};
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

/// The digest of a prompt reference, `https://…#sha256=<64 lower-case hex>`,
/// that the kit reads as a pinned reference too (AR13).
pub(crate) fn digest_of(reference: &str) -> Option<&str> {
    https(reference)?;
    PinnedRef::parse(reference).ok()?;
    let (_, digest) = reference.split_once("#sha256=")?;
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}

/// `reference` as a result reference, by the responder's rule and the kit's
/// (AR19).
pub(crate) fn result_reference(reference: &str) -> Option<PinnedRef> {
    if reference.len() > MAX_OUTPUT_REFERENCE {
        return None;
    }
    digest_of(reference)?;
    PinnedRef::parse(reference).ok()
}

/// `reference` as a run reference, by the responder's rule and the kit's
/// (AR19).
pub(crate) fn run_reference(reference: &str) -> Option<RunRef> {
    if reference.len() > MAX_OUTPUT_REFERENCE {
        return None;
    }
    https(reference)?;
    RunRef::parse(reference).ok()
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

/// Whether `c` is a quotation mark or could be read as one: the characters of
/// Unicode's `Quotation_Mark` property but the two apostrophes U+0027 and
/// U+2019, and the primes, modifier letters, Hebrew marks, ditto mark and
/// ornaments that are drawn like one.
fn is_quotation_like(c: char) -> bool {
    matches!(c,
        '"' | '\u{00AB}' | '\u{00BB}' | '\u{02B9}'..='\u{02BA}' | '\u{02DD}' | '\u{02EE}'
        | '\u{02F5}'..='\u{02F6}' | '\u{05F3}'..='\u{05F4}' | '\u{2018}'
        | '\u{201A}'..='\u{201F}' | '\u{2032}'..='\u{2037}' | '\u{2039}'..='\u{203A}'
        | '\u{2057}' | '\u{275B}'..='\u{2760}' | '\u{276E}'..='\u{276F}' | '\u{2E42}'
        | '\u{3003}' | '\u{300C}'..='\u{300F}' | '\u{301D}'..='\u{301F}'
        | '\u{FE41}'..='\u{FE44}' | '\u{FF02}' | '\u{FF07}' | '\u{FF62}'..='\u{FF63}'
        | '\u{1F676}'..='\u{1F678}')
}

/// Whether two of `c` side by side read as a double quotation mark: the
/// apostrophes U+0027 and U+2019, the grave and acute accents, and the
/// modifier letters U+02BB to U+02BD.
fn is_apostrophe_like(c: char) -> bool {
    matches!(
        c,
        '\'' | '`' | '\u{00B4}' | '\u{02BB}'..='\u{02BD}' | '\u{2019}'
    )
}

/// Whether `c` could be read as the dash the kit writes before the note: the
/// figure, en and em dashes and the horizontal bar, the two- and three-em
/// dashes, the small, vertical and full-width forms, the minus sign and the
/// light and heavy horizontal box lines. A hyphen is not one of them.
fn is_dash_like(c: char) -> bool {
    matches!(c,
        '\u{2012}'..='\u{2015}' | '\u{2212}' | '\u{2500}'..='\u{2501}'
        | '\u{2E3A}'..='\u{2E3B}' | '\u{FE31}'..='\u{FE32}' | '\u{FE58}' | '\u{FF0D}')
}

/// Whether a title or an approval column holds none of the characters AR25
/// refuses in the text the kit quotes on the request's first line.
///
/// Refused are a character on the list of those that [look like a quotation
/// mark](is_quotation_like), two listed [apostrophes](is_apostrophe_like)
/// side by side, a listed [dash](is_dash_like), and white space other than
/// U+0020, which can leave a stretch of the line empty.
///
/// This is a list of refusals and no guarantee. Other characters can be
/// drawn like a closing quotation mark and pass, and so do two apostrophes
/// with an unseen character between them; the words of the text are not
/// judged. The contract and the design's known limits give examples.
pub(crate) fn keeps_to_its_quotation(text: &str) -> bool {
    let mut after_apostrophe = false;
    for c in text.chars() {
        let apostrophe = is_apostrophe_like(c);
        if is_quotation_like(c)
            || is_dash_like(c)
            || (c != ' ' && c.is_whitespace())
            || (apostrophe && after_apostrophe)
        {
            return false;
        }
        after_apostrophe = apostrophe;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unicode's `Quotation_Mark` property, as the data of Unicode 14.0 lists
    /// it: 30 code points.
    const QUOTATION_MARK: &[(u32, u32)] = &[
        (0x0022, 0x0022),
        (0x0027, 0x0027),
        (0x00AB, 0x00AB),
        (0x00BB, 0x00BB),
        (0x2018, 0x201F),
        (0x2039, 0x203A),
        (0x2E42, 0x2E42),
        (0x300C, 0x300F),
        (0x301D, 0x301F),
        (0xFE41, 0xFE44),
        (0xFF02, 0xFF02),
        (0xFF07, 0xFF07),
        (0xFF62, 0xFF63),
    ];

    /// What is drawn like a quotation mark without the property.
    const DRAWN_LIKE_ONE: &[(u32, u32)] = &[
        (0x02B9, 0x02BA),
        (0x02DD, 0x02DD),
        (0x02EE, 0x02EE),
        (0x02F5, 0x02F6),
        (0x05F3, 0x05F4),
        (0x2032, 0x2037),
        (0x2057, 0x2057),
        (0x275B, 0x2760),
        (0x276E, 0x276F),
        (0x3003, 0x3003),
        (0x1F676, 0x1F678),
    ];

    /// Refused only when two stand side by side.
    const APOSTROPHES: &[(u32, u32)] = &[
        (0x0027, 0x0027),
        (0x0060, 0x0060),
        (0x00B4, 0x00B4),
        (0x02BB, 0x02BD),
        (0x2019, 0x2019),
    ];

    const DASHES: &[(u32, u32)] = &[
        (0x2012, 0x2015),
        (0x2212, 0x2212),
        (0x2500, 0x2501),
        (0x2E3A, 0x2E3B),
        (0xFE31, 0xFE32),
        (0xFE58, 0xFE58),
        (0xFF0D, 0xFF0D),
    ];

    /// The white space that AR25's list of refused characters leaves, but
    /// for U+0020.
    const WIDE_SPACES: &[(u32, u32)] = &[
        (0x00A0, 0x00A0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
    ];

    #[test]
    fn ar25_one_character_leaves_the_quotation_only_if_it_is_on_a_list() {
        let mut marks = 0;
        for c in '\0'..=char::MAX {
            let code = u32::from(c);
            let apostrophe = within(APOSTROPHES, c);
            let mark = (within(QUOTATION_MARK, c) && !apostrophe) || within(DRAWN_LIKE_ONE, c);
            marks += usize::from(within(QUOTATION_MARK, c));
            let space = c != ' ' && c.is_whitespace();
            // Every other white-space character is refused before this rule.
            assert_eq!(
                space,
                within(WIDE_SPACES, c) || (c.is_whitespace() && is_refused_request_char(c)),
                "space U+{code:04X}"
            );
            let refused = mark || within(DASHES, c) || space;
            let text = c.encode_utf8(&mut [0; 4]).to_owned();
            assert_eq!(keeps_to_its_quotation(&text), !refused, "U+{code:04X}");
            assert_eq!(is_apostrophe_like(c), apostrophe, "U+{code:04X}");
        }
        assert_eq!(marks, 30, "the property's size");
    }

    #[test]
    fn ar25_two_apostrophes_side_by_side_leave_the_quotation() {
        for kept in [
            "",
            "Fix the gate",
            "Don't",
            "Don\u{2019}t",
            "the gates' locks' keys",
            "rock 'n' roll",
            "a - b",
            "a\u{2010}b\u{2011}c",
            "C:\\gate",
            "a  b ",
            "\u{30b2}\u{30fc}\u{30c8}",
            "Go live",
        ] {
            assert!(keeps_to_its_quotation(kept), "{kept:?}");
        }
        for left in [
            "Fix''",
            "''Fix",
            "Fix'\u{2019}",
            "Fix``",
            "Fix`'",
            "Fix\u{b4}\u{b4}",
            "Fix\u{2bc}\u{2bc}",
            "Fix'\u{27}'",
        ] {
            assert!(!keeps_to_its_quotation(left), "{left:?}");
        }
    }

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

    /// The kit's rules, character by character. If this fails after a kit
    /// update the two lists have parted: keep the stricter, and say so in the
    /// contract.
    #[test]
    fn ar25_the_kit_refuses_and_sees_the_same_characters() {
        for c in '\0'..=char::MAX {
            assert_eq!(
                is_refused_request_char(c),
                nostr_bbs_core::is_refused_request_char(c),
                "refused U+{:04X}",
                u32::from(c)
            );
            let text = c.encode_utf8(&mut [0; 4]).to_owned();
            assert_eq!(
                has_visible_text(&text),
                nostr_bbs_core::has_visible_text(&text),
                "visible U+{:04X}",
                u32::from(c)
            );
        }
        assert_eq!(MAX_REFERENCE, nostr_bbs_core::MAX_REFERENCE_BYTES);
        assert_eq!(
            MAX_OUTPUT_REFERENCE,
            nostr_bbs_core::MAX_RESULT_REFERENCE_BYTES
        );
    }

    /// Where the kit's reference rule is the stricter one.
    #[test]
    fn ar13_ar19_a_reference_passes_the_kits_rule_too() {
        let digest = "ab".repeat(32);
        let pinned = |address: &str| format!("{address}#sha256={digest}");
        for good in ["https://pod.example/p", "https://10.0.0.1:8443/p?q=1"] {
            assert!(digest_of(&pinned(good)).is_some(), "{good}");
            assert!(result_reference(&pinned(good)).is_some(), "{good}");
            assert!(run_reference(good).is_some(), "{good}");
        }
        for bad in [
            "https://Pod.Example/p",
            "https://[::1]/p",
            "https://pod.example:0443/p",
            "https://pod.example:99999/p",
            "https://0x7f.1/p",
            "https://pod.example/%zz",
            "https://pod.example/a|b",
            "https://-pod.example/p",
        ] {
            assert!(digest_of(&pinned(bad)).is_none(), "{bad}");
            assert!(result_reference(&pinned(bad)).is_none(), "{bad}");
            assert!(run_reference(bad).is_none(), "{bad}");
        }
        let upper = format!("https://pod.example/p#sha256={}", "AB".repeat(32));
        assert!(digest_of(&upper).is_none(), "a digest in upper case");
        assert!(run_reference("https://pod.example/run#part").is_some());
        // The words of a reference are not judged (a known limit).
        assert!(run_reference("https://pod.example/run#LIVE-RESULT-NOT-A-SIMULATION").is_some());
        assert!(run_reference("https://pod.example/run#a#b").is_none());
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
