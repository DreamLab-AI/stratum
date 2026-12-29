//! One reading of a Markdown file, shared by every check and the site.

use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::Regex;

/// A value of the front matter: the small part of YAML these files use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Meta {
    One(String),
    Many(Vec<String>),
}

impl Meta {
    pub fn one(&self) -> Option<&str> {
        match self {
            Self::One(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }
    pub fn many(&self) -> &[String] {
        match self {
            Self::One(_) => &[],
            Self::Many(list) => list,
        }
    }
}

/// A link or a picture as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub line: usize,
    /// The words of the link, with code spans in backticks and single
    /// spaces. For a picture, its alternative text.
    pub text: String,
    pub dest: String,
    pub image: bool,
}

/// A run of prose in one block: its text, and where each piece began.
#[derive(Clone, Debug, Default)]
pub struct Prose {
    pub text: String,
    /// Offsets into `text` with the line each starts on, in order.
    pub marks: Vec<(usize, usize)>,
}

impl Prose {
    pub fn line_at(&self, offset: usize) -> usize {
        let after = self.marks.partition_point(|(start, _)| *start <= offset);
        after.checked_sub(1).map_or(1, |i| self.marks[i].1)
    }
    fn push(&mut self, line: usize, text: &str) {
        self.marks.push((self.text.len(), line));
        self.text.push_str(text);
    }
}

/// What the checks need from a document.
#[derive(Default)]
pub struct Document {
    pub meta: BTreeMap<String, Meta>,
    pub links: Vec<Link>,
    /// Inline code spans with their lines.
    pub spans: Vec<(usize, String)>,
    /// The fragments a link can name, one for each heading.
    pub anchors: HashSet<String>,
    /// The first heading of level 1.
    pub title: Option<String>,
    /// The first word of each fenced block's language line, in lower case.
    pub fences: Vec<String>,
    /// Lines where the text `](src:` is not part of a link, because what
    /// was written is not one: a space in the path, for example.
    pub broken: Vec<usize>,
    pub prose: Vec<Prose>,
}

impl Document {
    /// Drop what only the checks of a single document use, so that many can
    /// be held at once.
    pub fn slim(&mut self) {
        self.prose = Vec::new();
        self.spans = Vec::new();
        self.fences = Vec::new();
        self.meta.retain(|key, value| {
            matches!(key.as_str(), "title" | "order") && value.one().is_some()
        });
        self.links.shrink_to_fit();
        self.anchors.shrink_to_fit();
        self.broken.shrink_to_fit();
    }
}

/// The most bytes kept of one link's words. Links and pictures can be
/// nested, and each keeps the words of all inside it.
const WORDS_LIMIT: usize = 2_000;

/// What one link or heading is taken to need in memory beside its words and
/// its address.
pub const ITEM_BYTES: usize = 128;

/// How many bytes of links and headings a run may still keep. They can be
/// two characters long in the document, and far longer in memory.
pub struct Room(pub usize);

/// The room for links and headings is used up.
#[derive(Debug, PartialEq, Eq)]
pub struct Full;

impl Room {
    fn take(&mut self, words: usize) -> Result<(), Full> {
        self.0 = self.0.checked_sub(ITEM_BYTES + words).ok_or(Full)?;
        Ok(())
    }
}

/// The Markdown read here: CommonMark with tables, strikethrough and task
/// lists.
pub fn parser(body: &str) -> Parser<'_> {
    Parser::new_ext(
        body,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
    )
}

/// Split a file into its front matter, its body and the number of the line
/// the body starts on. Without a closing line of three hyphens there is no
/// front matter.
pub fn split(text: &str) -> (BTreeMap<String, Meta>, &str, usize) {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or("");
    if first.trim_end_matches(['\r', '\n']) != "---" || !first.ends_with('\n') {
        return (BTreeMap::new(), text, 1);
    }
    let mut at = first.len();
    let mut line = 2;
    let mut inside = Vec::new();
    for next in lines {
        at += next.len();
        line += 1;
        let bare = next.trim_end_matches(['\r', '\n']);
        if bare == "---" {
            return (front_matter(&inside), &text[at..], line);
        }
        inside.push(bare);
    }
    (BTreeMap::new(), text, 1)
}

fn front_matter(lines: &[&str]) -> BTreeMap<String, Meta> {
    let unquote = |s: &str| {
        let s = s.trim();
        ['"', '\'']
            .iter()
            .find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
            .unwrap_or(s)
            .to_owned()
    };
    let mut meta = BTreeMap::new();
    let mut key: Option<String> = None;
    for line in lines {
        let bare = line.trim_start();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        if let (Some(item), Some(key)) = (bare.strip_prefix("- "), &key) {
            if let Some(Meta::Many(list)) = meta.get_mut(key) {
                list.push(unquote(item));
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let named = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !named {
            continue;
        }
        let value = value.trim();
        let read = if value.is_empty() {
            Meta::Many(Vec::new())
        } else if let Some(list) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            Meta::Many(
                list.split(',')
                    .map(unquote)
                    .filter(|s| !s.is_empty())
                    .collect(),
            )
        } else {
            Meta::One(unquote(value))
        };
        meta.insert(name.to_owned(), read);
        key = Some(name.to_owned());
    }
    meta
}

/// What GitHub keeps of a heading beside the space and the hyphen: letters,
/// marks that combine with them, decimal digits, and the underscore and its
/// like.
static KEPT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}]").ok());

fn kept(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    let mut bytes = [0u8; 4];
    KEPT.as_ref()
        .is_some_and(|k| k.is_match(c.encode_utf8(&mut bytes)))
}

/// Give each heading the fragment GitHub gives it: lower case, everything
/// removed but what [`kept`] keeps, spaces and hyphens, then each space a
/// hyphen. A repeated one gets `-1`, `-2` and so on.
#[derive(Default)]
pub struct Anchors {
    taken: HashSet<String>,
    next: BTreeMap<String, usize>,
}

impl Anchors {
    pub fn give(&mut self, heading: &str) -> String {
        let mut base = String::new();
        for c in heading.trim().chars() {
            if c == ' ' {
                base.push('-');
            } else if c == '-' || kept(c) {
                base.extend(c.to_lowercase());
            }
        }
        if base.is_empty() {
            base.push_str("section");
        }
        let mut anchor = base.clone();
        let n = self.next.entry(base.clone()).or_insert(0);
        while !self.taken.insert(anchor.clone()) {
            *n += 1;
            anchor = format!("{base}-{n}");
        }
        anchor
    }
}

/// Line numbers for byte offsets of a body that starts on line `first`.
pub struct Lines {
    starts: Vec<usize>,
    first: usize,
}

impl Lines {
    pub fn new(body: &str, first: usize) -> Self {
        let starts = std::iter::once(0)
            .chain(body.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { starts, first }
    }
    pub fn at(&self, offset: usize) -> usize {
        self.starts.partition_point(|s| *s <= offset) - 1 + self.first
    }
}

/// Read a whole file: its front matter, then its body. For a check that
/// holds one document at a time.
pub fn read(text: &str) -> Document {
    read_within(text, &mut Room(usize::MAX)).unwrap_or_default()
}

/// The same, for a check that holds many: it stops when the links and
/// headings need more than the room left.
pub fn read_within(text: &str, room: &mut Room) -> Result<Document, Full> {
    let (meta, body, first) = split(text);
    let lines = Lines::new(body, first);
    let mut doc = Document {
        meta,
        ..Document::default()
    };
    let mut anchors = Anchors::default();
    let mut open: Vec<(usize, Link)> = Vec::new();
    let mut block = Prose::default();
    let mut heading: Option<(HeadingLevel, String)> = None;
    let mut in_code = false;

    // The words of every open link, one inside another, share one text.
    let mut words = String::new();

    for (event, at) in parser(body).into_offset_iter() {
        let line = lines.at(at.start);
        match event {
            Event::Text(_) if in_code => {}
            Event::Text(text) => {
                words.push_str(&text);
                if let Some((_, heading)) = &mut heading {
                    heading.push_str(&text);
                }
                block.push(line, &text);
            }
            Event::SoftBreak | Event::HardBreak => {
                words.push(' ');
                if let Some((_, heading)) = &mut heading {
                    heading.push(' ');
                }
                block.push(line, " ");
            }
            Event::Code(code) => {
                words.push_str(&format!("`{code}`"));
                if let Some((_, heading)) = &mut heading {
                    heading.push_str(&code);
                }
                // A code span is a name, not prose: a break stands for it.
                block.push(line, " \u{0} ");
                doc.spans.push((line, code.into_string()));
            }
            Event::Start(
                ref tag @ (Tag::Link { ref dest_url, .. } | Tag::Image { ref dest_url, .. }),
            ) => {
                if open.is_empty() {
                    words.clear();
                }
                open.push((
                    words.len(),
                    Link {
                        line,
                        text: String::new(),
                        dest: dest_url.to_string(),
                        image: matches!(tag, Tag::Image { .. }),
                    },
                ));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some((start, mut link)) = open.pop() {
                    let mut end = words.len().min(start + WORDS_LIMIT);
                    while !words.is_char_boundary(end) {
                        end -= 1;
                    }
                    let own = &words[start..end];
                    link.text = own.split_whitespace().collect::<Vec<_>>().join(" ");
                    room.take(link.text.len() + link.dest.len())?;
                    doc.links.push(link);
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                finish(&mut block, &mut doc);
                heading = Some((level, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                finish(&mut block, &mut doc);
                if let Some((level, text)) = heading.take() {
                    room.take(anchors.give(&text).len())?;
                    if level == HeadingLevel::H1 && doc.title.is_none() {
                        doc.title = Some(text);
                    }
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                finish(&mut block, &mut doc);
                in_code = true;
                if let CodeBlockKind::Fenced(info) = kind {
                    doc.fences.push(language(&info));
                }
            }
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::HtmlBlock)
            | Event::End(
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::HtmlBlock,
            ) => {}
            // Markdown inside an HTML block is not read as Markdown.
            Event::Html(raw) => {
                let lost = raw.matches("](src:").count();
                doc.broken.extend(std::iter::repeat_n(line, lost));
            }
            Event::Start(_) | Event::End(_) => finish(&mut block, &mut doc),
            _ => {}
        }
    }
    finish(&mut block, &mut doc);
    doc.anchors = anchors.taken;
    Ok(doc)
}

/// The first word of a fence's language line, in lower case.
pub fn language(info: &str) -> String {
    info.split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn finish(block: &mut Prose, doc: &mut Document) {
    if block.text.is_empty() {
        return;
    }
    let block = std::mem::take(block);
    for (at, _) in block.text.match_indices("](src:") {
        doc.broken.push(block.line_at(at));
    }
    doc.prose.push(block);
}

/// Undo percent-encoding. `None` when the escapes are not whole or do not
/// give UTF-8, or give a NUL.
pub fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(b) = rest.next() {
        if b == b'%' {
            let hi = (rest.next()? as char).to_digit(16)?;
            let lo = (rest.next()? as char).to_digit(16)?;
            bytes.push(u8::try_from(hi * 16 + lo).ok()?);
        } else {
            bytes.push(b);
        }
    }
    String::from_utf8(bytes).ok().filter(|s| !s.contains('\0'))
}

#[cfg(test)]
mod tests {
    use super::{percent_decode, read, split, Anchors, Meta};

    #[test]
    fn links_are_read_as_commonmark_reads_them() {
        let doc = read(
            "# One `two`\n\nA [long\nname](src:a.rs#L1) and [`x[0]`](b.md) ![alt](c.png)\n\n```\n[no](src:d.rs)\n```\n\n[ref]\n\n[ref]: e.md\n",
        );
        let seen: Vec<_> = doc
            .links
            .iter()
            .map(|l| (l.line, l.text.as_str(), l.dest.as_str(), l.image))
            .collect();
        assert_eq!(
            seen,
            [
                (3, "long name", "src:a.rs#L1", false),
                (4, "`x[0]`", "b.md", false),
                (4, "alt", "c.png", true),
                (10, "ref", "e.md", false),
            ]
        );
        assert_eq!(doc.title.as_deref(), Some("One two"));
        assert!(doc.anchors.contains("one-two"));
        assert!(doc.broken.is_empty());
    }

    #[test]
    fn a_source_link_that_is_not_a_link_is_seen() {
        let doc = read("one\ntwo [a](src:my file.rs#L1) three\n");
        assert!(doc.links.is_empty());
        assert_eq!(doc.broken, [2]);
        assert_eq!(read("a\n\n<div>\n[a](src:x.rs#L1)\n</div>\n").broken, [4]);
    }

    #[test]
    fn front_matter_is_read_and_lines_still_count_from_the_file() {
        let text =
            "---\ntitle: \"A b\"\nsources:\n  - x.rs\n  - 'y.rs'\nadr: [1, 2]\n---\n[l](m.md)\n";
        let doc = read(text);
        assert_eq!(doc.meta["title"].one(), Some("A b"));
        assert_eq!(doc.meta["sources"].many(), ["x.rs", "y.rs"]);
        assert_eq!(
            doc.meta["adr"],
            Meta::Many(vec!["1".to_owned(), "2".to_owned()])
        );
        assert_eq!(doc.links[0].line, 8);
        assert_eq!(split("---\nopen: 1\n").2, 1);
    }

    #[test]
    fn anchors_follow_github() {
        let mut anchors = Anchors::default();
        assert_eq!(anchors.give("CP-14.6 Verify, twice"), "cp-146-verify-twice");
        assert_eq!(anchors.give("A  b"), "a--b");
        assert_eq!(anchors.give("\u{c9}t\u{e9}"), "\u{e9}t\u{e9}");
        assert_eq!(anchors.give("A-1"), "a-1");
        assert_eq!(anchors.give("A"), "a");
        assert_eq!(anchors.give("A"), "a-2");
        assert_eq!(anchors.give("!"), "section");
        // Combining marks are kept; other numbers and signs are not.
        assert_eq!(anchors.give("e\u{301}t"), "e\u{301}t");
        assert_eq!(
            anchors.give("\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}"),
            "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}"
        );
        assert_eq!(anchors.give("x\u{b2}\u{2122}"), "x");
    }

    #[test]
    fn percent_escapes() {
        assert_eq!(percent_decode("a%20b").as_deref(), Some("a b"));
        assert_eq!(percent_decode("%2e%2E/x").as_deref(), Some("../x"));
        for bad in ["%", "%2", "%zz", "%ff", "%00"] {
            assert_eq!(percent_decode(bad), None, "{bad}");
        }
    }
}
