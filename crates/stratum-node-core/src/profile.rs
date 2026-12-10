//! The public profile document: its fixed path, the exact matcher the gate
//! uses for the unsigned read, the document and ACL a client writes, and
//! the rule that decides whether a card links its `WebID` to the owner's DID
//! and to no other DID, key or sameAs target.
//!
//! The card is plain JSON-LD at `profile/card.jsonld`, as JSS
//! (`JSS`) writes it, stored and served as `application/ld+json`. Every function here
//! is pure. The gate matches the request target with [`profile_owner`] and
//! checks what it serves with [`card_names_owner`]; the client writes
//! [`profile_card`] and [`profile_acl`] with `application/ld+json` to
//! [`profile_card_path`] and beside it.

use std::collections::HashSet;
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Value};

use crate::did::DidNostr;
use crate::pod_path::PodPath;

/// The profile document's path inside a pod, relative to the pod root:
/// `profile/card.jsonld`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::PROFILE_CARD_RELATIVE;
///
/// assert_eq!(PROFILE_CARD_RELATIVE, "profile/card.jsonld");
/// ```
pub const PROFILE_CARD_RELATIVE: &str = "profile/card.jsonld";

/// The content type the profile document is written and served with.
///
/// # Examples
///
/// ```
/// use stratum_node_core::PROFILE_CONTENT_TYPE;
///
/// assert_eq!(PROFILE_CONTENT_TYPE, "application/ld+json");
/// ```
pub const PROFILE_CONTENT_TYPE: &str = "application/ld+json";

/// The largest profile document the gate serves unsigned: 64 KiB. A larger
/// one is answered 404.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card, DidNostr, PROFILE_MAX_BYTES};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// assert!(profile_card(&owner).len() < PROFILE_MAX_BYTES);
/// # Ok(())
/// # }
/// ```
pub const PROFILE_MAX_BYTES: usize = 65_536;

/// The bytes before the key in a profile path.
const PODS_PREFIX: &[u8] = b"/pods/";

/// The bytes after the key in a profile path.
const CARD_SUFFIX: &[u8] = b"/profile/card.jsonld";

/// The length of a key in lowercase hex.
const KEY_HEX_LEN: usize = 64;

/// The scheme of every decentralised identifier, lowercase.
const DID_SCHEME: &[u8] = b"did:";

/// The deepest nesting of arrays and objects a card may have.
const MAX_DEPTH: usize = 8;

/// The fragment of the root subject, `#me`. No embedded node may take it.
const ROOT_FRAGMENT: &str = "me";

/// Properties in an allowed prefix that a card may not use, on any node.
///
/// Each one binds a key or a login identity to its subject, which the card
/// may do only through the root's `owl:sameAs` link to the owner's DID:
///
/// - `vcard:hasKey` and `vcard:key` attach key material (a key document or
///   the key itself) to the subject, which a consumer reading vCard could
///   take as a key the `WebID` holds;
/// - `foaf:openid` names a login identifier for the subject and is
///   inverse-functional, so a reasoner merges it with whatever else holds
///   the same value;
/// - `foaf:mbox_sha1sum` is the hashed form of `foaf:mbox`, an
///   inverse-functional identifier with no use as contact data.
///
/// `foaf:mbox`, `foaf:homepage`, `foaf:weblog` and `foaf:jabberID` stay
/// allowed: they are ordinary profile data. A reasoner that merges subjects
/// over such properties is outside what the rule guarantees.
const BANNED_PROPERTIES: &[&str] = &[
    "vcard:hasKey",
    "vcard:key",
    "foaf:openid",
    "foaf:mbox_sha1sum",
];

/// The context prefixes a card may declare, each only with exactly this IRI.
const PREFIXES: &[(&str, &str)] = &[
    ("foaf", "http://xmlns.com/foaf/0.1/"),
    ("owl", "http://www.w3.org/2002/07/owl#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("dct", "http://purl.org/dc/terms/"),
    ("schema", "http://schema.org/"),
    ("vcard", "http://www.w3.org/2006/vcard/ns#"),
    ("solid", "http://www.w3.org/ns/solid/terms#"),
    ("pim", "http://www.w3.org/ns/pim/space#"),
    ("ldp", "http://www.w3.org/ns/ldp#"),
    ("cid", "https://www.w3.org/ns/cid/v1#"),
    ("lws", "https://www.w3.org/ns/lws#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
];

/// The JSS context terms a card may define, with their
/// exact definitions. Terms that carry key material may be defined but never
/// used.
fn jss_terms() -> Vec<(&'static str, Value)> {
    let iri = |id: &str| json!({"@id": id, "@type": "@id"});
    vec![
        ("inbox", iri("ldp:inbox")),
        ("storage", iri("pim:storage")),
        ("oidcIssuer", iri("solid:oidcIssuer")),
        ("preferencesFile", iri("pim:preferencesFile")),
        ("publicTypeIndex", iri("solid:publicTypeIndex")),
        ("privateTypeIndex", iri("solid:privateTypeIndex")),
        ("isPrimaryTopicOf", iri("foaf:isPrimaryTopicOf")),
        ("mainEntityOfPage", iri("schema:mainEntityOfPage")),
        (
            "service",
            json!({"@id": "cid:service", "@container": "@set"}),
        ),
        ("serviceEndpoint", iri("cid:serviceEndpoint")),
        ("controller", iri("cid:controller")),
        (
            "verificationMethod",
            json!({"@id": "cid:verificationMethod", "@container": "@set"}),
        ),
        (
            "authentication",
            json!({"@id": "cid:authentication", "@type": "@id", "@container": "@set"}),
        ),
        (
            "assertionMethod",
            json!({"@id": "cid:assertionMethod", "@type": "@id", "@container": "@set"}),
        ),
        (
            "publicKeyJwk",
            json!({"@id": "cid:publicKeyJwk", "@type": "@json"}),
        ),
        (
            "publicKeyMultibase",
            json!({"@id": "cid:publicKeyMultibase"}),
        ),
        ("Multikey", json!("cid:Multikey")),
        ("JsonWebKey", json!("cid:JsonWebKey")),
    ]
}

/// The defined terms that may appear as property names.
const USABLE_TERMS: &[&str] = &[
    "inbox",
    "storage",
    "oidcIssuer",
    "preferencesFile",
    "publicTypeIndex",
    "privateTypeIndex",
    "isPrimaryTopicOf",
    "mainEntityOfPage",
    "service",
    "serviceEndpoint",
    "controller",
];

/// Returns the profile document's path for `owner`:
/// `/pods/<pk>/profile/card.jsonld`.
///
/// # Panics
///
/// Does not panic: the path is built from a valid key and fixed segments,
/// so it always parses.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card_path, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let path = profile_card_path(&owner);
/// assert_eq!(path.as_str(), format!("/pods/{}/profile/card.jsonld", owner.to_hex()));
/// assert_eq!(path.owner(), owner);
/// # Ok(())
/// # }
/// ```
pub fn profile_card_path(owner: &DidNostr) -> PodPath {
    PodPath::pod_root(owner)
        .join(PROFILE_CARD_RELATIVE)
        .expect("the profile path is a valid pod path")
}

/// Returns the `WebID` of `owner` on the node whose canonical origin is
/// `origin`: the origin, the card path and the fragment `#me`.
///
/// Trailing slashes on `origin` are dropped. The origin is not validated;
/// the caller passes the node's canonical `https` origin.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_webid, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// assert_eq!(
///     profile_webid("https://stratum.example/", &owner),
///     format!("https://stratum.example/pods/{}/profile/card.jsonld#me", owner.to_hex()),
/// );
/// # Ok(())
/// # }
/// ```
pub fn profile_webid(origin: &str, owner: &DidNostr) -> String {
    format!(
        "{}{}#me",
        origin.trim_end_matches('/'),
        profile_card_path(owner).as_str()
    )
}

/// Returns the owner of the profile document named by a request target,
/// or `None` when the target is anything but exactly
/// `/pods/<64 lower-case hex>/profile/card.jsonld`.
///
/// The comparison is byte for byte on the target as received: nothing is
/// decoded or normalised. A query (even a bare `?`), a fragment, any `%`,
/// an empty segment, a dot segment, a trailing slash, a suffix such as
/// `.acl`, a different case, the older name `profile/card`, or a key that is
/// not a valid public key all fail. The pod server serves the card under
/// several equivalent spellings, so this exact match is what confines the
/// unsigned read to one resource per pod.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_card_path, profile_owner, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let path = profile_card_path(&owner);
/// assert_eq!(profile_owner(path.as_str().as_bytes()), Some(owner));
///
/// let hex = owner.to_hex();
/// for refused in [
///     format!("/pods/{hex}/profile/card"),
///     format!("/pods/{hex}/profile/card.jsonld?"),
///     format!("/pods/{hex}/profile/./card.jsonld"),
///     format!("/pods/{hex}/profile/card%2ejsonld"),
///     format!("/pods/{hex}/profile/card.jsonld.acl"),
///     format!("/pods/{}/profile/card.jsonld", hex.to_uppercase()),
/// ] {
///     assert_eq!(profile_owner(refused.as_bytes()), None, "{refused}");
/// }
/// # Ok(())
/// # }
/// ```
pub fn profile_owner(target: &[u8]) -> Option<DidNostr> {
    let rest = target.strip_prefix(PODS_PREFIX)?;
    let key = rest.get(..KEY_HEX_LEN)?;
    if rest.get(KEY_HEX_LEN..)? != CARD_SUFFIX {
        return None;
    }
    if !key.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let key = std::str::from_utf8(key).ok()?;
    DidNostr::from_hex(key).ok()
}

/// Returns the profile document for `owner`, exactly as the client writes
/// it.
///
/// It is JSON-LD with one subject, `#me`, typed `foaf:Person`, and one
/// further statement, `owl:sameAs`, naming the owner's `did:nostr`
/// identifier. JSS's `did:nostr` back-link check reads that
/// key. The text uses a two-space indent and LF line ends, and ends with a
/// newline.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{card_names_owner, profile_card, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let card = profile_card(&owner);
/// assert!(card.contains(&format!("\"@id\": \"{owner}\"")));
/// assert!(card_names_owner(card.as_bytes(), &owner, None));
/// # Ok(())
/// # }
/// ```
pub fn profile_card(owner: &DidNostr) -> String {
    format!(
        "{{\n  \"@context\": {{\n    \"foaf\": \"http://xmlns.com/foaf/0.1/\",\n    \
         \"owl\": \"http://www.w3.org/2002/07/owl#\"\n  }},\n  \"@id\": \"#me\",\n  \
         \"@type\": \"foaf:Person\",\n  \"owl:sameAs\": {{\n    \"@id\": \"{owner}\"\n  }}\n}}\n"
    )
}

/// Returns the ACL for the profile document of `owner`, exactly as the
/// client writes it beside the card.
///
/// It is JSON-LD with exactly two rules, each naming the card by its
/// root-relative IRI: the owner (as `did:nostr`) with read, write and
/// control, and everyone (`foaf:Agent`) with read. There is no
/// `acl:default`. The pod server applies an ACL on one resource in place of
/// the inherited one, and refuses one that would remove the writer's
/// control, so the owner rule is required. The text uses a two-space indent
/// and LF line ends, and ends with a newline.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{profile_acl, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let acl = profile_acl(&owner);
/// assert_eq!(acl.matches("\"acl:Authorization\"").count(), 2);
/// assert!(acl.contains(&format!("\"@id\": \"/pods/{}/profile/card.jsonld\"", owner.to_hex())));
/// assert!(!acl.contains("acl:default"));
/// # Ok(())
/// # }
/// ```
pub fn profile_acl(owner: &DidNostr) -> String {
    let card = profile_card_path(owner);
    let card = card.as_str();
    format!(
        r##"{{
  "@context": {{
    "acl": "http://www.w3.org/ns/auth/acl#",
    "foaf": "http://xmlns.com/foaf/0.1/"
  }},
  "@graph": [
    {{
      "@id": "#owner",
      "@type": "acl:Authorization",
      "acl:agent": {{
        "@id": "{owner}"
      }},
      "acl:accessTo": {{
        "@id": "{card}"
      }},
      "acl:mode": [
        {{
          "@id": "acl:Read"
        }},
        {{
          "@id": "acl:Write"
        }},
        {{
          "@id": "acl:Control"
        }}
      ]
    }},
    {{
      "@id": "#public",
      "@type": "acl:Authorization",
      "acl:agentClass": {{
        "@id": "foaf:Agent"
      }},
      "acl:accessTo": {{
        "@id": "{card}"
      }},
      "acl:mode": [
        {{
          "@id": "acl:Read"
        }}
      ]
    }}
  ]
}}
"##
    )
}

/// Returns `true` when a profile card links its `WebID` to `owner`'s DID and to
/// no other DID, key or sameAs target, and says nothing about any subject but
/// the card's own: the check `profile init`, the web app and the gate make.
///
/// That is the whole guarantee. An accepted card makes statements only about
/// its own subject (`#me`, or `card_url` plus `#me`) and about fragment or
/// blank nodes inside this document; it contains no `did:` identifier but the
/// owner's, and that one only as the root's `owl:sameAs` or `schema:sameAs`
/// target. It says nothing about whether the content is true, or about what a
/// URL it points at will serve.
///
/// The check is a strict structural rule over the JSON text, not a JSON-LD
/// processor. The readers that matter disagree by design: JSS
/// reads raw keys without expanding the context, while RDF consumers read the
/// expansion. The rule accepts only cards whose raw reading and expanded
/// reading agree, and it says `false` for anything it doubts. It returns
/// `true` only when all of these hold:
///
/// - the bytes are at most [`PROFILE_MAX_BYTES`], UTF-8 without a byte-order
///   mark, one JSON object nested at most eight deep, with no object naming a
///   member twice (compared after unescaping);
/// - the root `@context` is an object declaring only the prefixes `foaf`,
///   `owl`, `rdfs`, `dct`, `schema`, `vcard`, `solid`, `pim`, `ldp`, `cid`,
///   `lws` and `xsd` with their usual IRIs, and JSS's own
///   term definitions word for word; no `@`-keyword, remote context, scoped
///   context or other term is accepted, and `@context` appears nowhere else;
/// - the root `@id` is `#me`, or `card_url` followed by `#me` when the caller
///   passes the card's absolute URL;
/// - every property is a compact name with a declared prefix (`owl` only for
///   `sameAs`; `cid` never), or one of JSS's link terms; key material
///   (`verificationMethod`, `authentication` and the rest) is refused, and so
///   are `@graph`, `@reverse`, `@included` and every other keyword member,
///   and the properties that bind a key or login identity (`vcard:hasKey`,
///   `vcard:key`, `foaf:openid`, `foaf:mbox_sha1sum`); the `lws` prefix is
///   refused as a property, as `cid` is (it stays usable in `@type`);
/// - an embedded node (an object with members other than a lone `@id`) has no
///   `@id`, or `#frag`, or `card_url` plus `#frag`, and never the root's own
///   `#me`; a lone `{"@id": …}` reference may point anywhere the IRI rule
///   allows, because it states nothing about its target;
/// - `owl:sameAs`, `schema:sameAs`, `controller`, `isPrimaryTopicOf` and
///   `mainEntityOfPage` (JSS terms and compact names) appear on the root node
///   only; every `controller` is the root subject, and the two topic
///   properties hold only `""` or `card_url`, the document itself;
/// - `owl:sameAs` and `schema:sameAs` hold exactly `{"@id": "<owner DID>"}`,
///   or a non-empty array of only that, and nothing else is a sameAs target;
/// - a `@list` item is a `{"@id": …}` reference, a value object with a
///   `@value`, or a literal; and
/// - no string anywhere begins with `did:` (any case, after trimming) unless
///   it is exactly the owner's DID in the root's sameAs link.
///
/// Merging of subjects by a reasoner over ordinary inverse-functional profile
/// properties (`foaf:homepage`, `foaf:mbox`, `foaf:weblog`, `foaf:jabberID`)
/// is outside what the rule guarantees.
///
/// A card that is public but fails the rule is read and parsed before it is
/// refused, while a missing one is refused at once, so an observer may be
/// able to tell the two apart by timing. Both answer the same 404.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{card_names_owner, DidNostr};
///
/// # fn main() -> Result<(), stratum_node_core::ParseDidError> {
/// let owner = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let custom = format!(
///     r##"{{
///       "@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
///       "@id": "#me",
///       "@type": "foaf:Person",
///       "foaf:name": "Ada",
///       "owl:sameAs": {{"@id": "{owner}"}}
///     }}"##
/// );
/// assert!(card_names_owner(custom.as_bytes(), &owner, None));
///
/// // The link is a string, which JSON-LD reads as a literal.
/// let literal = custom.replace(&format!("{{\"@id\": \"{owner}\"}}"), &format!("\"{owner}\""));
/// assert!(!card_names_owner(literal.as_bytes(), &owner, None));
///
/// // A second, foreign identity.
/// let foreign = custom.replace("\"Ada\"", "{\"@id\": \"did:nostr:ffff\"}");
/// assert!(!card_names_owner(foreign.as_bytes(), &owner, None));
/// # Ok(())
/// # }
/// ```
pub fn card_names_owner(card: &[u8], owner: &DidNostr, card_url: Option<&str>) -> bool {
    check_card(card, owner, card_url).is_some()
}

/// A JSON value that keeps object members in order and refuses duplicates.
#[derive(Debug)]
enum Strict {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool,
    /// Any number.
    Number,
    /// A string, unescaped.
    Str(String),
    /// An array.
    Arr(Vec<Strict>),
    /// An object, in source order.
    Obj(Vec<(String, Strict)>),
}

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictVisitor;

        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = Strict;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Strict, E> {
                Ok(Strict::Null)
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Strict, E> {
                Ok(Strict::Bool)
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Strict, E> {
                Ok(Strict::Number)
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Strict, E> {
                Ok(Strict::Number)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Strict, E> {
                Ok(Strict::Number)
            }

            fn visit_str<E: de::Error>(self, s: &str) -> Result<Strict, E> {
                Ok(Strict::Str(s.to_owned()))
            }

            fn visit_string<E: de::Error>(self, s: String) -> Result<Strict, E> {
                Ok(Strict::Str(s))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<Strict>()? {
                    items.push(item);
                }
                Ok(Strict::Arr(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
                let mut seen = HashSet::new();
                let mut members = Vec::new();
                while let Some(name) = map.next_key::<String>()? {
                    if !seen.insert(name.clone()) {
                        return Err(de::Error::custom("duplicate member name"));
                    }
                    members.push((name, map.next_value::<Strict>()?));
                }
                Ok(Strict::Obj(members))
            }
        }

        deserializer.deserialize_any(StrictVisitor)
    }
}

impl Strict {
    /// Returns the nesting depth: 0 for a scalar, one more than the deepest
    /// child for an array or object.
    fn depth(&self) -> usize {
        match self {
            Strict::Arr(items) => 1 + items.iter().map(Strict::depth).max().unwrap_or(0),
            Strict::Obj(members) => 1 + members.iter().map(|(_, v)| v.depth()).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// Returns the value as a plain `serde_json` value, for comparison with
    /// a table entry.
    fn to_value(&self) -> Value {
        match self {
            Strict::Null => Value::Null,
            Strict::Bool => Value::Bool(true),
            Strict::Number => Value::from(0),
            Strict::Str(s) => Value::String(s.clone()),
            Strict::Arr(items) => Value::Array(items.iter().map(Strict::to_value).collect()),
            Strict::Obj(members) => Value::Object(
                members
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect(),
            ),
        }
    }

    /// Returns the string, when this is one.
    fn as_str(&self) -> Option<&str> {
        match self {
            Strict::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// Returns the member called `name` of an object's members.
fn member<'a>(members: &'a [(String, Strict)], name: &str) -> Option<&'a Strict> {
    members.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// Returns `true` when `s` begins with `did:` in any case once white space
/// is trimmed.
fn is_did_like(s: &str) -> bool {
    s.trim()
        .as_bytes()
        .get(..DID_SCHEME.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(DID_SCHEME))
}

/// Returns `true` when `f` is a permitted fragment identifier.
fn is_fragment(f: &str) -> bool {
    !f.is_empty()
        && f.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

/// Returns `true` when `l` is a permitted local name of a compact IRI.
fn is_local_name(l: &str) -> bool {
    let mut chars = l.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Returns `true` when `tag` is a plain language tag.
fn is_language_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or("");
    (1..=8).contains(&primary.len())
        && primary.bytes().all(|b| b.is_ascii_alphabetic())
        && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// What a property name means to the rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Its values are literals, references or nodes.
    Plain,
    /// Its string values are IRIs.
    Iri,
    /// It is `controller`: IRI values that must be the root subject.
    Controller,
    /// It is `service`: its values are nodes.
    Service,
    /// It is `owl:sameAs` or `schema:sameAs`: reference objects only.
    SameAs,
    /// It is `isPrimaryTopicOf` or `mainEntityOfPage` (term or compact
    /// name): inverse-functional, so its value is the card document itself.
    Topic,
}

/// Where a node sits: the owner's DID may be linked only from the root.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The root node.
    Root,
    /// Any embedded node.
    Embedded,
}

/// The state of one check.
struct Rule<'a> {
    /// The owner's identifier, `did:nostr:<hex>`.
    owner_did: String,
    /// The prefixes the root context declares.
    prefixes: Vec<&'static str>,
    /// The JSS terms the root context defines.
    terms: Vec<&'static str>,
    /// The root subject, `#me` or the card URL plus `#me`.
    root_id: &'a str,
    /// The card's absolute URL, when the caller knows it.
    card_url: Option<&'a str>,
}

/// Runs the whole rule, returning `Some(())` only on acceptance.
fn check_card(card: &[u8], owner: &DidNostr, card_url: Option<&str>) -> Option<()> {
    // R0: bytes and JSON.
    if card.len() > PROFILE_MAX_BYTES || card.starts_with(b"\xef\xbb\xbf") {
        return None;
    }
    std::str::from_utf8(card).ok()?;
    let value: Strict = serde_json::from_slice(card).ok()?;
    if value.depth() > MAX_DEPTH {
        return None;
    }
    let Strict::Obj(root) = &value else {
        return None;
    };
    let owner_did = owner.to_string();
    // R10, first pass: no string anywhere is another identifier.
    if has_foreign_did(&value, &owner_did) {
        return None;
    }

    // R3: the subject.
    let root_id = member(root, "@id")?.as_str()?;
    let expected = card_url.map(|u| format!("{u}#me"));
    if root_id != "#me" && Some(root_id) != expected.as_deref() {
        return None;
    }

    // R1: the context.
    let Strict::Obj(context) = member(root, "@context")? else {
        return None;
    };
    let table = jss_terms();
    let mut prefixes = Vec::new();
    let mut terms = Vec::new();
    for (name, definition) in context {
        if let Some((prefix, iri)) = PREFIXES.iter().find(|(p, _)| p == name) {
            if definition.as_str() != Some(iri) {
                return None;
            }
            prefixes.push(*prefix);
        } else if let Some((term, expected)) = table.iter().find(|(t, _)| t == name) {
            if definition.to_value() != *expected {
                return None;
            }
            terms.push(*term);
        } else {
            return None;
        }
    }

    let rule = Rule {
        owner_did,
        prefixes,
        terms,
        root_id,
        card_url,
    };

    // R2, R4 to R9: the members.
    for (name, v) in root {
        match name.as_str() {
            "@context" | "@id" => {}
            "@type" => rule.types(v)?,
            _ => rule.property(name, v, Place::Root)?,
        }
    }

    // R11: the owner is named.
    let names = |key: &str, prefix: &str| {
        rule.prefixes.contains(&prefix) && member(root, key).is_some_and(|v| rule.links_to_owner(v))
    };
    (names("owl:sameAs", "owl") || names("schema:sameAs", "schema")).then_some(())
}

/// Returns `true` when any string in `value` (member names included) is a
/// `did:` identifier other than exactly `owner_did`.
fn has_foreign_did(value: &Strict, owner_did: &str) -> bool {
    match value {
        Strict::Str(s) => is_did_like(s) && s != owner_did,
        Strict::Arr(items) => items.iter().any(|v| has_foreign_did(v, owner_did)),
        Strict::Obj(members) => members
            .iter()
            .any(|(k, v)| (is_did_like(k) && k != owner_did) || has_foreign_did(v, owner_did)),
        _ => false,
    }
}

impl Rule<'_> {
    /// Returns `true` when `s` is a compact IRI whose prefix is declared
    /// and is not `cid`.
    fn is_compact(&self, s: &str) -> bool {
        s.split_once(':')
            .is_some_and(|(p, l)| p != "cid" && self.prefixes.contains(&p) && is_local_name(l))
    }

    /// Returns `true` when `s` is a compact IRI whose prefix is declared,
    /// `cid` included.
    fn is_compact_any(&self, s: &str) -> bool {
        s.split_once(':')
            .is_some_and(|(p, l)| self.prefixes.contains(&p) && is_local_name(l))
    }

    /// R7: returns `true` when `s` is an acceptable IRI string. No `did:`
    /// identifier passes, the owner's included: the owner is named only by
    /// the root's sameAs link, which does not come through here.
    fn iri(&self, s: &str) -> bool {
        if is_did_like(s) {
            return false;
        }
        if s.is_empty() {
            return true;
        }
        if let Some(fragment) = s.strip_prefix('#') {
            return is_fragment(fragment);
        }
        for scheme in ["https://", "http://", "mailto:"] {
            if let Some(rest) = s.strip_prefix(scheme) {
                return !rest.is_empty()
                    && !s.chars().any(|c| {
                        c.is_control()
                            || c == ' '
                            || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '\\' | '^' | '`')
                    });
            }
        }
        self.is_compact_any(s)
    }

    /// F1: returns `true` when `s` may be the `@id` of an embedded node: a
    /// fragment of this document (`#frag`, or the card URL plus `#frag` when
    /// the caller passes it), and not the root subject's own fragment.
    fn local_subject(&self, s: &str) -> bool {
        let fragment = s.strip_prefix('#').or_else(|| {
            self.card_url
                .and_then(|u| s.strip_prefix(u))
                .and_then(|rest| rest.strip_prefix('#'))
        });
        fragment.is_some_and(|f| is_fragment(f) && f != ROOT_FRAGMENT)
    }

    /// R6b: checks an `@type` value.
    fn types(&self, value: &Strict) -> Option<()> {
        match value {
            Strict::Str(s) => self.is_compact(s).then_some(()),
            Strict::Arr(items) if !items.is_empty() => items
                .iter()
                .all(|v| v.as_str().is_some_and(|s| self.is_compact(s)))
                .then_some(()),
            _ => None,
        }
    }

    /// R4: classifies a property name, or refuses it.
    fn kind(&self, name: &str) -> Option<Kind> {
        if let Some((p, l)) = name.split_once(':') {
            if p == "cid"
                || p == "lws"
                || BANNED_PROPERTIES.contains(&name)
                || !self.prefixes.contains(&p)
                || !is_local_name(l)
                || (p == "owl" && l != "sameAs")
            {
                return None;
            }
            return Some(match (p, l) {
                ("owl" | "schema", "sameAs") => Kind::SameAs,
                ("foaf", "isPrimaryTopicOf") | ("schema", "mainEntityOfPage") => Kind::Topic,
                _ => Kind::Plain,
            });
        }
        if !USABLE_TERMS.contains(&name) || !self.terms.contains(&name) {
            return None;
        }
        Some(match name {
            "service" => Kind::Service,
            "controller" => Kind::Controller,
            "isPrimaryTopicOf" | "mainEntityOfPage" => Kind::Topic,
            _ => Kind::Iri,
        })
    }

    /// Checks one property of a node: its name and every value.
    fn property(&self, name: &str, value: &Strict, place: Place) -> Option<()> {
        let kind = self.kind(name)?;
        // F1: identity links belong to the root node alone.
        if place == Place::Embedded && matches!(kind, Kind::Controller | Kind::SameAs | Kind::Topic)
        {
            return None;
        }
        match value {
            Strict::Arr(items) if !items.is_empty() => items
                .iter()
                .all(|item| self.value(item, kind, place).is_some())
                .then_some(()),
            Strict::Arr(_) => None,
            single => self.value(single, kind, place),
        }
    }

    /// R5: checks an embedded node.
    fn node(&self, members: &[(String, Strict)]) -> Option<()> {
        for (name, v) in members {
            match name.as_str() {
                "@id" => {
                    if !self.local_subject(v.as_str()?) {
                        return None;
                    }
                }
                "@type" => self.types(v)?,
                _ => self.property(name, v, Place::Embedded)?,
            }
        }
        Some(())
    }

    /// R9: returns `true` when `s` is an acceptable IRI for a property of
    /// `kind`: a plain IRI, and for `controller` the root subject.
    fn link(&self, s: &str, kind: Kind) -> bool {
        self.iri(s) && (kind != Kind::Controller || s == self.root_id)
    }

    /// R6 and R8: checks one value of a property that is not an array.
    fn value(&self, item: &Strict, kind: Kind, place: Place) -> Option<()> {
        if kind == Kind::SameAs {
            // R8: a reference to the owner's DID, at the root, and nothing
            // else.
            let Strict::Obj(members) = item else {
                return None;
            };
            return match single_id(members) {
                Some(Strict::Str(s)) if place == Place::Root && *s == self.owner_did => Some(()),
                _ => None,
            };
        }
        if kind == Kind::Topic {
            // The value is this very document: `""`, or the card's address.
            let this_document = |s: &str| s.is_empty() || self.card_url == Some(s);
            return match item {
                Strict::Str(s) if this_document(s) => Some(()),
                Strict::Obj(members) => match single_id(members) {
                    Some(Strict::Str(s)) if this_document(s) => Some(()),
                    _ => None,
                },
                _ => None,
            };
        }
        let expects_iri = matches!(kind, Kind::Iri | Kind::Controller);
        match item {
            Strict::Str(s) if expects_iri => self.link(s, kind).then_some(()),
            Strict::Str(_) | Strict::Number | Strict::Bool
                if expects_iri || kind == Kind::Service =>
            {
                None
            }
            // R10: a literal is never an identifier.
            Strict::Str(s) => (!is_did_like(s)).then_some(()),
            Strict::Number | Strict::Bool => Some(()),
            Strict::Null | Strict::Arr(_) => None,
            Strict::Obj(members) => {
                if let Some(Strict::Str(s)) = single_id(members) {
                    return self.link(s, kind).then_some(());
                }
                if kind == Kind::Service {
                    return self.node(members);
                }
                if expects_iri {
                    return None;
                }
                if member(members, "@value").is_some() {
                    return self.value_object(members);
                }
                if member(members, "@list").is_some() {
                    return self.list(members);
                }
                self.node(members)
            }
        }
    }

    /// R6: checks a value object.
    fn value_object(&self, members: &[(String, Strict)]) -> Option<()> {
        member(members, "@value")?;
        let mut modifiers = 0;
        for (name, v) in members {
            match (name.as_str(), v) {
                ("@value", Strict::Str(s)) if !is_did_like(s) => {}
                ("@value", Strict::Number | Strict::Bool) => {}
                ("@language", Strict::Str(tag)) if is_language_tag(tag) => modifiers += 1,
                ("@type", Strict::Str(t)) if self.is_compact(t) => modifiers += 1,
                _ => return None,
            }
        }
        (modifiers <= 1).then_some(())
    }

    /// R6 and F4: checks a `{"@list": […]}` object. Only properties that
    /// take literals and nodes reach here, never the IRI-valued terms.
    fn list(&self, members: &[(String, Strict)]) -> Option<()> {
        let [(_, Strict::Arr(items))] = members else {
            return None;
        };
        for item in items {
            match item {
                Strict::Str(s) => {
                    if is_did_like(s) {
                        return None;
                    }
                }
                Strict::Number | Strict::Bool => {}
                Strict::Obj(o) => match single_id(o) {
                    Some(Strict::Str(s)) if self.iri(s) => {}
                    Some(_) => return None,
                    None => self.value_object(o)?,
                },
                _ => return None,
            }
        }
        Some(())
    }

    /// R11: returns `true` when a sameAs value is, or contains, the owner's
    /// reference.
    fn links_to_owner(&self, value: &Strict) -> bool {
        let is_owner = |v: &Strict| {
            matches!(v, Strict::Obj(m)
                if matches!(single_id(m), Some(Strict::Str(s)) if *s == self.owner_did))
        };
        match value {
            Strict::Arr(items) => items.iter().any(is_owner),
            single => is_owner(single),
        }
    }
}

/// Returns the `@id` value when `members` is exactly one `@id` member.
fn single_id(members: &[(String, Strict)]) -> Option<&Strict> {
    match members {
        [(k, v)] if k == "@id" => Some(v),
        _ => None,
    }
}
