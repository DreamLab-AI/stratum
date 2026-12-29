//! One document as one HTML page. The page is written here event by event,
//! so that every string from a file passes through [`html`] or [`address`].

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Tag, TagEnd};

use crate::{
    checks::diagrams::is_diagram,
    docs::{Docs, Target},
    markdown::{language, parser, split, Anchors, Lines},
    report::{escape, escape_short, Refusal},
    svg::Size,
};

/// The policy of every page: a style sheet and pictures from beside it and
/// nothing else, so no script, frame, form or font.
const POLICY: &str =
    "default-src 'none'; style-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'";

/// The most bytes of one page. A link is written out with its whole path,
/// so a short document full of links to a deep directory makes a long page.
const PAGE_OUT: usize = 32 << 20;

/// Escape text for HTML, in an element or between double quotes.
pub fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encode a path or a fragment. A colon is encoded too, so that no
/// file name can be read as a scheme.
pub fn address(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An outside address as written, with what HTML or a browser could read
/// another way percent-encoded.
fn external(dest: &str) -> String {
    let mut out = String::with_capacity(dest.len());
    for b in dest.bytes() {
        if b.is_ascii_graphic() && !b"\"'<>`{}|^\\".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    html(&out)
}

/// What the site knows about its pages and pictures.
pub trait Site {
    /// The page written for a document.
    fn page(&self, document: &str) -> Option<String>;
    /// The size of a picture that is copied, or why it is not.
    fn picture(&mut self, file: &str) -> Result<Size, String>;
}

/// What the page around the text needs.
pub struct Shell<'a> {
    pub product: &'a str,
    pub lang: &'a str,
    /// Links to the contents and its sections: address, words.
    pub nav: &'a [(String, String)],
}

/// Something in a document that did not come out as its author meant.
pub struct Note {
    pub line: usize,
    pub what: String,
}

pub struct Rendered {
    pub body: String,
    pub notes: Vec<Note>,
    /// HTML comments, which are left out.
    pub comments: usize,
}

impl Shell<'_> {
    /// A whole page. `up` leads from it to the root of the site.
    pub fn wrap(&self, title: &str, up: &str, body: &str) -> String {
        let nav: String = self
            .nav
            .iter()
            .map(|(to, words)| format!("<li><a href=\"{up}{to}\">{}</a></li>", html(words)))
            .collect();
        format!(
            "<!doctype html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <title>{} - {}</title>\n<link rel=\"stylesheet\" href=\"{up}docs.css\">\n</head>\n\
             <body>\n<a class=\"skip\" href=\"#page:main\">Skip to content</a>\n\
             <header><p>{}</p></header>\n<div class=\"layout\">\n\
             <nav aria-label=\"Sections\"><ul>{nav}</ul></nav>\n\
             <main id=\"page:main\">\n{body}</main>\n</div>\n</body>\n</html>\n",
            html(self.lang),
            html(title),
            html(self.product),
            html(self.product),
        )
    }
}

/// The way from a page to the root of the site.
pub fn up(page: &str) -> String {
    "../".repeat(page.matches('/').count())
}

struct Picture {
    dest: String,
    title: String,
    alt: String,
    line: usize,
    /// Pictures inside this one's alternative text.
    depth: usize,
}

/// Render the document `name`. `title` heads the page when the document
/// has no heading of level 1.
pub fn render(
    docs: &Docs,
    name: &str,
    title: &str,
    site: &mut dyn Site,
) -> Result<Rendered, Refusal> {
    let Some(page) = docs.pages.get(name) else {
        return Err(Refusal(format!("{}: no such document", escape(name))));
    };
    let (meta, body, first) = split(&page.text);
    let lines = Lines::new(body, first);
    let up = up(name);
    let mut out = String::new();
    let mut notes: Vec<Note> = Vec::new();
    let mut comments = 0usize;
    if let Some(question) = meta.get("question").and_then(|m| m.one()) {
        out.push_str(&format!("<p class=\"question\">{}</p>\n", html(question)));
    }

    if page.doc.title.is_none() {
        out.push_str(&format!("<h1>{}</h1>\n", html(title)));
    }

    let mut anchors = Anchors::default();
    // The headings in order, with the fragment each is given: a heading's
    // words are complete only after its start has been written.
    let mut fragments = heading_words(body)
        .into_iter()
        .map(|words| anchors.give(&words))
        .collect::<Vec<_>>()
        .into_iter();
    let mut closers: Vec<String> = Vec::new();
    let mut picture: Option<Picture> = None;
    let mut raw: Option<String> = None;
    let mut fence: Option<(String, String, usize)> = None;
    let mut aligns: Vec<Alignment> = Vec::new();
    let (mut column, mut in_head) = (0usize, false);
    // Whether the paragraph being read, and the block before, is a picture
    // and nothing else: that picture stands for the diagram source after it.
    let (mut pictures, mut others) = (0usize, 0usize);
    let mut after_picture = false;

    for (event, at) in parser(body).into_offset_iter() {
        if out.len() > PAGE_OUT {
            return Err(Refusal(format!(
                "{}: its page would be larger than {PAGE_OUT} bytes",
                escape(name)
            )));
        }
        let line = lines.at(at.start);
        // Inside a picture only its words count: they are its alternative
        // text.
        if let Some(open) = &mut picture {
            match event {
                Event::Text(t) | Event::Code(t) => open.alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => open.alt.push(' '),
                Event::Start(Tag::Image { .. }) => open.depth += 1,
                Event::End(TagEnd::Image) if open.depth > 0 => open.depth -= 1,
                Event::End(TagEnd::Image) => {
                    if let Some(done) = picture.take() {
                        if show(docs, name, &up, &done, site, &mut out, &mut notes) {
                            pictures += 1;
                        } else {
                            others += 1;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if let Some((_, code, _)) = &mut fence {
            match event {
                Event::Text(t) => {
                    code.push_str(&t);
                    continue;
                }
                Event::End(TagEnd::CodeBlock) => {
                    if let Some((language, code, line)) = fence.take() {
                        if is_diagram(&language) {
                            if !after_picture {
                                out.push_str("<p class=\"notice\">No picture of this diagram is given. Its source is below.</p>\n");
                                notes.push(Note {
                                    line,
                                    what: format!("a {language} diagram has no picture directly before it, so a reader sees its source"),
                                });
                            }
                            out.push_str(&format!("<details><summary>Diagram source ({language})</summary><pre tabindex=\"0\"><code>{}</code></pre></details>\n", html(&code)));
                        } else {
                            out.push_str(&format!(
                                "<pre tabindex=\"0\"><code>{}</code></pre>\n",
                                html(&code)
                            ));
                        }
                    }
                    after_picture = false;
                    continue;
                }
                _ => continue,
            }
        }
        match event {
            Event::Text(t) => match &mut raw {
                Some(raw) => raw.push_str(&t),
                None => {
                    others += usize::from(!t.trim().is_empty());
                    out.push_str(&html(&t));
                }
            },
            Event::Code(t) => {
                others += 1;
                out.push_str(&format!("<code>{}</code>", html(&t)));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>\n"),
            Event::Rule => {
                after_picture = false;
                out.push_str("<hr>\n");
            }
            Event::TaskListMarker(done) => {
                out.push_str(if done { "[done] " } else { "[to do] " });
            }
            Event::Html(t) => {
                if let Some(raw) = &mut raw {
                    raw.push_str(&t);
                }
            }
            Event::InlineHtml(t) => {
                if is_comment(&t) {
                    comments += 1;
                } else if matches!(&*t, "<br>" | "<br/>" | "<br />") {
                    out.push_str("<br>");
                } else {
                    others += 1;
                    out.push_str(&html(&t));
                }
            }
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    (pictures, others) = (0, 0);
                    out.push_str("<p>");
                }
                Tag::Heading { level, .. } => {
                    after_picture = false;
                    let id = fragments.next().unwrap_or_default();
                    out.push_str(&format!("<{level} id=\"{}\">", html(&id)));
                }
                Tag::BlockQuote(_) => {
                    after_picture = false;
                    out.push_str("<blockquote>\n");
                }
                Tag::CodeBlock(kind) => {
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => language(&info),
                        CodeBlockKind::Indented => String::new(),
                    };
                    fence = Some((language, String::new(), line));
                }
                Tag::HtmlBlock => raw = Some(String::new()),
                Tag::List(first) => {
                    after_picture = false;
                    out.push_str(&match first {
                        None => "<ul>\n".to_owned(),
                        Some(1) => "<ol>\n".to_owned(),
                        Some(n) => format!("<ol start=\"{n}\">\n"),
                    });
                }
                Tag::Item => {
                    after_picture = false;
                    out.push_str("<li>");
                }
                Tag::Table(columns) => {
                    after_picture = false;
                    aligns = columns;
                    out.push_str("<div class=\"table\" role=\"region\" aria-label=\"Table\" tabindex=\"0\"><table>\n");
                }
                Tag::TableHead => {
                    (column, in_head) = (0, true);
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => {
                    column = 0;
                    out.push_str("<tr>");
                }
                Tag::TableCell => {
                    out.push_str(if in_head { "<th scope=\"col\"" } else { "<td" });
                    match aligns.get(column) {
                        Some(Alignment::Center) => out.push_str(" class=\"centre\""),
                        Some(Alignment::Right) => out.push_str(" class=\"right\""),
                        _ => {}
                    }
                    out.push('>');
                    column += 1;
                }
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Link {
                    dest_url, title, ..
                } => {
                    others += 1;
                    let link = follow(docs, name, &up, &dest_url, &title, site);
                    if let Some(why) = link.unlinked {
                        notes.push(Note {
                            line,
                            what: format!(
                                "a link is shown as plain words: {}: {why}",
                                escape_short(&dest_url, 200)
                            ),
                        });
                    }
                    out.push_str(&link.open);
                    closers.push(link.close);
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    picture = Some(Picture {
                        dest: dest_url.into_string(),
                        title: title.into_string(),
                        alt: String::new(),
                        line,
                        depth: 0,
                    });
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    after_picture = pictures == 1 && others == 0;
                    out.push_str("</p>\n");
                }
                TagEnd::Heading(level) => out.push_str(&format!("</{level}>\n")),
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>\n"),
                TagEnd::HtmlBlock => {
                    if let Some(raw) = raw.take() {
                        if is_comment(raw.trim()) {
                            comments += 1;
                        } else {
                            after_picture = false;
                            out.push_str(&format!("<p>{}</p>\n", html(raw.trim())));
                        }
                    }
                }
                TagEnd::List(ordered) => {
                    out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
                }
                TagEnd::Item => out.push_str("</li>\n"),
                TagEnd::Table => out.push_str("</tbody></table></div>\n"),
                TagEnd::TableHead => {
                    in_head = false;
                    out.push_str("</tr></thead>\n<tbody>\n");
                }
                TagEnd::TableRow => out.push_str("</tr>\n"),
                TagEnd::TableCell => out.push_str(if in_head { "</th>" } else { "</td>" }),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link => out.push_str(&closers.pop().unwrap_or_default()),
                _ => {}
            },
            _ => {}
        }
    }
    Ok(Rendered {
        body: out,
        notes,
        comments,
    })
}

/// The two ends of a link, and why it is not one when it is not.
struct Followed {
    open: String,
    close: String,
    unlinked: Option<String>,
}

fn follow(
    docs: &Docs,
    from: &str,
    up: &str,
    dest: &str,
    title: &str,
    site: &mut dyn Site,
) -> Followed {
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(" title=\"{}\"", html(title))
    };
    let anchor = |href: &str, more: &str| Followed {
        open: format!("<a href=\"{href}\"{title}{more}>"),
        close: "</a>".to_owned(),
        unlinked: None,
    };
    let words = |why: String| Followed {
        open: "<span class=\"unlinked\">".to_owned(),
        close: "</span>".to_owned(),
        unlinked: Some(why),
    };
    match docs.resolve(from, dest) {
        Target::External => anchor(&external(dest), " rel=\"noopener noreferrer\""),
        Target::Page(document, fragment) => match site.page(&document) {
            Some(page) => {
                let fragment = fragment.map_or(String::new(), |f| format!("#{}", address(&f)));
                anchor(&format!("{up}{}{fragment}", address(&page)), "")
            }
            None => words("the document is not part of the site".to_owned()),
        },
        Target::File(file) => match site.picture(&file) {
            Ok(_) => anchor(&format!("{up}{}", address(&file)), ""),
            Err(why) => words(why),
        },
        // The source is not published, so its place is written out.
        Target::Source(reference) => {
            let lines = match reference.range {
                None => String::new(),
                Some(r) if r.start == r.end => format!(":{}", r.start),
                Some(r) => format!(":{}-{}", r.start, r.end),
            };
            Followed {
                open: "<span class=\"source\">".to_owned(),
                close: format!(" <code>{}{lines}</code></span>", html(&reference.path)),
                unlinked: None,
            }
        }
        Target::Broken(why) => words(why),
    }
}

/// Write a picture, or its words when it cannot be shown.
fn show(
    docs: &Docs,
    from: &str,
    up: &str,
    picture: &Picture,
    site: &mut dyn Site,
    out: &mut String,
    notes: &mut Vec<Note>,
) -> bool {
    let found = match docs.resolve(from, &picture.dest) {
        Target::File(file) => site.picture(&file).map(|size| (file, size)),
        Target::Broken(why) => Err(why),
        Target::External => Err("a picture is not loaded from another host".to_owned()),
        Target::Page(..) | Target::Source(_) => Err("not a picture".to_owned()),
    };
    let alt = picture.alt.trim();
    let mut note = |what: String| {
        notes.push(Note {
            line: picture.line,
            what,
        });
    };
    match found {
        Ok((file, size)) => {
            if alt.is_empty() {
                note(format!(
                    "a picture has no alternative text: {}",
                    escape_short(&picture.dest, 200)
                ));
            }
            out.push_str(&format!(
                "<img src=\"{up}{}\" alt=\"{}\"",
                address(&file),
                html(alt)
            ));
            if !picture.title.is_empty() {
                out.push_str(&format!(" title=\"{}\"", html(&picture.title)));
            }
            if let Some((width, height)) = size {
                out.push_str(&format!(" width=\"{width}\" height=\"{height}\""));
            }
            out.push('>');
            true
        }
        Err(why) => {
            note(format!(
                "a picture is left out: {}: {why}",
                escape_short(&picture.dest, 200)
            ));
            out.push_str(&format!(
                "<span class=\"unlinked\">[picture not shown: {}]</span>",
                html(if alt.is_empty() {
                    "no description"
                } else {
                    alt
                })
            ));
            false
        }
    }
}

fn is_comment(raw: &str) -> bool {
    raw.strip_prefix("<!--")
        .and_then(|r| r.strip_suffix("-->"))
        .is_some_and(|inner| !inner.contains("-->"))
}

/// The words of every heading, as the anchors are made from them.
fn heading_words(body: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut inside = false;
    for event in parser(body) {
        match event {
            Event::Start(Tag::Heading { .. }) => {
                inside = true;
                found.push(String::new());
            }
            Event::End(TagEnd::Heading(_)) => inside = false,
            Event::Text(t) | Event::Code(t) if inside => {
                if let Some(words) = found.last_mut() {
                    words.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak if inside => {
                if let Some(words) = found.last_mut() {
                    words.push(' ');
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{address, external, html, is_comment};

    #[test]
    fn escaping_for_each_place() {
        assert_eq!(
            html("<a href=\"x\">'&"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;"
        );
        assert_eq!(
            address("a b/c:d\"?#%\u{e9}.html"),
            "a%20b/c%3Ad%22%3F%23%25%C3%A9.html"
        );
        assert_eq!(
            external("https://example.org/?a=1&b=%20\"><x>#f"),
            "https://example.org/?a=1&amp;b=%20%22%3E%3Cx%3E#f"
        );
    }

    #[test]
    fn a_comment_is_only_a_comment() {
        assert!(is_comment("<!-- a -->"));
        assert!(!is_comment("<!-- a --><b> <!-- c -->"));
        assert!(!is_comment("<b>"));
    }
}
