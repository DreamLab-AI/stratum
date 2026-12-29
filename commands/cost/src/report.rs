//! The two printed forms of a result, both in printable ASCII.

use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::estimate::{Line, Quote};

/// The first line of every text report and the meaning of `estimate_only`.
pub const DISCLAIMER: &str = "Estimate only: nothing is paid, held or metered.";

/// What a run worked out.
#[derive(Debug)]
pub enum Outcome {
    Quote(Quote),
    /// `sats` are covered by `units` of the card's second unit.
    UnitsFor {
        sats: u64,
        units: u64,
        unit: String,
    },
    /// `units` of the card's second unit are worth `sats`.
    SatsFor {
        units: u64,
        sats: u64,
        unit: String,
    },
}

/// A result with the card it was worked out from.
#[derive(Debug)]
pub struct Report {
    pub revision: String,
    /// SHA-256 of the card file's bytes, in lower-case hexadecimal.
    pub card_sha256: String,
    /// The label of the card's second unit, when it declares one.
    pub conversion_unit: Option<String>,
    pub outcome: Outcome,
}

/// Make text from a card, a job or a command line safe to print on a
/// line: a space and printable ASCII are kept, a backslash is doubled, and
/// every other character is written as its code point, so that no control,
/// joining or direction character reaches a terminal or a log.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if c == ' ' || c.is_ascii_graphic() {
            out.push(c);
        } else {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        }
    }
    out
}

fn line_text(out: &mut String, number: usize, line: &Line) {
    let _ = write!(
        out,
        "line {number}: {}, {} {} at {} sats = {} sats estimated",
        escape(&line.tier),
        line.estimated_units,
        escape(&line.unit),
        line.unit_sats,
        line.estimated_sats,
    );
    if let (Some(units), Some(sats)) = (line.actual_units, line.metered_sats) {
        let _ = write!(out, "; {units} metered = {sats} sats");
    }
    out.push('\n');
}

/// The report as lines of text.
pub fn text(report: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{DISCLAIMER}");
    let _ = writeln!(out, "card revision: {}", escape(&report.revision));
    let _ = writeln!(out, "card sha256: {}", report.card_sha256);
    match &report.outcome {
        Outcome::Quote(quote) => {
            for (index, line) in quote.lines.iter().enumerate() {
                line_text(&mut out, index + 1, line);
            }
            let _ = writeln!(out, "estimated: {} sats", quote.estimated_sats);
            let _ = writeln!(
                out,
                "hold: {} sats (estimate plus {} basis points, rounded up)",
                quote.hold_sats, quote.hold_buffer_bps
            );
            if let (Some(units), Some(unit)) = (quote.hold_units, &report.conversion_unit) {
                let _ = writeln!(out, "hold in {}: {units} (rounded up)", escape(unit));
            }
            if let (Some(metered), Some(unused), Some(additional)) =
                (quote.metered_sats, quote.unused_sats, quote.additional_sats)
            {
                let _ = writeln!(out, "metered: {metered} sats");
                let _ = writeln!(out, "unused hold: {unused} sats");
                let _ = writeln!(out, "above hold: {additional} sats");
            }
            if let (Some(budget), Some(within)) = (quote.budget_sats, quote.within_budget) {
                let verdict = if within { "within" } else { "exceeded" };
                let _ = writeln!(out, "budget: {budget} sats, {verdict}");
            }
        }
        Outcome::UnitsFor { sats, units, unit } => {
            let _ = writeln!(
                out,
                "{sats} sats are covered by {units} {} (rounded up)",
                escape(unit)
            );
        }
        Outcome::SatsFor { units, sats, unit } => {
            let _ = writeln!(
                out,
                "{units} {} are worth {sats} sats (rounded down)",
                escape(unit)
            );
        }
    }
    out
}

fn quote_value(quote: &Quote, unit: Option<&String>) -> Value {
    let lines: Vec<Value> = quote
        .lines
        .iter()
        .map(|line| {
            json!({
                "tier": line.tier,
                "unit": line.unit,
                "unit_sats": line.unit_sats,
                "estimated_units": line.estimated_units,
                "actual_units": line.actual_units,
                "estimated_sats": line.estimated_sats,
                "metered_sats": line.metered_sats,
            })
        })
        .collect();
    json!({
        "lines": lines,
        "estimated_sats": quote.estimated_sats,
        "hold_sats": quote.hold_sats,
        "hold_buffer_bps": quote.hold_buffer_bps,
        "hold_units": quote.hold_units,
        "conversion_unit": unit,
        "metered_sats": quote.metered_sats,
        "unused_sats": quote.unused_sats,
        "additional_sats": quote.additional_sats,
        "budget_sats": quote.budget_sats,
        "within_budget": quote.within_budget,
    })
}

/// The report as JSON, with its keys in alphabetical order and every
/// character other than a line feed, a space and printable ASCII written
/// as `\uXXXX` escapes, one for each UTF-16 code unit, so that the JSON
/// report shows no more of a card's control, joining or direction
/// characters than the text report does. A reader that parses it gets the
/// same strings.
///
/// The replacement is made on the finished text and cannot damage it:
/// outside strings the serialiser writes only ASCII punctuation, digits,
/// the three literals, spaces and line feeds, and inside a string it has
/// already escaped U+0000 to U+001F. So a line feed is always structure,
/// and any other such character is inside a string, where the escape
/// means the same character.
pub fn json(report: &Report) -> Result<String, serde_json::Error> {
    let result = match &report.outcome {
        Outcome::Quote(quote) => quote_value(quote, report.conversion_unit.as_ref()),
        Outcome::UnitsFor { sats, units, unit } => {
            json!({"sats": sats, "units": units, "unit": unit, "rounding": "up"})
        }
        Outcome::SatsFor { units, sats, unit } => {
            json!({"units": units, "sats": sats, "unit": unit, "rounding": "down"})
        }
    };
    let pretty = serde_json::to_string_pretty(&json!({
        "estimate_only": true,
        "revision": report.revision,
        "card_sha256": report.card_sha256,
        "result": result,
    }))?;
    let mut out = String::with_capacity(pretty.len() + 1);
    let mut units = [0u16; 2];
    for c in pretty.chars() {
        if c == '\n' || c == ' ' || c.is_ascii_graphic() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut units) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A direction override, a C1 control, a character outside the Basic
    /// Multilingual Plane, a delete and a line feed.
    const ODD: &str = "x\u{202e}\u{85}\u{1f950}\u{7f}\n";

    fn odd_report() -> Report {
        Report {
            revision: ODD.to_owned(),
            card_sha256: "00".repeat(32),
            conversion_unit: Some(ODD.to_owned()),
            outcome: Outcome::Quote(Quote {
                lines: vec![Line {
                    tier: ODD.to_owned(),
                    unit: ODD.to_owned(),
                    unit_sats: 1,
                    estimated_units: 2,
                    actual_units: Some(3),
                    estimated_sats: 2,
                    metered_sats: Some(3),
                }],
                estimated_sats: 2,
                hold_sats: 2,
                hold_buffer_bps: 0,
                hold_units: Some(2),
                metered_sats: Some(3),
                unused_sats: Some(0),
                additional_sats: Some(1),
                budget_sats: Some(2),
                within_budget: Some(false),
            }),
        }
    }

    #[test]
    fn text_escape_keeps_printable_ascii_only() {
        assert_eq!(escape("a b\\c~"), "a b\\\\c~");
        assert_eq!(escape(ODD), "x\\u{202e}\\u{85}\\u{1f950}\\u{7f}\\u{a}");
        assert_eq!(escape("\0\t\u{1b}[31m"), "\\u{0}\\u{9}\\u{1b}[31m");
    }

    #[test]
    fn the_text_report_is_ascii_with_one_line_for_each_fact() {
        let printed = text(&odd_report());
        assert!(printed.is_ascii());
        assert!(printed
            .bytes()
            .all(|b| b == b'\n' || (b' '..=b'~').contains(&b)));
        assert_eq!(printed.lines().count(), 11);
        let odd = "x\\u{202e}\\u{85}\\u{1f950}\\u{7f}\\u{a}";
        assert!(printed.contains(&format!("card revision: {odd}\n")));
        assert!(printed.contains(&format!(
            "line 1: {odd}, 2 {odd} at 1 sats = 2 sats estimated; 3 metered = 3 sats\n"
        )));
        assert!(printed.contains(&format!("hold in {odd}: 2 (rounded up)\n")));
        assert!(printed.ends_with("budget: 2 sats, exceeded\n"));
    }

    #[test]
    fn json_is_ascii_and_reads_back_the_same() {
        let printed = json(&odd_report()).unwrap();
        assert!(printed.is_ascii());
        assert!(printed
            .bytes()
            .all(|b| b == b'\n' || (b' '..=b'~').contains(&b)));
        assert!(printed.contains("\"x\\u202e\\u0085\\ud83e\\udd50\\u007f\\n\""));
        let read: Value = serde_json::from_str(&printed).unwrap();
        assert_eq!(read["estimate_only"], true);
        assert_eq!(read["revision"], ODD);
        assert_eq!(read["result"]["conversion_unit"], ODD);
        assert_eq!(read["result"]["lines"][0]["tier"], ODD);
        assert_eq!(read["result"]["lines"][0]["unit"], ODD);
        assert_eq!(read["result"]["within_budget"], false);
    }

    #[test]
    fn the_largest_numbers_are_printed_exactly() {
        let report = Report {
            revision: "r".to_owned(),
            card_sha256: String::new(),
            conversion_unit: Some("credit".to_owned()),
            outcome: Outcome::SatsFor {
                units: u64::MAX,
                sats: u64::MAX - 1,
                unit: "credit".to_owned(),
            },
        };
        assert!(text(&report)
            .contains("18446744073709551615 credit are worth 18446744073709551614 sats"));
        let printed = json(&report).unwrap();
        assert!(printed.contains("\"units\": 18446744073709551615"));
        assert!(printed.contains("\"sats\": 18446744073709551614"));
        assert!(printed.contains("\"rounding\": \"down\""));
    }
}
