//! The WCAG 2.2 contrast ratio of pairs of sRGB colours.
//!
//! The arithmetic is the definitions of "relative luminance" and "contrast
//! ratio" in WCAG 2.2 (W3C Recommendation, 12 December 2024,
//! <https://www.w3.org/TR/2024/REC-WCAG22-20241212/>):
//!
//! - each 8-bit channel `C8` is scaled to `c = C8 / 255` and made linear:
//!   `c / 12.92` if `c <= 0.04045`, otherwise `((c + 0.055) / 1.055) ^ 2.4`;
//! - `L = 0.2126 R + 0.7152 G + 0.0722 B` over the linear channels;
//! - the ratio is `(L1 + 0.05) / (L2 + 0.05)`, `L1` being the lighter.
//!
//! Everything is computed in `f64`. A pass or a fail is decided on the ratio
//! as computed, never on the printed one, and the printed ratio is cut to
//! two decimal places and never rounded up, so that 4.4999 is printed as
//! 4.49 and fails 4.5:1.
//!
//! The input is the pairs format of the `design-audit` skill: one pair to a
//! line, `FOREGROUND BACKGROUND [LABEL...]`, fields separated by spaces or
//! tabs, blank lines and lines whose first character is a semicolon skipped.
//! Only `#rgb` and `#rrggbb` are colours here. Any other line is reported as
//! unchecked and is never a pass.

use crate::is_unprintable;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::fmt::Write as _;

/// The most input read, in bytes, from standard input or from arguments.
pub(crate) const INPUT_LIMIT: usize = 1 << 20;
/// The most pair lines accepted in one run.
pub(crate) const PAIR_LIMIT: usize = 10_000;

/// Success criterion 1.4.3 Contrast (Minimum): text.
pub(crate) const TEXT: f64 = 4.5;
/// Success criterion 1.4.3: large-scale text.
pub(crate) const LARGE_TEXT: f64 = 3.0;
/// Success criterion 1.4.11 Non-text Contrast.
pub(crate) const NON_TEXT: f64 = 3.0;

/// The header of the table, and the line that follows it when no pair was
/// read. Both are the words of the awk script this replaces.
const HEADER: &str = "ratio\ttext\tlarge\tnon-text\tfg\tbg\tlabel\n";
/// Said, in every form of the output, when the input held no pair.
pub(crate) const NOTHING: &str = "nothing checked: no colour pair was read";

/// `#rgb` or `#rrggbb` as three 8-bit channels; nothing for any other text.
///
/// The digits are ASCII hexadecimal in either case. A value with alpha
/// (`#rgba`, `#rrggbbaa`), a colour name and a functional notation are not
/// read: the answer for them would depend on what is behind the colour or
/// on a conversion this command does not make.
///
/// ```text
/// #abc     -> [0xaa, 0xbb, 0xcc]
/// #1B2a3A  -> [0x1b, 0x2a, 0x3a]
/// #abcd    -> nothing
/// ```
pub(crate) fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?.as_bytes();
    let nibble = |byte: u8| -> Option<u8> {
        // `to_digit(16)` answers 0 to 15, which always fits.
        char::from(byte)
            .to_digit(16)
            .and_then(|digit| u8::try_from(digit).ok())
    };
    let mut rgb = [0u8; 3];
    match digits.len() {
        3 => {
            for (channel, &digit) in rgb.iter_mut().zip(digits) {
                // One digit stands for itself twice: `a` is `aa`, 0xa * 17.
                *channel = nibble(digit)? * 17;
            }
        }
        6 => {
            let (twos, _) = digits.as_chunks::<2>();
            for (channel, [high, low]) in rgb.iter_mut().zip(twos) {
                *channel = nibble(*high)? * 16 + nibble(*low)?;
            }
        }
        _ => return None,
    }
    Some(rgb)
}

/// One 8-bit sRGB channel as linear light, 0.0 to 1.0.
pub(crate) fn linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The relative luminance of a colour: 0.0 for black, 1.0 for white.
pub(crate) fn luminance(rgb: [u8; 3]) -> f64 {
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// The contrast ratio of two colours, from 1.0 to 21.0. The order of the
/// two does not matter.
pub(crate) fn ratio(one: [u8; 3], other: [u8; 3]) -> f64 {
    let (one, other) = (luminance(one), luminance(other));
    let (lighter, darker) = if one >= other {
        (one, other)
    } else {
        (other, one)
    };
    (lighter + 0.05) / (darker + 0.05)
}

/// A ratio cut to two decimal places, for printing. It is never more than
/// the ratio given, so a printed 4.50 is a ratio of at least 4.5.
pub(crate) fn cut(ratio: f64) -> f64 {
    let hundredths = (ratio * 100.0).trunc();
    // The product can round up to a whole number the ratio has not reached.
    if hundredths / 100.0 > ratio {
        (hundredths - 1.0) / 100.0
    } else {
        hundredths / 100.0
    }
}

/// Why a line was not computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unchecked {
    /// The line has one field.
    NoBackground,
    /// The first field is not `#rgb` or `#rrggbb`.
    Foreground,
    /// The second field is not `#rgb` or `#rrggbb`.
    Background,
}

impl Unchecked {
    /// The reason in words, for the JSON report.
    fn reason(self) -> &'static str {
        match self {
            Self::NoBackground => "the line has no background colour",
            Self::Foreground => "the foreground is not #rgb or #rrggbb",
            Self::Background => "the background is not #rgb or #rrggbb",
        }
    }
}

/// One line of the input that is neither blank nor a comment.
#[derive(Debug, PartialEq)]
pub(crate) struct Pair<'a> {
    /// The line's number in the input, from 1.
    pub(crate) line: usize,
    /// The first field, as written.
    pub(crate) foreground: &'a str,
    /// The second field, as written; empty when the line has one field.
    pub(crate) background: &'a str,
    /// The remaining fields, joined by single spaces.
    pub(crate) label: String,
    /// The contrast ratio as computed, or why there is none.
    pub(crate) ratio: Result<f64, Unchecked>,
}

/// Read the pairs of an input. Lines end at a line feed; fields are divided
/// by spaces and tabs and by nothing else, so a carriage return stays in
/// its field and the line is reported as unchecked.
///
/// Refused: more than [`PAIR_LIMIT`] pair lines. The caller bounds the
/// input's size.
pub(crate) fn read(text: &str) -> Result<Vec<Pair<'_>>> {
    let mut pairs = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let mut fields = line.split([' ', '\t']).filter(|field| !field.is_empty());
        let Some(foreground) = fields.next() else {
            continue;
        };
        if foreground.starts_with(';') {
            continue;
        }
        ensure!(
            pairs.len() < PAIR_LIMIT,
            "the input holds more than {PAIR_LIMIT} pairs"
        );
        let background = fields.next().unwrap_or("");
        let label = fields.collect::<Vec<_>>().join(" ");
        let ratio = if background.is_empty() {
            Err(Unchecked::NoBackground)
        } else {
            match (parse_colour(foreground), parse_colour(background)) {
                (None, _) => Err(Unchecked::Foreground),
                (_, None) => Err(Unchecked::Background),
                (Some(one), Some(other)) => Ok(ratio(one, other)),
            }
        };
        pairs.push(Pair {
            line: index + 1,
            foreground,
            background,
            label,
            ratio,
        });
    }
    Ok(pairs)
}

/// Text from the input, safe to print in a table: each character that
/// [`is_unprintable`] is written as `\u{...}`, and the rest as it is.
/// The awk script prints all of them as given.
pub(crate) fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_unprintable(c) {
            let _ = write!(out, "{}", c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// `pass` or `FAIL` for one threshold, on the ratio as computed.
fn verdict(ratio: f64, floor: f64) -> &'static str {
    if ratio >= floor {
        "pass"
    } else {
        "FAIL"
    }
}

/// The tab-separated table: a header, one line for each pair, and a last
/// line saying so when there was no pair.
///
/// The columns are `ratio`, `text`, `large`, `non-text`, `fg`, `bg` and
/// `label`. A line that was not computed has `unchecked` and three hyphens
/// in the first four.
pub(crate) fn table(pairs: &[Pair]) -> String {
    let mut out = String::from(HEADER);
    for pair in pairs {
        let _ = match pair.ratio {
            Ok(ratio) => write!(
                out,
                "{:.2}\t{}\t{}\t{}",
                cut(ratio),
                verdict(ratio, TEXT),
                verdict(ratio, LARGE_TEXT),
                verdict(ratio, NON_TEXT)
            ),
            Err(_) => write!(out, "unchecked\t-\t-\t-"),
        };
        let _ = writeln!(
            out,
            "\t{}\t{}\t{}",
            printable(pair.foreground),
            printable(pair.background),
            printable(&pair.label)
        );
    }
    if pairs.is_empty() {
        out.push_str(NOTHING);
        out.push('\n');
    }
    out
}

/// The JSON report: the three thresholds, how many pairs were computed and
/// how many were not, and every pair in input order. A pair that was not
/// computed has `null` for its ratio and its three verdicts and a `reason`.
/// The strings are the input's own; the caller prints the report with
/// `json_text`, which escapes what cannot be seen.
pub(crate) fn report(pairs: &[Pair]) -> Value {
    let rows: Vec<Value> = pairs
        .iter()
        .map(|pair| {
            let (ratio, text, large, non_text, reason) = match pair.ratio {
                Ok(ratio) => (
                    json!(cut(ratio)),
                    json!(ratio >= TEXT),
                    json!(ratio >= LARGE_TEXT),
                    json!(ratio >= NON_TEXT),
                    Value::Null,
                ),
                Err(why) => (
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    json!(why.reason()),
                ),
            };
            json!({
                "line": pair.line,
                "foreground": pair.foreground,
                "background": pair.background,
                "label": pair.label,
                "ratio": ratio,
                "text": text,
                "large_text": large,
                "non_text": non_text,
                "reason": reason,
            })
        })
        .collect();
    let unchecked = unchecked_lines(pairs).len();
    json!({
        "thresholds": {"text": TEXT, "large_text": LARGE_TEXT, "non_text": NON_TEXT},
        "checked": pairs.len() - unchecked,
        "unchecked": unchecked,
        "pairs": rows,
    })
}

/// The input line numbers of the pairs that were not computed.
pub(crate) fn unchecked_lines(pairs: &[Pair]) -> Vec<usize> {
    pairs
        .iter()
        .filter(|pair| pair.ratio.is_err())
        .map(|pair| pair.line)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Within a few units in the last place of a value near 1.
    fn close(got: f64, want: f64) -> bool {
        (got - want).abs() <= 1e-12 * want.abs().max(1.0)
    }

    fn colour(text: &str) -> [u8; 3] {
        parse_colour(text).unwrap_or_else(|| panic!("{text} is a colour"))
    }

    #[test]
    fn three_and_six_digits_in_either_case_are_read() {
        assert_eq!(parse_colour("#000"), Some([0, 0, 0]));
        assert_eq!(parse_colour("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_colour("#abc"), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(parse_colour("#ABC"), parse_colour("#aabbcc"));
        assert_eq!(parse_colour("#1B2a3A"), Some([0x1b, 0x2a, 0x3a]));
        assert_eq!(parse_colour("#0a0B0c"), Some([10, 11, 12]));
    }

    #[test]
    fn nothing_else_is_a_colour() {
        for text in [
            "",
            "#",
            "fff",
            "ffffff",
            "#ff",
            "#ffff",
            "#fffff",
            "#fffffff",
            "#ffffff80",
            "#ggg",
            "#12345g",
            "#+12",
            "#-1-1-1",
            "#fff,",
            "##fff",
            " #fff",
            "#fff ",
            "red",
            "transparent",
            "rgb(0,0,0)",
            "rgb(0 0 0 / 50%)",
            "hsl(0,0%,0%)",
            "oklch(0.5 0.1 20)",
            "0x000000",
            "\u{feff}#fff",
            "#fff\r",
            "#ééé",
            "#ｆｆｆ",
            "#٠٠٠",
        ] {
            assert_eq!(parse_colour(text), None, "{text:?}");
        }
    }

    /// The values are the definition worked by hand and with 50-digit
    /// arithmetic (mpmath), not with this code.
    #[test]
    fn channels_are_made_linear_by_the_two_branches() {
        assert_eq!(linear(0), 0.0);
        assert_eq!(linear(255), 1.0);
        // 10/255 = 0.03921... is at or below 0.04045: the linear branch.
        assert!(close(linear(10), 10.0 / 255.0 / 12.92));
        assert!(close(linear(10), 0.003_035_269_835_488_375));
        assert!(close(linear(1), 0.000_303_526_983_548_837_5));
        // 11/255 = 0.04313... is above it: the power branch.
        assert!(close(linear(11), 0.003_346_535_763_899_158_5));
        assert!(close(linear(128), 0.215_860_500_113_899_16));
        assert!(close(linear(119), 0.184_474_994_500_440_9));
        // The two branches meet without a step between 10 and 11.
        assert!(linear(10) < linear(11));
        assert!((1..=255u8).all(|v| linear(v - 1) < linear(v)));
    }

    #[test]
    fn luminance_weighs_the_channels() {
        assert_eq!(luminance([0, 0, 0]), 0.0);
        assert!(close(luminance([255, 255, 255]), 1.0));
        assert!(close(luminance([255, 0, 0]), 0.2126));
        assert!(close(luminance([0, 255, 0]), 0.7152));
        assert!(close(luminance([0, 0, 255]), 0.0722));
        assert!(close(luminance(colour("#777")), 0.184_474_994_500_440_9));
        assert!(close(
            luminance(colour("#1b2a3a")),
            0.021_944_287_323_186_42
        ));
    }

    #[test]
    fn ratios_agree_with_values_derived_apart() {
        for (one, other, want) in [
            ("#000", "#fff", 21.0),
            ("#000000", "#FFFFFF", 21.0),
            ("#1b2a3a", "#ffffff", 14.594_626_468_161_606),
            ("#5f6b7a", "#ffffff", 5.425_395_752_048_129),
            ("#ffffff", "#1d5fa8", 6.452_492_278_637_789),
            ("#6b7280", "#fff", 4.834_490_081_424_353),
            ("#2563eb", "#fff", 5.168_555_560_022_561),
            ("#777", "#fff", 4.478_089_453_577_215_6),
            ("#767676", "#fff", 4.542_224_959_605_254),
            ("#949494", "#fff", 3.033_469_825_738_476),
            ("#959595", "#fff", 2.995_346_135_708_812),
            ("#010101", "#000", 1.006_070_539_670_976_8),
        ] {
            let got = ratio(colour(one), colour(other));
            assert!(close(got, want), "{one} on {other}: {got} is not {want}");
            assert_eq!(
                got.to_bits(),
                ratio(colour(other), colour(one)).to_bits(),
                "{one} and {other} in the other order"
            );
        }
    }

    #[test]
    fn equal_colours_are_one_to_one() {
        for text in ["#000", "#fff", "#777", "#1b2a3a", "#0a0b0c"] {
            assert_eq!(ratio(colour(text), colour(text)), 1.0, "{text}");
        }
    }

    #[test]
    fn every_grey_on_white_and_black_stays_within_one_and_twenty_one() {
        for v in 0..=255u8 {
            for edge in [[0u8; 3], [255u8; 3]] {
                let got = ratio([v; 3], edge);
                assert!((1.0..=21.000_000_000_001).contains(&got), "{v}: {got}");
            }
        }
    }

    #[test]
    fn the_thresholds_are_decided_on_the_unrounded_ratio() {
        // 4.478 would print as 4.48 if rounded; it is cut to 4.47 and fails.
        let below = ratio(colour("#777"), colour("#fff"));
        assert!((LARGE_TEXT..TEXT).contains(&below));
        assert_eq!(format!("{:.2}", cut(below)), "4.47");
        let above = ratio(colour("#767676"), colour("#fff"));
        assert!(above >= TEXT);
        assert_eq!(format!("{:.2}", cut(above)), "4.54");
        let pass = ratio(colour("#949494"), colour("#fff"));
        assert!((NON_TEXT..TEXT).contains(&pass));
        assert_eq!(format!("{:.2}", cut(pass)), "3.03");
        // 2.9953 would print as 3.00 if rounded; it is cut to 2.99 and fails.
        let fail = ratio(colour("#959595"), colour("#fff"));
        assert!(fail < LARGE_TEXT);
        assert_eq!(format!("{:.2}", cut(fail)), "2.99");
    }

    #[test]
    fn a_cut_ratio_is_never_more_than_the_ratio() {
        for (given, printed) in [
            (4.5, "4.50"),
            (4.5_f64.next_down(), "4.49"),
            (4.499_999, "4.49"),
            (4.495, "4.49"),
            (4.999_999_999, "4.99"),
            (3.0_f64.next_down(), "2.99"),
            (3.0, "3.00"),
            (2.999, "2.99"),
            (1.0, "1.00"),
            (20.999_999_999_999_996, "20.99"),
            (21.0, "21.00"),
            (21.000_000_000_000_004, "21.00"),
        ] {
            let got = cut(given);
            assert!(got <= given, "{given}: cut to {got}");
            assert_eq!(format!("{got:.2}"), printed, "{given}");
        }
        // Every hundredth from 1.00 to 21.00, and the value just under it.
        for hundredth in 100..=2100u32 {
            let exact = f64::from(hundredth) / 100.0;
            assert!(cut(exact) <= exact);
            let under = exact.next_down();
            assert!(cut(under) <= under);
            assert!(cut(under) < exact, "{under} printed as {exact}");
        }
    }

    #[test]
    fn black_on_white_prints_as_twenty_one() {
        let got = ratio([0; 3], [255; 3]);
        assert_eq!(format!("{:.2}", cut(got)), "21.00", "{got}");
    }

    fn only(text: &str) -> Pair<'_> {
        let mut pairs = read(text).expect("within the limits");
        assert_eq!(pairs.len(), 1, "{text:?}");
        pairs.remove(0)
    }

    #[test]
    fn lines_are_read_as_the_pairs_format_says() {
        let text =
            "\n  \t \n; a comment\n  ; indented\n#000 #fff\n\t#fff\t #000  one   two\tthree \n";
        let pairs = read(text).expect("within the limits");
        assert_eq!(pairs.len(), 2);
        assert_eq!(
            (pairs[0].line, pairs[0].foreground, pairs[0].background),
            (5, "#000", "#fff")
        );
        assert_eq!(pairs[0].label, "");
        assert_eq!(pairs[1].line, 6);
        assert_eq!(pairs[1].label, "one two three");
        assert!(pairs.iter().all(|pair| pair.ratio.is_ok()));
        // A semicolon later in the line is part of the label.
        assert_eq!(only("#000 #fff a; b").label, "a; b");
        // The last line needs no line feed.
        assert!(only("#000 #fff").ratio.is_ok());
    }

    #[test]
    fn malformed_lines_are_unchecked_and_never_a_pass() {
        for (line, why) in [
            ("#fff", Unchecked::NoBackground),
            ("#fff ", Unchecked::NoBackground),
            ("red #fff", Unchecked::Foreground),
            ("#fff red", Unchecked::Background),
            ("red blue", Unchecked::Foreground),
            ("#ffffff80 #000", Unchecked::Foreground),
            ("#000 #fff8", Unchecked::Background),
            ("rgb(0,0,0) #fff", Unchecked::Foreground),
            ("rgb(0, 0, 0) #fff", Unchecked::Foreground),
            ("#fff, #000", Unchecked::Foreground),
            ("#fff #000,", Unchecked::Background),
            ("#fff,#000", Unchecked::NoBackground),
            ("#ggg #000", Unchecked::Foreground),
            ("#12 #000", Unchecked::Foreground),
            ("\u{feff}#fff #000", Unchecked::Foreground),
            ("#fff #000\r", Unchecked::Background),
            ("#fff\r#000 label", Unchecked::Foreground),
            ("#fff\u{a0}#000", Unchecked::NoBackground),
            ("#fff\u{b}#000 x", Unchecked::Foreground),
            ("fg bg #000 #fff", Unchecked::Foreground),
            ("pairs.txt", Unchecked::NoBackground),
        ] {
            let pair = only(line);
            assert_eq!(pair.ratio, Err(why), "{line:?}");
            let printed = table(&[pair]);
            assert!(!printed.contains("pass"), "{line:?}: {printed}");
            assert!(printed.contains("unchecked\t-\t-\t-\t"), "{line:?}");
        }
    }

    #[test]
    fn the_table_is_the_awk_script_s() {
        let pairs = read("#1b2a3a #ffffff body text on the page\n#777 #FFF\nred #fff x\n#abc\n")
            .expect("within the limits");
        assert_eq!(
            table(&pairs),
            "ratio\ttext\tlarge\tnon-text\tfg\tbg\tlabel\n\
             14.59\tpass\tpass\tpass\t#1b2a3a\t#ffffff\tbody text on the page\n\
             4.47\tFAIL\tpass\tpass\t#777\t#FFF\t\n\
             unchecked\t-\t-\t-\tred\t#fff\tx\n\
             unchecked\t-\t-\t-\t#abc\t\t\n"
        );
        assert_eq!(unchecked_lines(&pairs), [3, 4]);
    }

    #[test]
    fn no_pair_is_said_and_not_left_as_an_empty_table() {
        for text in ["", "\n\n", "; nothing\n", "  \t\n;\n"] {
            let pairs = read(text).expect("within the limits");
            assert!(pairs.is_empty(), "{text:?}");
            assert_eq!(
                table(&pairs),
                "ratio\ttext\tlarge\tnon-text\tfg\tbg\tlabel\n\
                 nothing checked: no colour pair was read\n"
            );
        }
    }

    #[test]
    fn what_cannot_be_seen_is_printed_escaped() {
        let pairs =
            read("\u{feff}#fff #000\r lab\u{1b}[2Jel \u{202e}x\n#000 #fff caf\u{e9} \u{2192} ok\n")
                .expect("within the limits");
        let printed = table(&pairs);
        assert_eq!(
            printed.lines().nth(1),
            Some("unchecked\t-\t-\t-\t\\u{feff}#fff\t#000\\u{d}\tlab\\u{1b}[2Jel \\u{202e}x")
        );
        // Letters and symbols outside ASCII are text and are left alone.
        assert_eq!(
            printed.lines().nth(2),
            Some("21.00\tpass\tpass\tpass\t#000\t#fff\tcaf\u{e9} \u{2192} ok")
        );
        assert!(printed
            .chars()
            .all(|c| c == '\t' || c == '\n' || !is_unprintable(c)));
    }

    #[test]
    fn a_ratio_on_a_threshold_passes_and_one_just_under_it_fails() {
        assert_eq!(verdict(4.5, TEXT), "pass");
        assert_eq!(verdict(4.5_f64.next_down(), TEXT), "FAIL");
        assert_eq!(verdict(4.5_f64.next_up(), TEXT), "pass");
        for floor in [LARGE_TEXT, NON_TEXT] {
            assert_eq!(verdict(3.0, floor), "pass");
            assert_eq!(verdict(3.0_f64.next_down(), floor), "FAIL");
        }
        assert_eq!(verdict(21.0, TEXT), "pass");
        assert_eq!(verdict(1.0, NON_TEXT), "FAIL");
        assert_eq!(verdict(f64::NAN, NON_TEXT), "FAIL");
    }

    /// One character of each kind that is escaped, and of each kind added
    /// to the list for being blank.
    const UNSEEN: &[char] = &[
        '\u{0}',
        '\u{7}',
        '\u{1b}',
        '\u{7f}',
        '\u{85}',
        '\u{9b}',
        '\u{9c}',
        '\u{9d}',
        '\u{a0}',
        '\u{ad}',
        '\u{34f}',
        '\u{61c}',
        '\u{115f}',
        '\u{1160}',
        '\u{1680}',
        '\u{180e}',
        '\u{2003}',
        '\u{200b}',
        '\u{200d}',
        '\u{200f}',
        '\u{2028}',
        '\u{2029}',
        '\u{202e}',
        '\u{202f}',
        '\u{2066}',
        '\u{2800}',
        '\u{3000}',
        '\u{3164}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{ffa0}',
        '\u{1d173}',
        '\u{e0001}',
        '\u{e0041}',
        '\u{e007f}',
        '\u{e0100}',
    ];

    #[test]
    fn each_kind_of_unseen_character_is_escaped_in_the_table() {
        for &c in UNSEEN {
            assert!(is_unprintable(c), "U+{:04X}", u32::from(c));
            let line = format!("#000 #fff a{c}b");
            let printed = table(&[only(&line)]);
            let wanted = format!("\ta\\u{{{:x}}}b\n", u32::from(c));
            assert!(
                printed.ends_with(&wanted),
                "U+{:04X}: {printed:?}",
                u32::from(c)
            );
            assert!(!printed.contains(c), "U+{:04X}", u32::from(c));
        }
        // What is ordinary text is left as it is.
        for c in [
            ' ',
            'a',
            '\u{e9}',
            '\u{2192}',
            '\u{4e2d}',
            '\u{1f600}',
            '\u{301}',
        ] {
            assert!(!is_unprintable(c), "U+{:04X}", u32::from(c));
        }
    }

    /// Every character that is escaped, in a key and in a value: the text
    /// printed holds none of them, and a JSON reader gets them all back.
    #[test]
    fn the_json_text_escapes_every_unseen_character_and_parses_back() {
        let all: Vec<char> = (0..=0x0010_FFFF_u32)
            .filter_map(char::from_u32)
            .filter(|&c| is_unprintable(c))
            .collect();
        // 65 control characters, 163 hidden ones and 292 blank ones.
        assert_eq!(all.len(), 65 + 163 + 292, "the escaped set changed");
        for &c in UNSEEN {
            assert!(all.contains(&c), "U+{:04X}", u32::from(c));
        }
        let every: String = all.iter().collect();
        let mut pairs = vec![(format!("all{every}"), format!("\\{every}\"\\"))];
        for &c in &all {
            pairs.push((format!("k{c}{}", u32::from(c)), format!("a{c}b\\{c}")));
        }
        let value = Value::Object(
            pairs
                .iter()
                .map(|(key, text)| (key.clone(), json!([text, {"nested": text}])))
                .collect(),
        );
        let text = crate::json_text(&value).expect("JSON text");
        assert!(text.ends_with("}\n"));
        assert!(
            text.chars().all(|c| c == '\n' || !is_unprintable(c)),
            "an unseen character is printed as it is"
        );
        let back: Value = serde_json::from_str(&text).expect("still JSON");
        assert_eq!(back, value);
        // UTF-16 units: one escape in the first plane, two above it.
        let text = crate::json_text(&json!("\u{9b}\u{202e}\u{e0041}")).expect("JSON text");
        assert_eq!(text, "\"\\u009b\\u202e\\udb40\\udc41\"\n");
        // Text with nothing to escape is what serde_json prints.
        let plain = json!({"a": [1, 2.5, null, true], "b": "caf\u{e9} \u{2192} \\u202e"});
        assert_eq!(
            crate::json_text(&plain).expect("JSON text"),
            format!("{}\n", serde_json::to_string_pretty(&plain).expect("JSON"))
        );
    }

    #[test]
    fn the_report_holds_no_verdict_for_an_unchecked_pair() {
        let pairs = read("#777 #fff caption\n#fff8 #000\n").expect("within the limits");
        let report = report(&pairs);
        assert_eq!(report["checked"], 1);
        assert_eq!(report["unchecked"], 1);
        assert_eq!(report["thresholds"]["text"], 4.5);
        let rows = report["pairs"].as_array().expect("pairs");
        assert_eq!(rows[0]["ratio"], 4.47);
        assert_eq!(rows[0]["text"], false);
        assert_eq!(rows[0]["large_text"], true);
        assert_eq!(rows[0]["non_text"], true);
        assert_eq!(rows[0]["reason"], Value::Null);
        assert_eq!(rows[0]["label"], "caption");
        assert_eq!(rows[1]["line"], 2);
        for key in ["ratio", "text", "large_text", "non_text"] {
            assert_eq!(rows[1][key], Value::Null, "{key}");
        }
        assert_eq!(rows[1]["reason"], "the foreground is not #rgb or #rrggbb");
    }

    #[test]
    fn too_many_pairs_are_refused() {
        let most = "#000 #fff\n".repeat(PAIR_LIMIT);
        assert_eq!(read(&most).expect("at the limit").len(), PAIR_LIMIT);
        let over = format!("{most}; a comment is not a pair\n\n#000 #fff\n");
        let error = read(&over).expect_err("over the limit");
        assert!(error.to_string().contains("more than 10000 pairs"));
    }
}
