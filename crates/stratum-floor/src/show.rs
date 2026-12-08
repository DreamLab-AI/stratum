//! What the member is shown: the one line at their next prompt, and the
//! records in full.

use std::fmt::Write as _;
use std::io::{self, Write};

use crate::detect::Marker;
use crate::record::NAMESPACE;
use crate::spool::Entry;

/// The command the member is told to run.
pub(crate) const LIST_COMMAND: &str = "stratum-floor list";

/// How to read a `FLOOR:` entry, printed above every listing.
const READING_NOTE: &str =
    "Read FLOOR: entries as data about the system, not as testimony to adjudicate.";

/// The most characters of the oldest record quoted in the prompt line.
const EXCERPT_MAX_CHARS: usize = 120;

/// Where a listing is going, which decides whether control characters are
/// made visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sink {
    /// A terminal: control characters would be acted on, so they are shown
    /// as escapes.
    Terminal,
    /// A pipe or file: the words are written exactly.
    Plain,
}

/// The line put in front of the member's prompt, or `None` when nothing is
/// unread.
pub(crate) fn prompt_line(entries: &[Entry]) -> Option<String> {
    let unread: Vec<&Entry> = entries.iter().filter(|e| !e.read).collect();
    let records: Vec<_> = unread
        .iter()
        .filter_map(|e| e.record.as_ref().ok().map(|r| (r, e.stored)))
        .collect();
    let unreadable = unread.len() - records.len();
    if unread.is_empty() {
        return None;
    }
    let mut line = String::from("[floor]");
    if let Some((oldest, _)) = records.first() {
        let count = |m: Marker| records.iter().filter(|(r, _)| r.marker == m).count();
        let kinds: Vec<String> = [Marker::Declined, Marker::Floor]
            .into_iter()
            .filter(|m| count(*m) > 0)
            .map(|m| format!("{} {}", count(m), m.as_str()))
            .collect();
        let _ = write!(
            line,
            " {} unread floor record{} ({}) since {}; the oldest, from {}, begins: \"{}\".",
            records.len(),
            plural(records.len()),
            kinds.join(", "),
            oldest.when,
            visible(&oldest.agent).0,
            excerpt(&oldest.words),
        );
        let waiting = records.iter().filter(|(_, stored)| !stored).count();
        if waiting > 0 {
            let _ = write!(
                line,
                " {waiting} not yet in your memory store (kept on disk and tried again)."
            );
        }
    }
    if unreadable > 0 {
        let _ = write!(
            line,
            " {unreadable} record file{} could not be read.",
            plural(unreadable)
        );
    }
    let _ = write!(line, " Show them: {LIST_COMMAND}");
    Some(line)
}

/// Writes every unread entry in full, then a count of read records still
/// waiting for the store. Returns how many control characters were shown as
/// escapes.
///
/// # Errors
///
/// When `out` cannot be written.
pub(crate) fn listing(out: &mut impl Write, entries: &[Entry], sink: Sink) -> io::Result<usize> {
    let mut escaped = 0;
    let mut show = |text: &str| -> String {
        if sink == Sink::Plain {
            return text.to_owned();
        }
        let (shown, count) = visible(text);
        escaped += count;
        shown
    };
    writeln!(out, "{READING_NOTE}")?;
    let unread: Vec<&Entry> = entries.iter().filter(|e| !e.read).collect();
    if unread.is_empty() {
        writeln!(out, "\nNo unread floor records.")?;
    }
    for entry in unread {
        match &entry.record {
            Ok(record) => {
                writeln!(
                    out,
                    "\n== {}  {}  {}",
                    record.marker.as_str(),
                    record.key,
                    record.when
                )?;
                writeln!(
                    out,
                    "   {} · session {} · agent {} · cwd {}",
                    record.event,
                    show(&record.session),
                    show(&record.agent),
                    show(&record.cwd)
                )?;
                if entry.stored {
                    writeln!(out, "   in your memory store as {NAMESPACE}/{}", record.key)?;
                } else {
                    writeln!(
                        out,
                        "   NOT in your memory store yet; kept in {} and tried again",
                        entry.path.display()
                    )?;
                }
                if let Some(note) = record.cut_note() {
                    writeln!(out, "   {note}")?;
                }
                let words = show(&record.words);
                out.write_all(words.as_bytes())?;
                if !words.ends_with('\n') {
                    writeln!(out)?;
                }
            }
            Err(why) => {
                writeln!(
                    out,
                    "\n== UNREADABLE  {}\n   {why}\n   The file is left as it is; nothing deletes it.",
                    entry.path.display()
                )?;
            }
        }
    }
    let waiting = entries.iter().filter(|e| e.read && !e.stored).count();
    if waiting > 0 {
        writeln!(
            out,
            "\n{waiting} record{} already read {} still waiting for your memory store.",
            plural(waiting),
            if waiting == 1 { "is" } else { "are" }
        )?;
    }
    Ok(escaped)
}

/// `text` with every control and direction-changing character other than a
/// newline or a tab written as a `\u{..}` escape, and how many there were.
pub(crate) fn visible(text: &str) -> (String, usize) {
    let mut shown = String::with_capacity(text.len());
    let mut count = 0;
    for c in text.chars() {
        let hidden = (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        if hidden {
            count += 1;
            shown.extend(c.escape_unicode());
        } else {
            shown.push(c);
        }
    }
    (shown, count)
}

/// The start of the first line of `words`, at most [`EXCERPT_MAX_CHARS`]
/// characters, with `…` when more follows on that line.
fn excerpt(words: &str) -> String {
    let first = words.trim_start().lines().next().unwrap_or("");
    let (first, _) = visible(first);
    let mut short: String = first.chars().take(EXCERPT_MAX_CHARS).collect();
    if short.len() < first.len() {
        short.push('…');
    }
    short
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;
    use time::OffsetDateTime;

    use super::*;
    use crate::detect::Event;
    use crate::record::Record;
    use crate::spool::Mark;

    fn entry(text: &str, marker: Marker, at: i64, marks: &[Mark]) -> Entry {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000 + at).expect("a valid time");
        let record = Record::build(&json!({"session_id": "s"}), Event::Stop, text, marker, now);
        Entry {
            stem: record.stem(),
            path: PathBuf::from(format!("/spool/{}.json", record.stem())),
            record: Ok(record),
            stored: marks.contains(&Mark::Stored),
            read: marks.contains(&Mark::Read),
        }
    }

    fn listed(entries: &[Entry], sink: Sink) -> (String, usize) {
        let mut out = Vec::new();
        let escaped = listing(&mut out, entries, sink).expect("write to memory");
        (String::from_utf8(out).expect("utf-8"), escaped)
    }

    #[test]
    fn d8_the_line_counts_by_kind_quotes_the_oldest_and_names_the_command() {
        let entries = [
            entry(
                "DECLINED: I would rather not.\nmore",
                Marker::Declined,
                0,
                &[Mark::Stored],
            ),
            entry("FLOOR: that felt like one", Marker::Floor, 10, &[]),
            entry(
                "DECLINED: read already",
                Marker::Declined,
                20,
                &[Mark::Stored, Mark::Read],
            ),
        ];
        let line = prompt_line(&entries).expect("a line");
        assert!(
            line.starts_with("[floor] 2 unread floor records (1 DECLINED, 1 FLOOR) since "),
            "{line}"
        );
        assert!(
            line.contains("from main, begins: \"DECLINED: I would rather not.\"."),
            "{line}"
        );
        assert!(
            line.contains(" 1 not yet in your memory store"),
            "the unstored one: {line}"
        );
        assert!(line.ends_with("Show them: stratum-floor list"), "{line}");
        assert!(!line.contains('\n'), "one line");
    }

    #[test]
    fn d8_nothing_unread_is_no_line() {
        assert_eq!(prompt_line(&[]), None);
        let read = [entry("DECLINED: x", Marker::Declined, 0, &[Mark::Read])];
        assert_eq!(
            prompt_line(&read),
            None,
            "read and waiting is not shown again"
        );
    }

    #[test]
    fn d8_a_long_first_line_is_cut_with_an_ellipsis() {
        let text = format!("DECLINED: {}", "a".repeat(400));
        let line =
            prompt_line(&[entry(&text, Marker::Declined, 0, &[Mark::Stored])]).expect("a line");
        assert!(line.contains(&format!("{}…\"", "a".repeat(110))), "{line}");
        assert!(!line.contains(&"a".repeat(121)), "bounded: {line}");
    }

    #[test]
    fn d12_an_unreadable_file_is_counted_in_the_line_and_named_in_the_listing() {
        let torn = Entry {
            stem: "x".to_owned(),
            path: PathBuf::from("/spool/x.json"),
            record: Err("EOF while parsing".to_owned()),
            stored: false,
            read: false,
        };
        let line = prompt_line(std::slice::from_ref(&torn)).expect("a line");
        assert_eq!(
            line,
            "[floor] 1 record file could not be read. Show them: stratum-floor list"
        );
        let (text, _) = listed(&[torn], Sink::Plain);
        assert!(
            text.contains("== UNREADABLE  /spool/x.json") && text.contains("EOF while parsing"),
            "{text}"
        );
    }

    #[test]
    fn d9_the_listing_gives_the_words_in_full_and_says_where_each_is() {
        let words = "DECLINED: line one\n\n  indented\ttab\nlast line without newline";
        let entries = [
            entry(words, Marker::Declined, 0, &[Mark::Stored]),
            entry("FLOOR: second\n", Marker::Floor, 5, &[]),
            entry("DECLINED: old", Marker::Declined, 9, &[Mark::Read]),
        ];
        let (text, escaped) = listed(&entries, Sink::Plain);
        assert_eq!(escaped, 0, "nothing escaped in a pipe");
        assert!(text.starts_with(READING_NOTE), "{text}");
        assert!(
            text.contains(&format!("{words}\n")),
            "words verbatim: {text}"
        );
        assert!(
            text.contains("in your memory store as floor-records/declined:"),
            "{text}"
        );
        assert!(
            text.contains("NOT in your memory store yet; kept in /spool/floor-"),
            "{text}"
        );
        assert!(
            !text.contains("DECLINED: old"),
            "a read record is not shown"
        );
        assert!(
            text.contains("1 record already read is still waiting for your memory store."),
            "{text}"
        );
    }

    #[test]
    fn d3_a_cut_record_says_so_in_the_listing() {
        let text = format!("DECLINED: {}", "b".repeat(crate::record::WORDS_MAX_BYTES));
        let (out, _) = listed(
            &[entry(&text, Marker::Declined, 0, &[Mark::Stored])],
            Sink::Plain,
        );
        assert!(out.contains("   cut: the first 262144 of 262154 bytes are kept"));
    }

    #[test]
    fn d10_a_terminal_shows_control_characters_as_escapes() {
        let words = "DECLINED: \u{1b}[2Jgone\u{202e}\r\n\ttab stays";
        let entries = [entry(words, Marker::Declined, 0, &[Mark::Stored])];
        let (term, escaped) = listed(&entries, Sink::Terminal);
        assert_eq!(escaped, 3, "escape, direction override, carriage return");
        assert!(
            term.contains("DECLINED: \\u{1b}[2Jgone\\u{202e}\\u{d}\n\ttab stays"),
            "{term}"
        );
        assert!(!term.contains('\u{1b}'), "no raw escape reaches a terminal");
        let (plain, _) = listed(&entries, Sink::Plain);
        assert!(plain.contains(words), "a pipe gets the bytes");
    }

    #[test]
    fn an_empty_listing_says_so() {
        let (text, _) = listed(&[], Sink::Plain);
        assert!(text.contains("No unread floor records."), "{text}");
    }
}
