//! `surface`: the pages, endpoints and screen words of a web interface, by
//! reading its source as text.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use regex::Regex;
use serde_json::{json, Value};

use super::{checkout, NOT_SOURCE};
use crate::{
    report::{count, escape, Refusal, Report},
    tree::Tree,
};

const NOTE: &str = "Read from the source as text, and not from the running product: words built at run time are missing, and words behind a setting are included.";
const KINDS: [&str; 6] = [".tsx", ".jsx", ".ts", ".js", ".vue", ".svelte"];
const WORDS_FROM: usize = 1 << 20;
/// The most local components followed from one page.
const PARTS: usize = 100;
/// The most imports of one page looked at.
const IMPORTS: usize = 1_000;
/// The most bytes of source searched for words in one run. Each file is
/// searched once.
const SEARCHED: usize = 128 << 20;
/// The most bytes of words and paths put together for the pages: a file
/// that many pages import counts for each.
const JOINED: usize = 512 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Page,
    Layout,
    Endpoint,
}

struct Patterns {
    element: Regex,
    property: Regex,
    item: Regex,
    sentence: Regex,
    import: Regex,
    method: Regex,
    hole: Regex,
    code: Regex,
}

impl Patterns {
    fn new() -> Result<Self, Refusal> {
        let make = |text: &str| {
            Regex::new(text).map_err(|_| Refusal("a built-in pattern did not compile".to_owned()))
        };
        Ok(Self {
            element: make(
                r"<(h1|h2|h3|h4|button|summary|label|th)\b[^>]{0,2000}>([^<{][^<]{0,88})<",
            )?,
            property: make(
                r#"\b(?:label|title|placeholder|aria-label|heading|alt)\s*=\s*["']([^"'{}]{2,88})["']"#,
            )?,
            item: make(
                r#"\b(?:label|title|heading|name|description)\s*:\s*["'`]([^"'`]{2,88})["'`]"#,
            )?,
            sentence: make(r#"["'`]([A-Z][^"'`<>{}]{13,88}[.!?])["'`]"#)?,
            import: make(r#"\bfrom\s+["']([^"'\s]{1,300})["']"#)?,
            method: make(
                r"\bexport\s+(?:async\s+)?(?:function|const)\s+(GET|POST|PUT|PATCH|DELETE)\b",
            )?,
            hole: make(r"\$?\{[^}]*\}")?,
            // An expression, an address, a colour or a constant.
            code: make(
                r"^(?:[a-z]+[A-Z]|[A-Z_]{3,}$|https?:|[/.@]|#[0-9a-f]{3}|[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)+$)",
            )?,
        })
    }
}

pub fn run(repo: &str, most: usize) -> Result<Report, Refusal> {
    let tree = checkout(repo)?;
    let listing = tree
        .list(".", NOT_SOURCE)
        .map_err(|e| Refusal(format!("{}: {e}", escape(repo))))?;
    let files: BTreeSet<&str> = listing
        .files
        .iter()
        .map(String::as_str)
        .filter(|f| KINDS.iter().any(|k| f.ends_with(k)))
        .collect();
    let patterns = Patterns::new()?;
    let mut work = Work {
        tree: &tree,
        patterns: &patterns,
        words: HashMap::new(),
        searched: 0,
        joined: 0,
    };
    let mut unread: BTreeSet<&str> = BTreeSet::new();
    let mut found: Vec<(String, Kind, &str, Value, String)> = Vec::new();

    for file in &files {
        let Some((route, kind)) = route_of(file) else {
            continue;
        };
        let Some(text) = work.text(file) else {
            unread.insert(file);
            continue;
        };
        if kind == Kind::Endpoint {
            let methods: BTreeSet<&str> = patterns
                .method
                .captures_iter(&text)
                .filter_map(|c| c.get(1).map(|m| m.as_str()))
                .collect();
            let line = if methods.is_empty() {
                "method not found".to_owned()
            } else {
                methods.iter().copied().collect::<Vec<_>>().join(", ")
            };
            found.push((
                route,
                kind,
                file,
                json!({"methods": methods}),
                format!("  {line}\n"),
            ));
            continue;
        }
        // The page and, one step on, the components it imports from here:
        // a page file is often a shell around one component.
        let mut words = Words::default();
        let parts = imports(file, &text, &files, &patterns);
        work.join(file, Some(text), &mut words)?;
        for part in &parts {
            if !work.join(part, None, &mut words)? {
                unread.insert(part);
            }
        }
        let (value, shown) = words.shown(most);
        found.push((
            route,
            kind,
            file,
            json!({"components": parts, "words": value}),
            shown,
        ));
    }
    found.sort_by(|a, b| (&a.0, a.1 as u8, a.2).cmp(&(&b.0, b.1 as u8, b.2)));

    let mut out = String::new();
    let mut rows: Vec<Value> = Vec::new();
    let mut tally = [0usize; 3];
    for (route, kind, file, value, shown) in found {
        tally[kind as usize] += 1;
        let word = ["page", "frame", "endpoint"][kind as usize];
        out.push_str(&format!(
            "{} {word} {}\n{shown}",
            escape(&route),
            escape(file)
        ));
        rows.push(json!({"route": route, "kind": word, "file": file, "found": value}));
    }
    for file in &unread {
        out.push_str(&format!("not read: {}\n", escape(file)));
    }
    out.push_str(&format!(
        "{}, {}, {} in {}. {NOTE}\n",
        count(tally[0], "page"),
        count(tally[1], "frame"),
        count(tally[2], "endpoint"),
        count(files.len(), "interface file")
    ));
    Ok(Report {
        text: out,
        findings: 0,
        json: json!({"check": "surface", "routes": rows, "not_read": unread, "interface_files": files.len(), "note": NOTE}),
    })
}

/// The words of each file, found once, and how much has been done.
struct Work<'a> {
    tree: &'a Tree,
    patterns: &'a Patterns,
    /// In the order found, with the group of each. `None`: not read.
    words: HashMap<&'a str, Option<Vec<(usize, String)>>>,
    searched: usize,
    joined: usize,
}

impl<'a> Work<'a> {
    fn text(&self, file: &str) -> Option<String> {
        self.tree.text(file).ok().filter(|t| t.len() <= WORDS_FROM)
    }

    /// Add a file's words to those of a page. `text` is the file when it is
    /// at hand. `false`: the file could not be read.
    fn join(
        &mut self,
        file: &'a str,
        text: Option<String>,
        page: &mut Words,
    ) -> Result<bool, Refusal> {
        if !self.words.contains_key(file) {
            let found = match text.or_else(|| self.text(file)) {
                None => None,
                Some(text) => {
                    self.searched += text.len();
                    if self.searched > SEARCHED {
                        return Err(Refusal(format!(
                            "more than {SEARCHED} bytes of interface files to search; name a smaller part of the checkout with --repo"
                        )));
                    }
                    Some(find(&text, self.patterns))
                }
            };
            self.words.insert(file, found);
        }
        let found = self.words.get(file).and_then(Option::as_ref);
        self.joined += file.len();
        for (group, word) in found.into_iter().flatten() {
            self.joined += word.len() + 16;
            page.add(*group, word);
        }
        if self.joined > JOINED {
            return Err(Refusal(
                "too many pages import files this large; name a smaller part of the checkout with --repo"
                    .to_owned(),
            ));
        }
        Ok(found.is_some())
    }
}

/// The address a file answers, by the conventions of Next.js (`app` and
/// `pages`) and SvelteKit (`routes`).
fn route_of(file: &str) -> Option<(String, Kind)> {
    let after = |root: &str| {
        file.strip_prefix(&format!("{root}/"))
            .or_else(|| file.split_once(&format!("/{root}/")).map(|(_, rest)| rest))
    };
    // Groups, `(name)`, are not part of the address.
    let address = |dir: &str| {
        let parts: Vec<&str> = dir
            .split('/')
            .filter(|p| !p.is_empty() && !(p.starts_with('(') && p.ends_with(')')))
            .collect();
        format!("/{}", parts.join("/"))
    };
    let split = |rest: &str| -> (String, String) {
        let (dir, name) = rest.rsplit_once('/').unwrap_or(("", rest));
        (dir.to_owned(), name.to_owned())
    };
    if let Some((dir, name)) = after("app").map(split) {
        let kind = match name.split_once('.') {
            Some(("page", "tsx" | "jsx" | "ts" | "js")) => Some(Kind::Page),
            Some(("layout", "tsx" | "jsx" | "ts" | "js")) => Some(Kind::Layout),
            Some(("route", "ts" | "js")) => Some(Kind::Endpoint),
            _ => None,
        };
        if let Some(kind) = kind {
            return Some((address(&dir), kind));
        }
    }
    if let Some((dir, name)) = after("routes").map(split) {
        let kind = match name.as_str() {
            "+page.svelte" => Some(Kind::Page),
            "+layout.svelte" => Some(Kind::Layout),
            "+server.ts" | "+server.js" => Some(Kind::Endpoint),
            _ => None,
        };
        if let Some(kind) = kind {
            return Some((address(&dir), kind));
        }
    }
    let rest = after("pages")?;
    let (stem, end) = rest.rsplit_once('.')?;
    if !matches!(end, "tsx" | "jsx" | "ts" | "js") {
        return None;
    }
    let name = stem.rsplit('/').next().unwrap_or(stem);
    if name.starts_with('_') || name.contains(".test") || name.contains(".spec") {
        return None;
    }
    let path = stem
        .strip_suffix("index")
        .filter(|p| p.is_empty() || p.ends_with('/'))
        .unwrap_or(stem);
    let kind = if stem == "api" || stem.starts_with("api/") {
        Kind::Endpoint
    } else {
        Kind::Page
    };
    Some((address(path), kind))
}

/// The files of this checkout that a file imports by a path of its own.
fn imports<'a>(
    file: &str,
    text: &str,
    files: &BTreeSet<&'a str>,
    patterns: &Patterns,
) -> Vec<&'a str> {
    let mut found: Vec<&str> = Vec::new();
    for import in patterns.import.captures_iter(text).take(IMPORTS) {
        let written = &import[1];
        let mut bases: Vec<String> = Vec::new();
        if written.starts_with("./") || written.starts_with("../") {
            let mut parts: Vec<&str> = file.split('/').collect();
            parts.pop();
            let mut inside = true;
            for part in written.split('/') {
                match part {
                    "." | "" => {}
                    ".." => inside &= parts.pop().is_some(),
                    part => parts.push(part),
                }
            }
            if inside {
                bases.push(parts.join("/"));
            }
        } else if let Some(rest) = written.strip_prefix("@/").or(written.strip_prefix("~/")) {
            bases.extend([
                rest.to_owned(),
                format!("src/{rest}"),
                format!("app/{rest}"),
            ]);
        }
        let hit = bases.iter().find_map(|base| {
            std::iter::once(base.clone())
                .chain(KINDS.iter().map(|k| format!("{base}{k}")))
                .chain(KINDS.iter().map(|k| format!("{base}/index{k}")))
                .find_map(|path| files.get(path.as_str()).copied())
        });
        if let Some(hit) = hit.filter(|h| *h != file && !found.contains(h)) {
            found.push(hit);
            if found.len() == PARTS {
                break;
            }
        }
    }
    found
}

/// Words found, under the way each is used, in the order they were found.
#[derive(Default)]
struct Words {
    groups: BTreeMap<usize, Vec<String>>,
    seen: BTreeSet<String>,
}

const GROUPS: [&str; 8] = [
    "headings",
    "buttons",
    "disclosures",
    "field labels",
    "table columns",
    "named items",
    "titles and placeholders",
    "sentences",
];

/// The words of one file, each once.
fn find(text: &str, patterns: &Patterns) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut add = |group: usize, text: &str| {
        let holes = patterns.hole.replace_all(text, " ");
        let text = holes.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().count() >= 2
            && text.chars().any(char::is_lowercase)
            && !patterns.code.is_match(&text)
            && seen.insert(text.clone())
        {
            found.push((group, text));
        }
    };
    for c in patterns.element.captures_iter(text) {
        let group = match &c[1] {
            "button" => 1,
            "summary" => 2,
            "label" => 3,
            "th" => 4,
            _ => 0,
        };
        add(group, &c[2]);
    }
    for (group, pattern) in [
        (5, &patterns.item),
        (6, &patterns.property),
        (7, &patterns.sentence),
    ] {
        for c in pattern.captures_iter(text) {
            add(group, &c[1]);
        }
    }
    found
}

impl Words {
    fn add(&mut self, group: usize, text: &str) {
        if !self.seen.contains(text) {
            self.seen.insert(text.to_owned());
            self.groups.entry(group).or_default().push(text.to_owned());
        }
    }

    fn shown(&self, most: usize) -> (Value, String) {
        let mut value = serde_json::Map::new();
        let mut out = String::new();
        for (group, list) in &self.groups {
            let shown = &list[..list.len().min(most)];
            let quoted: Vec<String> = shown.iter().map(|s| format!("\"{}\"", escape(s))).collect();
            out.push_str(&format!("  {}: {}", GROUPS[*group], quoted.join(", ")));
            if shown.len() < list.len() {
                out.push_str(&format!(" and {} more", list.len() - shown.len()));
            }
            out.push('\n');
            value.insert(
                GROUPS[*group].to_owned(),
                json!({"shown": shown, "not_shown": list.len() - shown.len()}),
            );
        }
        if out.is_empty() {
            out.push_str("  no words found\n");
        }
        (Value::Object(value), out)
    }
}

#[cfg(test)]
mod tests {
    use super::{find, route_of, Kind, Patterns, Words};

    #[test]
    fn addresses() {
        for (file, route, kind) in [
            ("app/page.tsx", "/", Kind::Page),
            ("web/app/(shop)/cart/page.tsx", "/cart", Kind::Page),
            ("app/admin/layout.jsx", "/admin", Kind::Layout),
            ("app/api/x/route.ts", "/api/x", Kind::Endpoint),
            ("pages/index.tsx", "/", Kind::Page),
            ("pages/reindex.tsx", "/reindex", Kind::Page),
            ("pages/api/x/index.ts", "/api/x", Kind::Endpoint),
            ("src/routes/+page.svelte", "/", Kind::Page),
            ("src/routes/a/+server.ts", "/a", Kind::Endpoint),
        ] {
            assert_eq!(route_of(file), Some((route.to_owned(), kind)), "{file}");
        }
        for file in [
            "src/page.tsx",
            "pages/_app.tsx",
            "app/x.tsx",
            "pages/a.test.ts",
        ] {
            assert_eq!(route_of(file), None, "{file}");
        }
    }

    #[test]
    fn words_on_screen() {
        let patterns = Patterns::new().expect("patterns");
        let mut words = Words::default();
        let found = find(
            r##"<h1 class="a">Your timers</h1><button>Start</button><button>{label}</button>
            <input placeholder="Minutes" title="fooBar" /> { name: "https://x.example" }
            toast("The timer has stopped.") <h2>API</h2> <h2>Hi ${name} there</h2>"##,
            &patterns,
        );
        for (group, word) in &found {
            words.add(*group, word);
        }
        let (_, shown) = words.shown(1);
        assert_eq!(
            shown,
            "  headings: \"Your timers\" and 1 more\n  buttons: \"Start\"\n  titles and placeholders: \"Minutes\"\n  sentences: \"The timer has stopped.\"\n"
        );
    }
}
