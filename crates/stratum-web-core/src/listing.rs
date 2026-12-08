//! Container listings: the JSON-LD the pod server answers a container with.

use serde_json::Value as Json;
use stratum_node_core::PodPath;

/// The names `ldp:contains` can appear under in the JSON-LD the pod server
/// writes: compacted with the `ldp` prefix, compacted to a bare term, or
/// expanded. The same three the command-line client reads.
const CONTAINS_KEYS: [&str; 3] = [
    "ldp:contains",
    "contains",
    "http://www.w3.org/ns/ldp#contains",
];

/// What a listed child is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryKind {
    /// A container: its path ends in `/`.
    Folder,
    /// A resource.
    File,
    /// An access-rules document (`.acl`): shown and downloadable, never
    /// deleted from this page.
    AccessRules,
}

/// One child of a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The last segment, without a trailing `/`.
    pub name: String,
    /// The child's full path.
    pub path: PodPath,
    /// What it is.
    pub kind: EntryKind,
}

/// The children of a container, folders first and then by name.
///
/// The pod server's listing names each child and says whether it is a
/// container. It carries no size and no modification time, so the page
/// shows neither.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    /// The children that may be followed.
    pub entries: Vec<Entry>,
    /// How many listed children were not: another origin, another pod, not
    /// directly inside the container, or a path the gate would refuse.
    pub refused: usize,
}

impl Listing {
    /// Reads the listing `body` of `container`, served at `origin`.
    ///
    /// A child's `@id` may be an absolute URL on exactly `origin`, a
    /// root-relative path or a relative path. It is kept only when it parses
    /// as a pod path (so no dot segment is ever resolved away), is in the
    /// same pod and is directly inside the container. Everything else is
    /// counted in [`refused`](Self::refused) and never shown or followed.
    ///
    /// Returns `None` when the body is not JSON.
    ///
    /// # Examples
    ///
    /// ```
    /// use stratum_node_core::{DidNostr, PodPath};
    /// use stratum_web_core::{EntryKind, Listing};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
    /// let root = PodPath::pod_root(&owner);
    /// let body = format!(
    ///     r#"{{"@id":"{root}","ldp:contains":[{{"@id":"{root}notes.txt"}},{{"@id":"{root}docs/"}}]}}"#
    /// );
    /// let listing = Listing::parse("https://stratum.example", &root, body.as_bytes()).ok_or("json")?;
    /// assert_eq!(listing.entries[0].name, "docs");
    /// assert_eq!(listing.entries[0].kind, EntryKind::Folder);
    /// assert_eq!(listing.entries[1].name, "notes.txt");
    /// # Ok(())
    /// # }
    /// ```
    pub fn parse(origin: &str, container: &PodPath, body: &[u8]) -> Option<Self> {
        let value: Json = serde_json::from_slice(body).ok()?;
        let nodes: Vec<&Json> = match value.get("@graph").and_then(Json::as_array) {
            Some(graph) => graph.iter().collect(),
            None => match &value {
                Json::Array(items) => items.iter().collect(),
                other => vec![other],
            },
        };
        let mut ids = Vec::new();
        for node in nodes {
            for key in CONTAINS_KEYS {
                match node.get(key) {
                    Some(Json::Array(items)) => ids.extend(items.iter()),
                    Some(item) => ids.push(item),
                    None => {}
                }
            }
        }
        let mut listing = Self::default();
        for item in ids {
            let id = match item {
                Json::String(id) => Some(id.as_str()),
                Json::Object(map) => map.get("@id").and_then(Json::as_str),
                _ => None,
            };
            match id.and_then(|id| resolve(origin, container, id)) {
                Some(path) if !listing.entries.iter().any(|e| e.path == path) => {
                    listing.entries.push(entry(container, path));
                }
                Some(_) => {}
                None => listing.refused += 1,
            }
        }
        listing
            .entries
            .sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
        Some(listing)
    }
}

/// Builds the entry for a child already known to be directly inside
/// `container`.
fn entry(container: &PodPath, path: PodPath) -> Entry {
    let rest = &path.as_str()[container.as_str().len()..];
    let name = rest.strip_suffix('/').unwrap_or(rest).to_owned();
    let kind = if path.is_container() {
        EntryKind::Folder
    } else if path.is_acl() {
        EntryKind::AccessRules
    } else {
        EntryKind::File
    };
    Entry { name, path, kind }
}

/// Resolves a listed `@id` against `<origin><container>`, or `None` when it
/// may not be followed.
fn resolve(origin: &str, container: &PodPath, id: &str) -> Option<PodPath> {
    if id.is_empty()
        || id.contains(['?', '#', '%'])
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let path = if id.contains("://") {
        let rest = id.strip_prefix(origin)?;
        rest.starts_with('/').then(|| rest.to_owned())?
    } else if id.starts_with("//") {
        return None;
    } else if id.starts_with('/') {
        id.to_owned()
    } else if id
        .split('/')
        .next()
        .is_some_and(|first| first.contains(':'))
    {
        return None;
    } else {
        format!("{}{id}", container.as_str())
    };
    let child = PodPath::parse(&path).ok()?;
    if child.owner() != container.owner() {
        return None;
    }
    let rest = child.as_str().strip_prefix(container.as_str())?;
    let name = rest.strip_suffix('/').unwrap_or(rest);
    (!name.is_empty() && !name.contains('/')).then_some(child)
}

#[cfg(test)]
mod tests {
    use stratum_node_core::DidNostr;

    use super::*;

    const ORIGIN: &str = "https://stratum.example";
    const A: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    const B: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";

    fn docs() -> PodPath {
        let owner = DidNostr::from_hex(A).expect("a valid key");
        PodPath::pod_root(&owner).join("docs/").expect("valid")
    }

    fn parse(body: &Json) -> Listing {
        Listing::parse(ORIGIN, &docs(), body.to_string().as_bytes()).expect("json")
    }

    #[test]
    fn the_observed_shape_is_read() {
        // The shape solid-pod-rs writes, as recorded in the Step 2 spike.
        let listing = parse(&serde_json::json!({
            "@context": {"ldp": "http://www.w3.org/ns/ldp#"},
            "@id": format!("/pods/{A}/docs/"),
            "@type": ["ldp:Container", "ldp:BasicContainer", "ldp:Resource"],
            "ldp:contains": [
                {"@id": format!("/pods/{A}/docs/b.txt"), "@type": ["ldp:Resource"]},
                {"@id": format!("/pods/{A}/docs/sub/"), "@type": ["ldp:Container"]},
                {"@id": format!("/pods/{A}/docs/a.txt"), "@type": ["ldp:Resource"]},
                {"@id": format!("/pods/{A}/docs/.acl"), "@type": ["ldp:Resource"]},
            ],
        }));
        let shown: Vec<(&str, EntryKind)> = listing
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect();
        assert_eq!(
            shown,
            [
                ("sub", EntryKind::Folder),
                ("a.txt", EntryKind::File),
                ("b.txt", EntryKind::File),
                (".acl", EntryKind::AccessRules),
            ]
        );
        assert_eq!(listing.refused, 0);
    }

    #[test]
    fn every_spelling_of_contains_and_of_an_id_is_read() {
        let absolute = format!("{ORIGIN}/pods/{A}/docs/abs.txt");
        let listing = parse(&serde_json::json!({
            "@graph": [
                {"contains": {"@id": "rel.txt"}},
                {"http://www.w3.org/ns/ldp#contains": [absolute, "rel.txt"]},
            ],
        }));
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["abs.txt", "rel.txt"],
            "a repeated child is listed once"
        );
    }

    #[test]
    fn a_child_outside_the_container_is_never_followed() {
        let refused = [
            format!("/pods/{B}/docs/other-pod.txt"),
            format!("/pods/{A}/elsewhere.txt"),
            format!("/pods/{A}/docs/deep/er.txt"),
            format!("/pods/{A}/docs/"),
            format!("https://evil.example/pods/{A}/docs/x.txt"),
            format!("{ORIGIN}.evil.example/pods/{A}/docs/x.txt"),
            format!("//evil.example/pods/{A}/docs/x.txt"),
            "javascript:alert(1)".to_owned(),
            "../up.txt".to_owned(),
            "a%2fb".to_owned(),
            "with space".to_owned(),
            "q?x=1".to_owned(),
            String::new(),
        ];
        let listing = parse(&serde_json::json!({
            "ldp:contains": refused.iter().map(|id| serde_json::json!({"@id": id})).collect::<Vec<_>>(),
        }));
        assert_eq!(listing.entries, [], "nothing is shown");
        assert_eq!(listing.refused, refused.len());
        let no_id = parse(&serde_json::json!({"ldp:contains": [{"@type": ["ldp:Resource"]}, 7]}));
        assert_eq!(no_id.refused, 2);
    }

    #[test]
    fn a_body_that_is_not_json_is_not_a_listing() {
        assert_eq!(Listing::parse(ORIGIN, &docs(), b"<html>"), None);
        let empty = Listing::parse(ORIGIN, &docs(), b"{}").expect("json");
        assert_eq!(empty, Listing::default());
    }
}
