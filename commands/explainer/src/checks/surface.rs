//! `surface`: the pages, endpoints and screen words of a web interface, by
//! reading its source as text.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use regex::Regex;
use serde_json::{json, Value};

use super::{checkout, NOT_SOURCE};
use crate::{
    report::{count, escape, Refusal, Report},
    tree::{Fault, Tree},
};

const NOTE: &str = "Read from the source as text, and not from the running product: words built at run time are missing, and words behind a setting are included.";
const KINDS: [&str; 6] = [".tsx", ".jsx", ".ts", ".js", ".vue", ".svelte"];
const WORDS_FROM: usize = 1 << 20;

/// The limits of one run. Only the tests use others than [`LIMITS`].
#[derive(Clone, Copy)]
struct Limits {
    /// The most local components followed from one page.
    parts: usize,
    /// The most imports of one page looked at.
    imports: usize,
    /// The most bytes of source searched for words in one run. Each file is
    /// searched once.
    searched: usize,
    /// The most bytes of words and paths put together for the pages: a file
    /// that many pages import counts for each.
    joined: usize,
}

const LIMITS: Limits = Limits {
    parts: 100,
    imports: 1_000,
    searched: 128 << 20,
    joined: 512 << 20,
};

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
    run_within(repo, most, LIMITS)
}

fn run_within(repo: &str, most: usize, limits: Limits) -> Result<Report, Refusal> {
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
        limits,
        words: HashMap::new(),
        searched: 0,
        joined: 0,
    };
    let mut unread: BTreeMap<&str, Fault> = BTreeMap::new();
    let mut found: Vec<(String, Kind, &str, Value, String)> = Vec::new();

    for file in &files {
        let Some((route, kind)) = route_of(file) else {
            continue;
        };
        let text = match work.text(file) {
            Ok(text) => text,
            Err(fault) => {
                unread.insert(file, fault);
                continue;
            }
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
        let (parts, cut) = imports(file, &text, &files, &patterns, limits);
        if let Err(fault) = work.join(file, Some(text), &mut words)? {
            unread.insert(file, fault);
        }
        for part in &parts {
            if let Err(fault) = work.join(part, None, &mut words)? {
                unread.insert(part, fault);
            }
        }
        let (value, mut shown) = words.shown(most);
        if let Some(cut) = &cut {
            shown.push_str(&format!("  {cut}, the rest not followed\n"));
        }
        found.push((
            route,
            kind,
            file,
            json!({"components": parts, "components_cut": cut, "words": value}),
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
    let mut not_read: Vec<Value> = Vec::new();
    for (file, fault) in &unread {
        let why = fault.reason();
        out.push_str(&format!("not read: {}: {why}\n", escape(file)));
        not_read.push(json!({"file": file, "reason": why}));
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
        json: json!({"check": "surface", "routes": rows, "not_read": not_read, "interface_files": files.len(), "note": NOTE}),
    })
}

/// The words of one file, with the group of each.
type Found = Vec<(usize, String)>;

/// The words of each file, found once, and how much has been done.
struct Work<'a> {
    tree: &'a Tree,
    patterns: &'a Patterns,
    limits: Limits,
    /// In the order found, or why the file was not read.
    words: HashMap<&'a str, Result<Found, Fault>>,
    searched: usize,
    joined: usize,
}

impl<'a> Work<'a> {
    fn text(&self, file: &str) -> Result<String, Fault> {
        let text = self.tree.text(file)?;
        if text.len() > WORDS_FROM {
            return Err(Fault::TooLarge);
        }
        Ok(text)
    }

    /// Add a file's words to those of a page. `text` is the file when it is
    /// at hand. The inner error says why the file could not be read.
    fn join(
        &mut self,
        file: &'a str,
        text: Option<String>,
        page: &mut Words,
    ) -> Result<Result<(), Fault>, Refusal> {
        if !self.words.contains_key(file) {
            let found = match text.map_or_else(|| self.text(file), Ok) {
                Err(fault) => Err(fault),
                Ok(text) => {
                    self.searched += text.len();
                    if self.searched > self.limits.searched {
                        return Err(Refusal(format!(
                            "more than {} bytes of interface files to search; name a smaller part of the checkout with --repo",
                            self.limits.searched
                        )));
                    }
                    Ok(find(&text, self.patterns))
                }
            };
            self.words.insert(file, found);
        }
        self.joined += file.len();
        let found = self.words[file].as_ref().map_err(|fault| *fault);
        for (group, word) in found.into_iter().flatten() {
            self.joined += word.len() + 16;
            page.add(*group, word);
        }
        if self.joined > self.limits.joined {
            return Err(Refusal(
                "too many pages import files this large; name a smaller part of the checkout with --repo"
                    .to_owned(),
            ));
        }
        Ok(found.map(|_| ()))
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

/// The files of this checkout that a file imports by a path of its own, and
/// which limit was passed when there may be more.
fn imports<'a>(
    file: &str,
    text: &str,
    files: &BTreeSet<&'a str>,
    patterns: &Patterns,
    limits: Limits,
) -> (Vec<&'a str>, Option<String>) {
    let mut found: Vec<&str> = Vec::new();
    for (looked_at, import) in patterns.import.captures_iter(text).enumerate() {
        if looked_at == limits.imports {
            let cut = format!("more than {} imports", limits.imports);
            return (found, Some(cut));
        }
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
            if found.len() == limits.parts {
                let cut = format!("more than {} components", limits.parts);
                return (found, Some(cut));
            }
            found.push(hit);
        }
    }
    (found, None)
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
fn find(text: &str, patterns: &Patterns) -> Found {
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
    use super::{find, route_of, run_within, Kind, Limits, Patterns, Words, LIMITS};

    /// A page that imports the files `c0.tsx`, `c1.tsx` and so on, which
    /// hold a button each.
    fn shop(components: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("app")).expect("mkdir");
        let mut page = String::new();
        for i in 0..components {
            page.push_str(&format!("import C{i} from \"../c{i}\";\n"));
            let text = format!("<button>Press {i}</button>");
            std::fs::write(dir.path().join(format!("c{i}.tsx")), text).expect("write");
        }
        std::fs::write(dir.path().join("app/page.tsx"), page).expect("write");
        dir
    }

    fn look(dir: &tempfile::TempDir, limits: Limits) -> Result<crate::report::Report, String> {
        run_within(dir.path().to_str().expect("UTF-8"), 1000, limits).map_err(|r| r.0)
    }

    #[test]
    fn a_page_says_when_its_components_were_not_all_followed() {
        let cut = |report: &crate::report::Report| {
            let found = &report.json["routes"][0]["found"];
            let followed = found["components"].as_array().map(Vec::len);
            (
                followed,
                found["components_cut"].as_str().map(str::to_owned),
            )
        };
        let whole = look(&shop(100), LIMITS).expect("report");
        assert_eq!(cut(&whole), (Some(100), None));
        assert!(!whole.text.contains("the rest"), "{}", whole.text);
        let more = look(&shop(101), LIMITS).expect("report");
        assert_eq!(
            cut(&more),
            (Some(100), Some("more than 100 components".to_owned()))
        );
        let line = "\n  more than 100 components, the rest not followed\n";
        assert!(more.text.contains(line), "{}", more.text);
        assert_eq!(more.findings, 0);
        let imports = |imports| look(&shop(3), Limits { imports, ..LIMITS }).expect("report");
        assert_eq!(cut(&imports(3)), (Some(3), None));
        assert_eq!(
            cut(&imports(2)),
            (Some(2), Some("more than 2 imports".to_owned()))
        );
    }

    #[test]
    fn the_work_of_a_run_is_limited() {
        let dir = shop(3);
        // The page takes 24 bytes for each import, and each component 24.
        let searched = |searched| look(&dir, Limits { searched, ..LIMITS }).map(|_| ());
        assert_eq!(searched(6 * 24), Ok(()));
        let refused = searched(6 * 24 - 1).expect_err("refused");
        assert!(refused.starts_with("more than 143 bytes of interface files"));
        // The four paths, and three times `Press 0` with 16 bytes.
        let joined = |joined| look(&dir, Limits { joined, ..LIMITS }).map(|_| ());
        assert_eq!(joined(12 + 3 * 6 + 3 * 23), Ok(()));
        let refused = joined(12 + 3 * 6 + 3 * 23 - 1).expect_err("refused");
        assert!(refused.starts_with("too many pages import files this large"));
    }

    #[test]
    fn the_limits_in_use() {
        // As README.md gives them.
        assert_eq!(LIMITS.searched, 134_217_728);
        assert_eq!(LIMITS.joined, 536_870_912);
        let cut = |imports: usize| {
            let dir = tempfile::tempdir().expect("tempdir");
            std::fs::create_dir(dir.path().join("app")).expect("mkdir");
            let page = "import a from \"a\";\n".repeat(imports);
            std::fs::write(dir.path().join("app/page.tsx"), page).expect("write");
            let report = super::run(dir.path().to_str().expect("UTF-8"), 40).expect("report");
            report.json["routes"][0]["found"]["components_cut"]
                .as_str()
                .map(str::to_owned)
        };
        assert_eq!(cut(1_000), None);
        assert_eq!(cut(1_001).as_deref(), Some("more than 1000 imports"));
    }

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
