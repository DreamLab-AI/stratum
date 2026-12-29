//! `site`: the documents as a directory of plain HTML pages.
//!
//! The pages are written into a new directory beside the one asked for,
//! and that directory is given its name only when everything is in it, by a
//! rename that fails if the name has been taken meanwhile.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write as _,
    os::unix::fs::DirBuilderExt as _,
    path::{Path, PathBuf},
};

use rustix::fs::{renameat_with, RenameFlags, CWD};
use serde_json::{json, Value};

use crate::{
    docs::Docs,
    page::{address, html, render, Shell, Site},
    report::{count, escape, Refusal, Report},
    svg::{self, Size},
    tree::text_of,
};

const PICTURE_LIMIT: u64 = 32 << 20;
/// The most bytes of one site.
const SITE_LIMIT: usize = 1 << 30;
/// The most places to look at that are listed. All are counted.
const LISTED: usize = 5_000;
/// Sections listed in the navigation of every page. With more, only the
/// contents page lists them.
const NAV_LIMIT: usize = 40;
const STYLE: &str = include_str!("../docs.css");

/// What the person building the site says about it.
pub struct Labels<'a> {
    pub title: &'a str,
    pub lang: &'a str,
    pub revision: Option<&'a str>,
}

struct Pages<'a> {
    docs: &'a Docs,
    names: BTreeMap<String, String>,
    /// Pictures looked at: their size, or why they are held back.
    pictures: BTreeMap<String, Result<Size, String>>,
    work: &'a Work,
    /// A picture could not be written, so there will be no site.
    failed: Option<Refusal>,
}

impl Site for Pages<'_> {
    fn page(&self, document: &str) -> Option<String> {
        self.names.get(document).cloned()
    }

    fn picture(&mut self, file: &str) -> Result<Size, String> {
        if let Some(known) = self.pictures.get(file) {
            return known.clone();
        }
        let result = self.copy(file);
        self.pictures.insert(file.to_owned(), result.clone());
        result
    }
}

impl Pages<'_> {
    fn copy(&mut self, file: &str) -> Result<Size, String> {
        let end = file
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(
            end.as_str(),
            "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp"
        ) {
            return Err("only documents and pictures are part of the site".to_owned());
        }
        let bytes = self
            .docs
            .tree
            .bytes(file, PICTURE_LIMIT)
            .map_err(|e| e.reason())?;
        let starts = |mark: &[u8]| bytes.starts_with(mark);
        let size = match end.as_str() {
            "svg" => {
                let text = text_of(bytes.clone()).map_err(|e| e.reason())?;
                svg::inspect(&text).map_err(|why| format!("the drawing is held back: {why}"))?
            }
            "png" if starts(b"\x89PNG\r\n\x1a\n") => None,
            "jpg" | "jpeg" if starts(b"\xff\xd8\xff") => None,
            "gif" if starts(b"GIF8") => None,
            "webp" if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => None,
            _ => return Err("the file is not the picture its name says".to_owned()),
        };
        if let Err(refusal) = self.work.write(file, &bytes) {
            self.failed = Some(refusal);
            return Err("it could not be written".to_owned());
        }
        Ok(size)
    }
}

/// The directory being filled. Dropped before it is finished, it is taken
/// away again.
struct Work {
    dir: PathBuf,
    done: std::cell::Cell<bool>,
    written: std::cell::Cell<usize>,
}

impl Work {
    fn new(out: &Path) -> Result<Self, Refusal> {
        let name = out
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Refusal("--out has to end in the name of a new directory".to_owned()))?;
        let dir = out.with_file_name(format!(".{name}.partial-{}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o755)
            .create(&dir)
            .map_err(|e| {
                Refusal(format!(
                    "cannot create a directory beside --out: {}",
                    e.kind()
                ))
            })?;
        Ok(Self {
            dir,
            done: std::cell::Cell::new(false),
            written: std::cell::Cell::new(0),
        })
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), Refusal> {
        let path = self.dir.join(name);
        let failed =
            |e: std::io::Error| Refusal(format!("{}: cannot write: {}", escape(name), e.kind()));
        self.written.set(self.written.get() + bytes.len());
        if self.written.get() > SITE_LIMIT {
            return Err(Refusal(format!(
                "the site would be larger than {SITE_LIMIT} bytes"
            )));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut f| f.write_all(bytes))
            .map_err(failed)
    }

    fn finish(&self, out: &Path) -> Result<(), Refusal> {
        renameat_with(CWD, &self.dir, CWD, out, RenameFlags::NOREPLACE).map_err(|e| {
            Refusal(format!(
                "cannot give the finished site its name: {}",
                std::io::Error::from(e).kind()
            ))
        })?;
        self.done.set(true);
        Ok(())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        if !self.done.get() {
            // Only what this run created is in it.
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

pub fn run(docs_path: &str, out: &str, labels: &Labels) -> Result<Report, Refusal> {
    let docs = Docs::open(docs_path)?;
    let odd = docs
        .listing
        .links
        .iter()
        .chain(&docs.listing.special)
        .next();
    if let Some(odd) = odd {
        return Err(Refusal(format!(
            "{}: a symbolic link or special file; the documents to publish hold regular files only",
            escape(odd)
        )));
    }
    if docs.listing.unnamed > 0 {
        return Err(Refusal("a file name is not UTF-8".to_owned()));
    }
    let out = destination(docs_path, out)?;
    let names = names(&docs)?;
    let work = Work::new(&out)?;

    // The contents: documents at the top first, then by directory.
    let titles: BTreeMap<&String, String> = docs
        .pages
        .iter()
        .map(|(name, page)| {
            let title = page
                .doc
                .meta
                .get("title")
                .and_then(|m| m.one())
                .or(page.doc.title.as_deref())
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| stem(name).to_owned());
            (name, title)
        })
        .collect();
    let mut sections: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for name in docs.pages.keys() {
        let section = name.split_once('/').map_or("", |(dir, _)| dir);
        sections.entry(section).or_default().push(name);
    }
    let order = |name: &String| {
        docs.pages[name]
            .doc
            .meta
            .get("order")
            .and_then(|m| m.one())
            .and_then(|o| o.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    };
    for list in sections.values_mut() {
        list.sort_by_key(|name| (order(name), (*name).clone()));
    }
    let contents = if names.values().any(|n| n == "index.html") {
        "contents.html"
    } else {
        "index.html"
    };
    let mut nav = vec![(contents.to_owned(), "Contents".to_owned())];
    let named: Vec<&&str> = sections.keys().filter(|s| !s.is_empty()).collect();
    if named.len() <= NAV_LIMIT {
        nav.extend(named.iter().map(|s| {
            (
                format!("{contents}#section:{}", address(&address(s))),
                s.replace(['-', '_'], " "),
            )
        }));
    }
    let shell = Shell {
        product: labels.title,
        lang: labels.lang,
        nav: &nav,
    };

    let mut site = Pages {
        docs: &docs,
        names,
        pictures: BTreeMap::new(),
        work: &work,
        failed: None,
    };
    let mut notes: Vec<Value> = Vec::new();
    let mut shown = String::new();
    let mut comments = 0usize;
    let mut places = 0usize;
    for name in docs.pages.keys() {
        let title = &titles[name];
        let page = render(&docs, name, title, &mut site)?;
        if let Some(refusal) = site.failed.take() {
            return Err(refusal);
        }
        for note in page.notes {
            places += 1;
            if places > LISTED {
                continue;
            }
            shown.push_str(&format!("{}:{}: {}\n", escape(name), note.line, note.what));
            notes.push(json!({"file": name, "line": note.line, "what": note.what}));
        }
        comments += page.comments;
        let to = site.names[name].clone();
        let text = shell.wrap(title, &crate::page::up(name), &page.body);
        work.write(&to, text.as_bytes())?;
    }

    let mut body = format!("<h1>{}</h1>\n", html(labels.title));
    if let Some(revision) = labels.revision {
        body.push_str(&format!(
            "<p>Written from revision <code>{}</code>.</p>\n",
            html(revision)
        ));
    }
    for (section, list) in &sections {
        if !section.is_empty() {
            body.push_str(&format!(
                "<h2 id=\"section:{}\">{}</h2>\n",
                address(section),
                html(&section.replace(['-', '_'], " "))
            ));
        }
        body.push_str("<ul>\n");
        for name in list {
            body.push_str(&format!(
                "<li><a href=\"{}\">{}</a></li>\n",
                address(&site.names[*name]),
                html(&titles[name])
            ));
        }
        body.push_str("</ul>\n");
    }
    work.write(contents, shell.wrap("Contents", "", &body).as_bytes())?;
    work.write("docs.css", STYLE.as_bytes())?;

    let used = site.pictures.values().filter(|p| p.is_ok()).count();
    let unused: BTreeSet<&String> = docs
        .listing
        .files
        .iter()
        .filter(|f| !docs.pages.contains_key(*f) && !site.pictures.contains_key(*f))
        .collect();
    work.finish(&out)?;

    if places > LISTED {
        shown.push_str(&format!("{} more not listed\n", places - LISTED));
    }
    for file in &unused {
        shown.push_str(&format!("not used and not copied: {}\n", escape(file)));
    }
    shown.push_str(&format!(
        "{} and {} written, first page {contents}, {} to look at, {} left out. No page was opened in a browser.\n",
        count(docs.pages.len() + 1, "page"),
        count(used, "picture"),
        count(places, "place"),
        count(comments, "comment"),
    ));
    Ok(Report {
        text: shown,
        findings: places,
        json: json!({"check": "site", "pages": docs.pages.len() + 1, "pictures": used, "first_page": contents, "to_look_at": notes, "not_listed": places.saturating_sub(LISTED), "not_copied": unused, "comments_left_out": comments}),
    })
}

/// The new directory's path. Its parent has to exist and be outside the
/// documents, or the next build would read this one.
fn destination(docs: &str, out: &str) -> Result<PathBuf, Refusal> {
    let refuse = |why: &str| Refusal(format!("--out {}: {why}", escape(out)));
    let path = Path::new(out);
    let name = path
        .file_name()
        .ok_or_else(|| refuse("has to end in the name of a new directory"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent =
        fs::canonicalize(parent).map_err(|_| refuse("its parent directory has to exist"))?;
    let docs = fs::canonicalize(docs).map_err(|_| refuse("the documents cannot be found"))?;
    if parent.starts_with(&docs) {
        return Err(refuse("is inside the documents"));
    }
    let whole = parent.join(name);
    if fs::symlink_metadata(&whole).is_ok() {
        return Err(refuse("exists already; name a new directory"));
    }
    Ok(whole)
}

/// The page of each document: `index.md` is the page of its directory and
/// any other `name.md` is `name.html`.
fn names(docs: &Docs) -> Result<BTreeMap<String, String>, Refusal> {
    let names: BTreeMap<String, String> = docs
        .pages
        .keys()
        .map(|name| (name.clone(), format!("{}.html", stem(name))))
        .collect();
    let has = |page: &str| names.values().any(|n| n == page);
    if has("contents.html") && has("index.html") {
        return Err(Refusal(
            "contents.md: with an index.md beside it, that page's name is needed for the contents"
                .to_owned(),
        ));
    }
    let mut directories: BTreeSet<&str> = BTreeSet::new();
    for file in &docs.listing.files {
        directories.extend(file.match_indices('/').map(|(at, _)| &file[..at]));
    }
    let clash = names
        .iter()
        .find(|(_, page)| directories.contains(page.as_str()));
    if let Some((document, page)) = clash {
        return Err(Refusal(format!(
            "{}: its page {} has the name of a directory of the documents; rename one of them",
            escape(document),
            escape(page)
        )));
    }
    if let Some(taken) = ["index.html", "contents.html", "docs.css"]
        .iter()
        .find(|name| directories.contains(*name))
    {
        return Err(Refusal(format!(
            "{taken}: the site needs this name for a file, and the documents have a directory of that name"
        )));
    }
    Ok(names)
}

/// The name of a document without its one `.md`.
fn stem(name: &str) -> &str {
    name.strip_suffix(".md").unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::Work;

    /// The look at `--out` when the build starts cannot see a directory made
    /// during it. The rename has to refuse that by itself, an empty one too.
    #[test]
    fn a_name_taken_during_the_build_is_not_replaced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let out = dir.path().join("site");
        let work = Work::new(&out).expect("begin");
        work.write("a/index.html", b"new").expect("write");
        assert!(work.write("a/index.html", b"again").is_err());
        std::fs::create_dir(&out).expect("mkdir");
        assert!(work.finish(&out).is_err());
        drop(work);
        assert_eq!(std::fs::read_dir(&out).expect("read").count(), 0);
        assert_eq!(std::fs::read_dir(dir.path()).expect("read").count(), 1);
    }
}
