//! Static evidence from one HTML document.
//!
//! Parses the text as a browser would, without running scripts or applying
//! styles, and reports the title, language, canonical link, description,
//! robots `noindex`, viewport, headings, the length of the main text, and
//! whether each JSON-LD block parses and each `FAQPage` question and answer
//! appears in the visible body.

use ego_tree::{iter::Edge, NodeId, NodeRef};
use scraper::{Html, Node};
use serde::Serialize;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

/// What one HTML document says about itself, read without running it.
#[derive(Serialize)]
pub struct Report {
    pub text_length: usize,
    pub first_heading: String,
    pub noindex: bool,
    pub viewport: bool,
    pub h1: usize,
    pub title: String,
    pub language: String,
    pub canonical: String,
    pub description: String,
    pub blocks: usize,
    pub questions: usize,
    pub issues: Vec<String>,
}

const BLOCKS: [&str; 19] = [
    "p", "div", "section", "article", "main", "aside", "h1", "h2", "h3", "h4", "h5", "h6", "li",
    "br", "td", "summary", "details", "dt", "dd",
];

/// White space as the HTML and ECMAScript specifications define it together.
fn space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// NFC, runs of white space collapsed to one space, ends trimmed.
fn normal(text: &str) -> String {
    let composed: String = text.nfc().collect();
    composed
        .split(space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn element<'a>(node: &NodeRef<'a, Node>) -> Option<&'a scraper::node::Element> {
    node.value().as_element()
}

fn named(node: &NodeRef<Node>, name: &str) -> bool {
    element(node).is_some_and(|e| e.name() == name)
}

/// Text under `node`, leaving out every subtree `skip` rejects. With
/// `spaced`, block elements are set off by spaces so words do not join.
fn text(node: NodeRef<Node>, skip: fn(&scraper::node::Element) -> bool, spaced: bool) -> String {
    let mut out = String::new();
    let mut skipping: Option<NodeId> = None;
    for edge in node.traverse() {
        match edge {
            Edge::Open(n) => {
                if skipping.is_some() {
                    continue;
                }
                match n.value() {
                    Node::Text(t) => out.push_str(t),
                    Node::Element(e) if skip(e) => skipping = Some(n.id()),
                    Node::Element(e) if spaced && BLOCKS.contains(&e.name()) => out.push(' '),
                    _ => {}
                }
            }
            Edge::Close(n) => {
                if skipping == Some(n.id()) {
                    skipping = None;
                } else if skipping.is_none()
                    && spaced
                    && element(&n).is_some_and(|e| BLOCKS.contains(&e.name()))
                {
                    out.push(' ');
                }
            }
        }
    }
    out
}

/// What a reader cannot see: scripts, styles, templates, noscript, `hidden`.
fn unseen(e: &scraper::node::Element) -> bool {
    matches!(e.name(), "script" | "style" | "template" | "noscript") || e.attr("hidden").is_some()
}

/// What is not main content: the above without `hidden`, plus drawings and
/// anything marked `aria-hidden="true"`.
fn decorative(e: &scraper::node::Element) -> bool {
    matches!(
        e.name(),
        "script" | "style" | "noscript" | "svg" | "template"
    ) || e.attr("aria-hidden") == Some("true")
}

fn content(node: NodeRef<Node>) -> String {
    text(node, unseen, true)
}

/// `null` is nothing, an array is its items, anything else is one item.
fn many(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

fn is_faq(kind: &Value) -> bool {
    let Some(kind) = kind.as_str() else {
        return false;
    };
    let name = kind
        .strip_prefix("https://schema.org/")
        .or_else(|| kind.strip_prefix("http://schema.org/"))
        .unwrap_or(kind);
    name == "FAQPage"
}

struct Faq<'a> {
    body: &'a str,
    questions: usize,
    issues: Vec<String>,
}

impl Faq<'_> {
    /// A question or answer must be text that appears in the visible body.
    fn matched(&mut self, value: Option<&Value>, label: &str) {
        let found = value
            .and_then(Value::as_str)
            .map(|markup| normal(&content(Html::parse_fragment(markup).tree.root())))
            .is_some_and(|text| !text.is_empty() && self.body.contains(&text));
        if !found {
            self.issues
                .push(format!("{label} missing or unmatched in body"));
        }
    }

    fn inspect(&mut self, item: &Value) {
        for node in many(Some(item)) {
            let Some(object) = node.as_object() else {
                if !node.is_array() {
                    self.issues.push("Expected JSON-LD object".into());
                }
                continue;
            };
            if let Some(graph) = object.get("@graph") {
                let empty = match graph {
                    Value::Null | Value::Bool(false) => true,
                    Value::String(s) => s.is_empty(),
                    Value::Number(n) => n.as_f64() == Some(0.0),
                    _ => false,
                };
                // serde_json bounds nesting when it parses, so this ends.
                if !empty {
                    self.inspect(graph);
                }
            }
            if !many(object.get("@type")).into_iter().any(is_faq) {
                continue;
            }
            let entities = many(object.get("mainEntity"));
            if entities.is_empty() {
                self.issues.push("FAQPage has no questions".into());
            }
            for question in entities {
                self.questions += 1;
                let label = format!("Question {}", self.questions);
                self.matched(question.get("name"), &label);
                let answers = many(question.get("acceptedAnswer"));
                if answers.is_empty() {
                    self.issues.push(format!("{label} has no accepted answer"));
                }
                for answer in answers {
                    self.matched(answer.get("text"), &format!("{label} answer"));
                }
            }
        }
    }
}

/// Parse `html` as a document and report on it.
pub fn check(html: &str) -> Report {
    let document = Html::parse_document(html);
    // Template contents are inert: leave them out, as a browser's tree does.
    let mut nodes = Vec::new();
    let mut inert: Option<NodeId> = None;
    for edge in document.tree.root().traverse() {
        match edge {
            Edge::Open(n) if inert.is_none() => {
                if named(&n, "template") {
                    inert = Some(n.id());
                }
                nodes.push(n);
            }
            Edge::Close(n) if inert == Some(n.id()) => inert = None,
            _ => {}
        }
    }
    let first = |name: &str| nodes.iter().copied().find(|n| named(n, name));
    let attr = |node: Option<NodeRef<Node>>, key: &str| {
        node.and_then(|n| element(&n))
            .and_then(|e| e.attr(key))
            .unwrap_or_default()
            .to_owned()
    };
    let metas = |key: &str| {
        let key = key.to_owned();
        nodes.iter().copied().filter(move |n| {
            named(n, "meta")
                && element(n)
                    .and_then(|e| e.attr("name"))
                    .is_some_and(|name| name.to_lowercase() == key)
        })
    };

    let body = first("body")
        .map(|b| normal(&content(b)))
        .unwrap_or_default();
    let scripts: Vec<_> = nodes
        .iter()
        .copied()
        .filter(|n| {
            named(n, "script")
                && element(n)
                    .and_then(|e| e.attr("type"))
                    .is_some_and(|t| t.to_lowercase().trim_matches(space) == "application/ld+json")
        })
        .collect();
    let mut faq = Faq {
        body: &body,
        questions: 0,
        issues: Vec::new(),
    };
    for (index, script) in scripts.iter().enumerate() {
        let source: String = script
            .children()
            .filter_map(|n| n.value().as_text().map(|t| t.to_string()))
            .collect();
        match serde_json::from_str::<Value>(&source) {
            Ok(data) => faq.inspect(&data),
            Err(_) => faq
                .issues
                .push(format!("Invalid JSON-LD block {}", index + 1)),
        }
    }

    let title = nodes
        .iter()
        .copied()
        .find(|n| named(n, "title") && n.parent().is_some_and(|p| named(&p, "head")));
    let robots: Vec<String> = metas("robots")
        .flat_map(|n| {
            attr(Some(n), "content")
                .to_lowercase()
                .split(|c| space(c) || c == ',')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    let root = first("main")
        .or_else(|| {
            nodes
                .iter()
                .copied()
                .find(|n| element(n).is_some_and(|e| e.attr("id") == Some("root")))
        })
        .or_else(|| first("body"));
    let headings: Vec<String> = nodes
        .iter()
        .copied()
        .filter(|n| named(n, "h1"))
        .map(|n| normal(&content(n)))
        .collect();
    Report {
        text_length: root
            .map(|n| normal(&text(n, decorative, false)).encode_utf16().count())
            .unwrap_or(0),
        first_heading: headings.first().cloned().unwrap_or_default(),
        noindex: robots.iter().any(|r| r == "noindex" || r == "none"),
        viewport: !attr(metas("viewport").next(), "content").is_empty(),
        h1: headings.iter().filter(|h| !h.is_empty()).count(),
        title: title.map(|n| normal(&content(n))).unwrap_or_default(),
        language: attr(first("html"), "lang"),
        canonical: attr(
            nodes.iter().copied().find(|n| {
                named(n, "link") && element(n).is_some_and(|e| e.attr("rel") == Some("canonical"))
            }),
            "href",
        ),
        description: attr(
            nodes.iter().copied().find(|n| {
                named(n, "meta")
                    && element(n).is_some_and(|e| e.attr("name") == Some("description"))
            }),
            "content",
        ),
        blocks: scripts.len(),
        questions: faq.questions,
        issues: faq.issues,
    }
}
