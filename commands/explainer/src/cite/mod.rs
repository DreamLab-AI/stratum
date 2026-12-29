//! Source references with line ranges, and what the cited lines can be
//! shown to hold.
//!
//! This module depends on nothing else in the command. It is given text and
//! gives back values: it opens no file and prints nothing.
//!
//! [`Reference`] reads the two written forms, `src/timer.rs#L3-L5` (a link
//! target) and `src/timer.rs:3-5` (a ledger entry). [`judge()`] compares the
//! words of a link with the lines it cites. It establishes where a name
//! is written. It cannot establish what the code does.

mod judge;

pub use judge::{judge, TooMuch, Verdict, Work};

/// Lines of a file, counted from 1, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

impl Range {
    /// Whether every line of the range is in a file of `lines` lines.
    pub fn fits(self, lines: usize) -> bool {
        self.start >= 1 && self.start <= self.end && self.end <= lines
    }
}

/// A path and, unless the whole file is meant, a range of its lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub path: String,
    pub range: Option<Range>,
}

impl Reference {
    /// Read `PATH`, `PATH#L3` or `PATH#L3-L5`. The text is taken as it is:
    /// percent-encoding is the caller's to undo.
    pub fn from_link(target: &str) -> Result<Self, &'static str> {
        let (path, range) = match target.split_once('#') {
            None => (target, None),
            Some((path, fragment)) => {
                let (start, end) = fragment.split_once('-').unwrap_or((fragment, fragment));
                let read = |s: &str| s.strip_prefix('L').and_then(number);
                match (read(start), read(end)) {
                    (Some(start), Some(end)) => (path, Some(Range { start, end })),
                    _ => return Err("the part after # is not L3 or L3-L5"),
                }
            }
        };
        if path.is_empty() {
            return Err("no path");
        }
        Ok(Self {
            path: path.to_owned(),
            range,
        })
    }

    /// Read the ranges of a ledger entry, `3`, `3-5` or `3-5,9`.
    pub fn ranges(spec: &str) -> Option<Vec<Range>> {
        spec.split(',')
            .map(|part| {
                let part = part.trim();
                let (start, end) = part.split_once('-').unwrap_or((part, part));
                Some(Range {
                    start: number(start)?,
                    end: number(end)?,
                })
            })
            .collect()
    }
}

/// Decimal digits only: `parse` alone would take a leading `+`.
fn number(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{Range, Reference};

    #[test]
    fn link_targets() {
        let read = |s: &str| Reference::from_link(s).map(|r| (r.path, r.range));
        let range = |start, end| Some(Range { start, end });
        assert_eq!(read("a.rs"), Ok(("a.rs".to_owned(), None)));
        assert_eq!(read("a.rs#L3"), Ok(("a.rs".to_owned(), range(3, 3))));
        assert_eq!(read("a.rs#L3-L5"), Ok(("a.rs".to_owned(), range(3, 5))));
        for bad in [
            "a.rs#",
            "a.rs#3",
            "a.rs#L3-5",
            "a.rs#L",
            "a.rs#L+3",
            "a.rs#L3-L5-L6",
            "#L3",
            "",
            "a.rs#L99999999999999999999999",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ledger_ranges() {
        let range = |start, end| Range { start, end };
        assert_eq!(Reference::ranges("3"), Some(vec![range(3, 3)]));
        assert_eq!(
            Reference::ranges("3-5, 9"),
            Some(vec![range(3, 5), range(9, 9)])
        );
        for bad in ["", "3-", "3,,4", "L3", "3-4-5", "+3"] {
            assert_eq!(Reference::ranges(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_range_must_fit_its_file() {
        let fits = |start, end| Range { start, end }.fits(5);
        assert!(fits(1, 5) && fits(5, 5));
        assert!(!fits(0, 1) && !fits(4, 6) && !fits(3, 2) && !fits(6, 6));
    }
}
