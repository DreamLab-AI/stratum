//! A directory of Markdown documents, and where each link in it leads.
//! `links` and `site` both answer from here, so they cannot disagree.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::{
    cite::Reference,
    markdown::{self, percent_decode, Document, Full, Room, ITEM_BYTES},
    report::{escape, escape_short, Refusal},
    tree::{Listing, Tree},
};

/// The most documents read in one run.
pub const PAGE_LIMIT: usize = 5_000;
/// The largest document, in bytes. A source file may be larger.
pub const PAGE_BYTES: usize = 2 << 20;
/// The most bytes of documents held in one run.
pub const DOCS_BYTES: usize = 64 << 20;
/// The most bytes the links and headings of all documents held at once take,
/// counting [`ITEM_BYTES`] for each beside its words and address. A check
/// that holds one document at a time gives each this much.
const KEPT_BYTES: usize = 128 << 20;

pub struct Docs {
    pub tree: Tree,
    pub listing: Listing,
    pub pages: BTreeMap<String, Page>,
    files: BTreeSet<String>,
    symlinks: BTreeSet<String>,
}

pub struct Page {
    pub text: String,
    pub doc: Document,
}

/// Where a link leads.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// A document of the directory, and a heading in it.
    Page(String, Option<String>),
    /// Another file of the directory.
    File(String),
    /// A web or mail address, which nothing here opens.
    External,
    /// A `src:` reference. `citations` checks where it leads.
    Source(Reference),
    /// A link that does not lead anywhere, and why.
    Broken(String),
}

impl Docs {
    pub fn open(path: &str) -> Result<Self, Refusal> {
        Self::open_within(path, KEPT_BYTES)
    }

    fn open_within(path: &str, kept: usize) -> Result<Self, Refusal> {
        let refuse = |what: &str, why: &str| Refusal(format!("{}: {why}", escape(what)));
        let tree = Tree::open(Path::new(path)).map_err(|e| refuse(path, &e.reason()))?;
        let listing = tree.list(".", &[]).map_err(|e| refuse(path, &e))?;
        let names: Vec<&String> = listing
            .files
            .iter()
            .filter(|f| f.ends_with(".md"))
            .collect();
        if names.len() > PAGE_LIMIT {
            return Err(refuse(path, &format!("more than {PAGE_LIMIT} documents")));
        }
        let mut pages = BTreeMap::new();
        let mut total = 0usize;
        let mut room = Room(kept);
        for name in names {
            let text = tree.text(name).map_err(|e| refuse(name, &e.reason()))?;
            check_size(name, &text)?;
            total += text.len();
            if total > DOCS_BYTES {
                return Err(refuse(
                    path,
                    &format!("more than {DOCS_BYTES} bytes of documents"),
                ));
            }
            let mut doc = markdown::read_within(&text, &mut room).map_err(|Full| {
                refuse(
                    path,
                    &format!("{}; check fewer documents at a time", too_many(kept)),
                )
            })?;
            doc.slim();
            pages.insert(name.clone(), Page { text, doc });
        }
        if pages.is_empty() {
            return Err(refuse(path, "holds no Markdown document (*.md)"));
        }
        let files = listing.files.iter().cloned().collect();
        let symlinks = listing.links.iter().cloned().collect();
        Ok(Self {
            tree,
            listing,
            pages,
            files,
            symlinks,
        })
    }

    /// What may hold a document and was not read, each with the reason. A
    /// link is not followed even to see what it leads to, so a linked
    /// picture is here too.
    pub fn not_read(&self) -> Vec<String> {
        let one = |name: &String, why: &str| format!("{}: {why}", escape(name));
        let listing = &self.listing;
        let links = listing.links.iter().map(|l| one(l, "a symbolic link"));
        let special = listing.special.iter().map(|l| one(l, "not a regular file"));
        let mut found: Vec<String> = links.chain(special).collect();
        match listing.unnamed {
            0 => {}
            1 => found.push("1 name that is not UTF-8".to_owned()),
            n => found.push(format!("{n} names that are not UTF-8")),
        }
        found
    }

    /// Work out where `dest`, written in the document `from`, leads.
    pub fn resolve(&self, from: &str, dest: &str) -> Target {
        let broken = |why: &str| Target::Broken(why.to_owned());
        if dest.is_empty() {
            return broken("the link is empty");
        }
        // A browser drops tabs and line ends from an address and ignores
        // blanks before it, so a scheme could hide behind them.
        if dest.chars().any(|c| c.is_control() || c == '\\') || dest.trim() != dest {
            return broken(
                "the address holds a control character, a backslash or a blank at an end",
            );
        }
        if let Some(scheme) = scheme(dest) {
            return match scheme.to_ascii_lowercase().as_str() {
                "http" | "https" | "mailto" => external(dest),
                "src" => match percent_decode(dest.get(4..).unwrap_or("")) {
                    None => broken("the percent-encoding is not valid"),
                    Some(target) => match Reference::from_link(&target) {
                        Ok(reference) => Target::Source(reference),
                        Err(why) => broken(why),
                    },
                },
                _ => broken("only http, https, mailto and src addresses are used"),
            };
        }
        if dest.starts_with('/') {
            return broken("the path is absolute");
        }
        let (rest, fragment) = match dest.split_once('#') {
            Some((rest, fragment)) => (rest, Some(fragment)),
            None => (dest, None),
        };
        let written = rest.split('?').next().unwrap_or("");
        let Some(written) = percent_decode(written) else {
            return broken("the percent-encoding is not valid");
        };
        let path = if written.is_empty() {
            from.to_owned()
        } else {
            match join(from, &written) {
                Some(path) => path,
                None => return broken("the path climbs out of the documents"),
            }
        };
        let path = if self.files.contains(&path) {
            path
        } else if let Some(link) = path
            .match_indices('/')
            .map(|(at, _)| &path[..at])
            .chain(std::iter::once(path.as_str()))
            .find(|part| self.symlinks.contains(*part))
        {
            return Target::Broken(format!("{} is a symbolic link", escape_short(link, 200)));
        } else {
            let entry = ["index.md", "README.md"].iter().find_map(|name| {
                let path = if path.is_empty() {
                    (*name).to_owned()
                } else {
                    format!("{path}/{name}")
                };
                self.files.contains(&path).then_some(path)
            });
            match entry {
                Some(path) => path,
                None if path.is_empty() || self.tree.is_dir(&path) => {
                    return broken("the directory has no index.md or README.md")
                }
                None => return broken("no such file"),
            }
        };
        let Some(page) = self.pages.get(&path) else {
            return Target::File(path);
        };
        let Some(fragment) = fragment.filter(|f| !f.is_empty()) else {
            return Target::Page(path, None);
        };
        match percent_decode(fragment) {
            Some(f) if page.doc.anchors.contains(&f) => Target::Page(path, Some(f)),
            _ => broken("no heading there has that fragment"),
        }
    }
}

fn too_many(kept: usize) -> String {
    format!("links and headings that take more than {kept} bytes, counting {ITEM_BYTES} for each beside its words")
}

/// Read a document that is held alone. It has the room that all documents
/// have together where they are held at once, so none passes one check and
/// is too much for another. The error is the reason, without a name.
pub fn read_alone(text: &str) -> Result<Document, String> {
    markdown::read_within(text, &mut Room(KEPT_BYTES)).map_err(|Full| too_many(KEPT_BYTES))
}

pub fn check_size(name: &str, text: &str) -> Result<(), Refusal> {
    if text.len() > PAGE_BYTES {
        return Err(Refusal(format!(
            "{}: a document larger than {PAGE_BYTES} bytes",
            escape(name)
        )));
    }
    Ok(())
}

/// The scheme of an address: what stands before the first colon, when no
/// slash, question mark or hash comes first.
fn scheme(dest: &str) -> Option<&str> {
    let end = dest.find([':', '/', '?', '#'])?;
    dest[end..].starts_with(':').then(|| &dest[..end])
}

fn external(dest: &str) -> Target {
    let web = dest
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
    let mail = dest.len() > 7
        && dest
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"));
    match web {
        Some(host) if !mail && !host.is_ascii() => {
            Target::Broken("write the host name in its ASCII form".to_owned())
        }
        Some(host) if !mail && !host.is_empty() => Target::External,
        _ if mail => Target::External,
        _ => Target::Broken("the address has no host".to_owned()),
    }
}

/// Follow a relative path from the directory of `from`. `None` when it
/// climbs out.
fn join(from: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::{join, Docs, Target, ITEM_BYTES};

    #[test]
    fn paths_are_followed_and_cannot_climb_out() {
        assert_eq!(join("a/b.md", "c.md").as_deref(), Some("a/c.md"));
        assert_eq!(join("a/b.md", "../c.md").as_deref(), Some("c.md"));
        assert_eq!(join("a/b.md", "../../c.md"), None);
        assert_eq!(join("b.md", "x//./y.md").as_deref(), Some("x/y.md"));
    }

    #[test]
    fn links_and_headings_are_limited_over_all_documents() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.md"), "# ab\n").expect("write");
        std::fs::write(dir.path().join("b.md"), "[cde](fg)\n").expect("write");
        let open = |kept| Docs::open_within(dir.path().to_str().expect("UTF-8"), kept);
        let need = 2 * ITEM_BYTES + 2 + 5;
        let docs = open(need).expect("open");
        assert!(docs.pages["b.md"].doc.prose.is_empty(), "kept for nothing");
        let refused = open(need - 1).map(|_| ()).expect_err("refused").0;
        assert!(
            refused.contains(": links and headings that take more than 262 bytes"),
            "{refused}"
        );
    }

    #[test]
    fn every_kind_of_link() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("docs");
        std::fs::create_dir_all(root.join("g/empty")).expect("mkdir");
        std::fs::write(dir.path().join("out.md"), "x").expect("write");
        std::fs::write(root.join("index.md"), "# Top\n").expect("write");
        std::fs::write(root.join("g/README.md"), "# One two\n").expect("write");
        std::fs::write(root.join("g/a b.txt"), "x").expect("write");
        std::os::unix::fs::symlink("../out.md", root.join("l.md")).expect("symlink");
        let docs = Docs::open(root.to_str().expect("UTF-8")).expect("open");
        let at = |dest: &str| docs.resolve("g/README.md", dest);
        let page = |p: &str, f: Option<&str>| Target::Page(p.to_owned(), f.map(str::to_owned));
        assert_eq!(at("../index.md"), page("index.md", None));
        assert_eq!(at(".."), page("index.md", None));
        assert_eq!(at("../g#one-two"), page("g/README.md", Some("one-two")));
        assert_eq!(at("#one-two"), page("g/README.md", Some("one-two")));
        assert_eq!(at("a%20b.txt?x"), Target::File("g/a b.txt".to_owned()));
        assert_eq!(at("https://example.org/x"), Target::External);
        assert_eq!(at("MAILTO:a@example.org"), Target::External);
        assert!(matches!(at("src:a.rs#L1"), Target::Source(_)));
        for bad in [
            "",
            "/index.md",
            "//example.org/x",
            "../../out.md",
            "%2e%2e/%2e%2e/out.md",
            "../l.md",
            "none.md",
            "empty",
            "#three",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "java\tscript:alert(1)",
            " javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "vbscript:x",
            "https:\\\\example.org",
            "https:///x",
            "https:example.org",
            "http:a\u{e9}/x",
            "https:\u{e9}x",
            "https://ex\u{e4}mple.org/",
            "src:",
            "src:a.rs#3",
            "%zz",
        ] {
            assert!(
                matches!(at(bad), Target::Broken(_)),
                "{bad:?}: {:?}",
                at(bad)
            );
        }
    }
}
