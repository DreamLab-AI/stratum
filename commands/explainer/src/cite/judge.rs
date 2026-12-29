//! Whether the cited lines hold the name a link gives them.

use std::collections::{HashMap, HashSet};

use regex::Regex;

use super::Range;

/// The most declarations of one name whose extent is followed.
const DECLARATIONS: usize = 32;

/// How much text may still be looked at, in bytes. Many names looked for in
/// a large file would otherwise take a time that grows with both.
pub struct Work(pub u64);

/// There was more to look at than the allowance.
#[derive(Debug, PartialEq, Eq)]
pub struct TooMuch;

impl Work {
    fn spend(&mut self, line: &str) -> Result<(), TooMuch> {
        // Sixteen for the visit itself, so that empty lines count.
        self.0 = self.0.checked_sub(line.len() as u64 + 16).ok_or(TooMuch)?;
        Ok(())
    }
}

/// What the words of a link name, if they name something that can be looked
/// for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Named {
    /// The cited file itself, by its name or the end of its path.
    File,
    /// `GET /api/timers`: the path is what is looked for.
    Route(String),
    /// A name in code, with `.` or `::` between its parts.
    Identifier(String),
}

impl Named {
    /// The last whole word of the name, by which its lines are found. A
    /// file has none, and neither has the route `/`.
    fn key(&self) -> Option<&str> {
        match self {
            Self::File => None,
            Self::Route(name) | Self::Identifier(name) => {
                name.rsplit(|c| !in_name(c)).find(|w| !w.is_empty())
            }
        }
    }
}

/// What was found. [`Verdict::Elsewhere`], [`Verdict::Absent`] and
/// [`Verdict::BadRange`] are faults. None of the others says that the sentence is true.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The words name the cited file, which exists.
    File,
    /// The cited lines hold the name.
    InRange(String),
    /// The cited lines hold the last part of a name such as `Timer::tick`.
    PartInRange(String),
    /// The cited lines are inside a block that seems to be declared under
    /// the name. The extent is worked out from brackets or indentation and
    /// is approximate.
    InsideBlock(String, Range),
    /// The words name nothing that can be looked for.
    Prose,
    /// The file holds the name, first on this line, and the cited lines do
    /// not.
    Elsewhere(String, usize),
    /// The file does not hold the name.
    Absent(String),
    /// The range is not in the file, which has this many lines.
    BadRange(usize),
}

/// Read the words of a link. A name in code is taken for one when it is in
/// backticks, or has a shape prose does not have: a trailing `()`, an
/// underscore, `::`, or a capital inside a word that starts small. A single
/// capitalised word such as `JavaScript` is prose unless it is in
/// backticks.
pub fn named(words: &str, path: &str) -> Option<Named> {
    let words = words.trim();
    let quoted = words
        .strip_prefix('`')
        .and_then(|w| w.strip_suffix('`'))
        .filter(|w| !w.contains('`'));
    let bare = quoted.unwrap_or(words);
    if bare.is_empty() {
        return None;
    }
    if bare == path || path.strip_suffix(bare).is_some_and(|p| p.ends_with('/')) {
        return Some(Named::File);
    }
    if let Some((method, route)) = bare.split_once(' ') {
        let known = ["GET", "POST", "PUT", "PATCH", "DELETE"].contains(&method);
        let plain = route.starts_with('/')
            && route
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/_:.-[]{}*$".contains(c))
            && route.contains(in_name);
        return (known && plain).then(|| Named::Route(route.to_owned()));
    }
    let (name, called) = match bare.strip_suffix("()") {
        Some(name) => (name, true),
        None => (bare, false),
    };
    let parts: Vec<&str> = name.split("::").flat_map(|p| p.split('.')).collect();
    let identifier = parts.iter().all(|part| {
        part.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
            && part.chars().all(in_name)
    });
    if !identifier || name.chars().count() < 3 {
        return None;
    }
    let small = parts
        .iter()
        .any(|p| p.starts_with(char::is_lowercase) && p.contains(char::is_uppercase));
    let shaped = called || small || name.contains('_') || name.contains("::");
    (quoted.is_some() || shaped).then(|| Named::Identifier(name.to_owned()))
}

/// Compare the words of links to one file, `path`, with the lines each
/// cites. `text` is the file, and a citation without a range cites all of
/// it. One verdict comes back for each citation, in order.
pub fn judge(
    path: &str,
    text: &str,
    cited: &[(&str, Option<Range>)],
    work: &mut Work,
) -> Result<Vec<Verdict>, TooMuch> {
    let lines: Vec<&str> = text.lines().collect();
    let names: Vec<Option<Named>> = cited.iter().map(|(words, _)| named(words, path)).collect();
    // One pass over the file finds the lines of every name at once.
    let wanted: HashSet<&str> = names.iter().flatten().filter_map(Named::key).collect();
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    if !wanted.is_empty() {
        for (i, line) in lines.iter().enumerate() {
            work.spend(line)?;
            for word in line.split(|c| !in_name(c)) {
                if let Some(word) = wanted.get(word) {
                    let list = places.entry(word).or_default();
                    if list.last() != Some(&i) {
                        list.push(i);
                    }
                }
            }
        }
    }
    let mut known: HashMap<&Named, Known> = HashMap::new();
    let mut verdicts = Vec::with_capacity(cited.len());
    for ((_, range), name) in cited.iter().zip(&names) {
        let whole = Range {
            start: 1,
            end: lines.len(),
        };
        if range.is_some_and(|r| !r.fits(lines.len())) {
            verdicts.push(Verdict::BadRange(lines.len()));
            continue;
        }
        let Some(name) = name else {
            verdicts.push(Verdict::Prose);
            continue;
        };
        let Some(key) = name.key() else {
            verdicts.push(Verdict::File);
            continue;
        };
        let range = range.unwrap_or(whole);
        let places = places.get(key).map_or(&[][..], Vec::as_slice);
        verdicts.push(one(name, range, &lines, places, &mut known, work)?);
    }
    Ok(verdicts)
}

/// What has been worked out for a name already.
struct Known {
    first: Option<usize>,
    spans: Vec<Range>,
}

fn one<'a>(
    named: &'a Named,
    range: Range,
    lines: &[&str],
    places: &[usize],
    known: &mut HashMap<&'a Named, Known>,
    work: &mut Work,
) -> Result<Verdict, TooMuch> {
    let (name, what) = match named {
        Named::File => return Ok(Verdict::File),
        Named::Route(name) => (name, Bounds::Path),
        Named::Identifier(name) => (name, Bounds::Identifier),
    };
    let last = last_part(name);
    // Lines are numbered from 1 and `places` from 0.
    let from = places.partition_point(|i| *i + 1 < range.start);
    let to = places.partition_point(|i| *i < range.end);
    for i in &places[from..to] {
        work.spend(lines[*i])?;
        if holds(lines[*i], name, what) {
            return Ok(Verdict::InRange(name.clone()));
        }
    }
    // Every place holds the last part as a whole word.
    if what == Bounds::Identifier && last != name && last.len() >= 3 && from < to {
        return Ok(Verdict::PartInRange(last.to_owned()));
    }
    if !known.contains_key(named) {
        let mut first = None;
        for i in places {
            work.spend(lines[*i])?;
            if holds(lines[*i], name, what) {
                first = Some(i + 1);
                break;
            }
        }
        let spans = if first.is_some() && what == Bounds::Identifier {
            spans(lines, places, last, work)?
        } else {
            Vec::new()
        };
        known.insert(named, Known { first, spans });
    }
    let known = &known[named];
    if let Some(span) = known
        .spans
        .iter()
        .find(|s| s.start <= range.start && range.end <= s.end)
    {
        return Ok(Verdict::InsideBlock(name.clone(), *span));
    }
    Ok(match known.first {
        Some(line) => Verdict::Elsewhere(name.clone(), line),
        None => Verdict::Absent(name.clone()),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bounds {
    Identifier,
    Path,
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn last_part(name: &str) -> &str {
    name.rsplit(['.', ':']).next().unwrap_or(name)
}

/// Whether a line holds a name whole: `tick` is not in `ticket`, and
/// `/api` is not in `/api/timers`.
fn holds(line: &str, name: &str, what: Bounds) -> bool {
    line.match_indices(name).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + name.len()..].chars().next();
        match what {
            Bounds::Identifier => !before.is_some_and(in_name) && !after.is_some_and(in_name),
            Bounds::Path => {
                !before.is_some_and(in_name)
                    && !after.is_some_and(|c| in_name(c) || c == '/' || c == '-')
            }
        }
    })
}

/// The approximate extents of the blocks declared under a name, looked for
/// on the lines that hold it.
fn spans(
    lines: &[&str],
    places: &[usize],
    name: &str,
    work: &mut Work,
) -> Result<Vec<Range>, TooMuch> {
    let name = regex::escape(name);
    let keywords = "fn|func|fun|function\\*?|def|class|struct|enum|union|trait|interface|type|\
                    impl|mod|module|namespace|object|const|let|var|static|macro_rules!";
    let declared = Regex::new(&format!(
        r"(?:^|[\s(])(?:{keywords})\s+(?:\([^)]*\)\s*)?{name}(?:[^\w$]|$)"
    ));
    // `name(...) {`: a method. A call that opens a block has `=>` or `({`.
    let method = Regex::new(&format!(r"^\s*(?:\w+\s+)*{name}\s*\([^=]*\{{\s*$"));
    let (Ok(declared), Ok(method)) = (declared, method) else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    let mut declarations = 0;
    for i in places {
        let line = lines[*i];
        work.spend(line)?;
        if declared.is_match(line) || (method.is_match(line) && !line.trim_end().ends_with("({")) {
            found.extend(extent(lines, *i, work)?);
            declarations += 1;
            if declarations == DECLARATIONS {
                break;
            }
        }
    }
    Ok(found)
}

/// Follow a declaration to its end: to the bracket that closes the first
/// one opened, or, after a line that ends in a colon, to the last line that
/// is indented further. A declaration with no block has no extent.
fn extent(lines: &[&str], from: usize, work: &mut Work) -> Result<Option<Range>, TooMuch> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let range = |end: usize| {
        Some(Range {
            start: from + 1,
            end: end + 1,
        })
    };
    if lines[from].trim_end().ends_with(':') {
        let base = indent(lines[from]);
        let mut end = from;
        for (i, line) in lines.iter().enumerate().skip(from + 1) {
            work.spend(line)?;
            if line.trim().is_empty() {
                continue;
            }
            if indent(line) <= base {
                break;
            }
            end = i;
        }
        return Ok(if end > from { range(end) } else { None });
    }
    let mut depth = 0usize;
    for (i, line) in lines.iter().enumerate().skip(from) {
        work.spend(line)?;
        for c in code_of(line).chars() {
            match c {
                '{' => depth += 1,
                '}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(range(i));
                    }
                }
                ';' if depth == 0 => return Ok(None),
                _ => {}
            }
        }
        // The block has to open before a blank line, or it is another's.
        if depth == 0 && lines.get(i + 1).is_none_or(|l| l.trim().is_empty()) {
            return Ok(None);
        }
    }
    Ok(None)
}

/// A line without its double-quoted strings and its `//` comment, so that a
/// bracket in either is not counted.
fn code_of(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '/' if !quoted && chars.peek() == Some(&'/') => break,
            c if !quoted => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{judge, named, Named, Range, TooMuch, Verdict, Work};

    const CODE: &str = "\
use std::fmt;
/// Counts down. A } in a comment.
impl Timer {
    pub fn tick(&mut self) {
        let shown = \"}\";
        self.left -= 1;
        self.draw(shown);
    }
    pub fn ticket(&self) {}
}
trait Draw { fn draw(&self); }
app.get('/api/timers/active', list);
";

    fn run(path: &str, text: &str, words: &str, start: usize, end: usize) -> Verdict {
        let cited = [(words, Some(Range { start, end }))];
        judge(path, text, &cited, &mut Work(1 << 20))
            .expect("within the allowance")
            .remove(0)
    }

    fn at(words: &str, start: usize, end: usize) -> Verdict {
        run("src/timer.rs", CODE, words, start, end)
    }

    #[test]
    fn a_range_outside_the_file_is_a_fault() {
        assert_eq!(at("`tick`", 4, 13), Verdict::BadRange(12));
        assert_eq!(at("prose", 0, 1), Verdict::BadRange(12));
        assert_eq!(at("prose", 3, 2), Verdict::BadRange(12));
    }

    #[test]
    fn the_work_is_bounded() {
        let cited = [("`tick`", None)];
        assert_eq!(judge("a", CODE, &cited, &mut Work(100)), Err(TooMuch));
    }

    #[test]
    fn what_a_link_names() {
        let id = |s: &str| Some(Named::Identifier(s.to_owned()));
        let read = |s| named(s, "web/src/timer.rs");
        assert_eq!(read("timer.rs"), Some(Named::File));
        assert_eq!(read("`src/timer.rs`"), Some(Named::File));
        assert_eq!(read("imer.rs"), None);
        assert_eq!(read("wholeMinutes"), id("wholeMinutes"));
        assert_eq!(read("whole_minutes"), id("whole_minutes"));
        assert_eq!(read("tick()"), id("tick"));
        assert_eq!(read("Timer.secondsLeft"), id("Timer.secondsLeft"));
        assert_eq!(read("Timer::tick"), id("Timer::tick"));
        assert_eq!(read("`Decision`"), id("Decision"));
        assert_eq!(
            read("`GET /api/timers`"),
            Some(Named::Route("/api/timers".to_owned()))
        );
        for prose in [
            "Decision",
            "the gate",
            "JavaScript",
            "e.g.",
            "Node.js",
            "`a b`",
            "`ab`",
            "",
            "``",
            "`a` and `b`",
            "GET lost",
        ] {
            assert_eq!(read(prose), None, "{prose}");
        }
    }

    #[test]
    fn a_name_is_matched_whole() {
        assert_eq!(at("`tick`", 4, 4), Verdict::InRange("tick".to_owned()));
        assert_eq!(at("`tick`", 9, 9), Verdict::Elsewhere("tick".to_owned(), 4));
        assert_eq!(
            at("GET /api/timers", 12, 12),
            Verdict::Absent("/api/timers".to_owned())
        );
        assert_eq!(
            at("GET /api/timers/active", 12, 12),
            Verdict::InRange("/api/timers/active".to_owned())
        );
    }

    #[test]
    fn a_name_that_is_not_in_the_range_is_a_fault() {
        assert_eq!(at("`tick`", 1, 2), Verdict::Elsewhere("tick".to_owned(), 4));
        assert_eq!(at("`reset`", 4, 8), Verdict::Absent("reset".to_owned()));
    }

    #[test]
    fn lines_inside_the_block_are_told_apart() {
        let block = Range { start: 4, end: 8 };
        assert_eq!(
            at("`tick`", 6, 7),
            Verdict::InsideBlock("tick".to_owned(), block)
        );
        // Declared without a block: the lines after it are not inside it.
        assert_eq!(
            at("`draw`", 12, 12),
            Verdict::Elsewhere("draw".to_owned(), 7)
        );
        assert_eq!(
            at("Timer::tick", 4, 4),
            Verdict::PartInRange("tick".to_owned())
        );
    }

    #[test]
    fn indentation_ends_a_block_too() {
        let text = "def tick(self):\n    left = 1\n\n    return left\nprint(2)\n";
        let py = |start, end| run("t.py", text, "tick()", start, end);
        assert!(matches!(py(4, 4), Verdict::InsideBlock(..)));
        assert!(matches!(py(5, 5), Verdict::Elsewhere(..)));
    }

    #[test]
    fn prose_and_files_are_not_searched() {
        assert_eq!(at("counts down", 1, 1), Verdict::Prose);
        assert_eq!(at("timer.rs", 1, 1), Verdict::File);
    }

    #[test]
    fn a_whole_file_citation_of_an_empty_file_has_no_wrong_range() {
        let mut work = Work(1 << 20);
        let cited = [("a.rs", None), ("words here", None), ("`tick`", None)];
        assert_eq!(
            judge("src/a.rs", "", &cited, &mut work),
            Ok(vec![
                Verdict::File,
                Verdict::Prose,
                Verdict::Absent("tick".to_owned())
            ])
        );
    }
}
