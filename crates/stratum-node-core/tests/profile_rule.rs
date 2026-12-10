//! The profile card rule: the standard documents byte for byte, the accepted
//! and refused corpus, and an oracle that checks "accepted implies safe"
//! against a maintained JSON-LD processor (a dev-dependency only).

use serde_json::{json, Value};
use stratum_node_core::{
    card_names_owner, profile_acl, profile_card, profile_card_path, profile_owner, profile_webid,
    DidNostr, NostrSecretKey, PROFILE_CARD_RELATIVE, PROFILE_CONTENT_TYPE, PROFILE_MAX_BYTES,
};

fn key(byte: &str) -> DidNostr {
    NostrSecretKey::from_hex(&byte.repeat(32))
        .expect("fixed key")
        .public()
}

fn owner() -> DidNostr {
    key("0b")
}

fn other() -> DidNostr {
    key("0c")
}

fn card_url(owner: &DidNostr) -> String {
    format!(
        "https://stratum.example/pods/{}/profile/card.jsonld",
        owner.to_hex()
    )
}

fn names(card: &str, url: Option<&str>) -> bool {
    card_names_owner(card.as_bytes(), &owner(), url)
}

fn names_value(card: &Value) -> bool {
    names(&serde_json::to_string(card).expect("serialises"), None)
}

/// The standard card, as a value.
fn a1() -> Value {
    serde_json::from_str(&profile_card(&owner())).expect("the standard card is JSON")
}

/// Sets `name` on the root object of `card`.
fn with(mut card: Value, name: &str, value: Value) -> Value {
    card.as_object_mut()
        .expect("object")
        .insert(name.to_owned(), value);
    card
}

/// Sets `name` in the root context of `card`.
fn with_context(mut card: Value, name: &str, value: Value) -> Value {
    card["@context"]
        .as_object_mut()
        .expect("context")
        .insert(name.to_owned(), value);
    card
}

fn owner_ref() -> Value {
    json!({"@id": owner().to_string()})
}

fn other_ref() -> Value {
    json!({"@id": other().to_string()})
}

/// JSS's `generateProfileJsonLd` context, word for word.
fn jss_context() -> Value {
    json!({
        "foaf": "http://xmlns.com/foaf/0.1/",
        "solid": "http://www.w3.org/ns/solid/terms#",
        "schema": "http://schema.org/",
        "pim": "http://www.w3.org/ns/pim/space#",
        "ldp": "http://www.w3.org/ns/ldp#",
        "cid": "https://www.w3.org/ns/cid/v1#",
        "lws": "https://www.w3.org/ns/lws#",
        "inbox": {"@id": "ldp:inbox", "@type": "@id"},
        "storage": {"@id": "pim:storage", "@type": "@id"},
        "oidcIssuer": {"@id": "solid:oidcIssuer", "@type": "@id"},
        "preferencesFile": {"@id": "pim:preferencesFile", "@type": "@id"},
        "publicTypeIndex": {"@id": "solid:publicTypeIndex", "@type": "@id"},
        "privateTypeIndex": {"@id": "solid:privateTypeIndex", "@type": "@id"},
        "isPrimaryTopicOf": {"@id": "foaf:isPrimaryTopicOf", "@type": "@id"},
        "mainEntityOfPage": {"@id": "schema:mainEntityOfPage", "@type": "@id"},
        "service": {"@id": "cid:service", "@container": "@set"},
        "serviceEndpoint": {"@id": "cid:serviceEndpoint", "@type": "@id"},
        "controller": {"@id": "cid:controller", "@type": "@id"},
        "verificationMethod": {"@id": "cid:verificationMethod", "@container": "@set"},
        "authentication": {"@id": "cid:authentication", "@type": "@id", "@container": "@set"},
        "assertionMethod": {"@id": "cid:assertionMethod", "@type": "@id", "@container": "@set"},
        "publicKeyJwk": {"@id": "cid:publicKeyJwk", "@type": "@json"},
        "publicKeyMultibase": {"@id": "cid:publicKeyMultibase"},
        "Multikey": "cid:Multikey",
        "JsonWebKey": "cid:JsonWebKey"
    })
}

/// The `generateProfileJsonLd` output for a pod, without a verification
/// method, plus the owner link under `link`.
fn jss_profile(web_id: &str, link: &str) -> Value {
    let pod = format!("https://stratum.example/pods/{}/", owner().to_hex());
    let doc = web_id.split('#').next().expect("split");
    let mut card = json!({
        "@context": jss_context(),
        "@id": web_id,
        "@type": ["foaf:Person", "schema:Person"],
        "foaf:name": "Ada",
        "isPrimaryTopicOf": "",
        "mainEntityOfPage": "",
        "controller": web_id,
        "inbox": format!("{pod}inbox/"),
        "storage": pod,
        "oidcIssuer": "https://stratum.example/",
        "preferencesFile": format!("{pod}settings/prefs.jsonld"),
        "publicTypeIndex": format!("{pod}settings/publicTypeIndex.jsonld"),
        "privateTypeIndex": format!("{pod}settings/privateTypeIndex.jsonld"),
        "service": [{
            "@id": format!("{doc}#oidc"),
            "@type": "lws:OpenIdProvider",
            "serviceEndpoint": "https://stratum.example/"
        }]
    });
    card = with(card, link, owner_ref());
    card
}

/// A rich hand-written card with example values.
fn rich_card() -> Value {
    json!({
        "@context": {
            "foaf": "http://xmlns.com/foaf/0.1/",
            "owl": "http://www.w3.org/2002/07/owl#",
            "rdfs": "http://www.w3.org/2000/01/rdf-schema#",
            "dct": "http://purl.org/dc/terms/"
        },
        "@id": "#me",
        "@type": "foaf:Person",
        "owl:sameAs": owner_ref(),
        "foaf:nick": "ada",
        "foaf:title": "Maintainer",
        "dct:description": "Example text for a test card: it mentions stratum.example: and nothing else.",
        "rdfs:comment": "A comment with a colon: and a semicolon; and nothing more.",
        "foaf:interest": ["gardening", "chess", "typography", "rowing"],
        "foaf:age": 36,
        "foaf:mbox": {"@id": "mailto:ada@example.org"},
        "foaf:workplaceHomepage": {"@id": "https://example.org/"},
        "foaf:homepage": {"@id": "https://example.org/people/ada/"},
        "foaf:account": {"@id": "https://example.org/ada"}
    })
}

fn with_xsd(card: Value) -> Value {
    with_context(card, "xsd", json!("http://www.w3.org/2001/XMLSchema#"))
}

// ---------------------------------------------------------------- oracle

/// Properties the rule bans on every node: they bind a key or login identity.
const BANNED_PREDICATES: [&str; 3] = [
    "http://www.w3.org/2006/vcard/ns#hasKey",
    "http://www.w3.org/2006/vcard/ns#key",
    "http://xmlns.com/foaf/0.1/openid",
];

/// The only `cid:` predicates an accepted card may carry.
const CID_NS: &str = "https://www.w3.org/ns/cid/v1#";
const CID_ALLOWED: [&str; 3] = ["controller", "service", "serviceEndpoint"];

/// Parses `text` as JSON-LD against `base` and asserts the "accepted implies
/// safe" properties for `owner`:
///
/// - every subject is `base#me`, `base#<fragment>` or a blank node;
/// - the only `owl:sameAs` or `schema:sameAs` triples have subject `base#me`
///   and the owner's DID as object, and the owner's DID is the object of
///   nothing else;
/// - every `cid:controller` object is `base#me`, and no other `cid:`
///   predicate than `controller`, `service` and `serviceEndpoint` appears;
/// - no predicate from [`BANNED_PREDICATES`] appears;
/// - no IRI anywhere begins with `did:` except the owner's DID.
fn oracle(text: &str, base: &str, owner: &DidNostr) {
    let owner_did = owner.to_string();
    let root = format!("<{base}#me>");
    let local = format!("<{base}#");
    let mut linked = false;
    let parser = oxjsonld::JsonLdParser::new()
        .with_base_iri(base)
        .expect("base IRI")
        .for_slice(text);
    for quad in parser {
        let quad = quad.unwrap_or_else(|e| panic!("the accepted card is not JSON-LD: {e}\n{text}"));
        let predicate = quad.predicate.as_str().to_owned();
        let object = quad.object.to_string();
        let subj = quad.subject.to_string();
        assert!(
            subj.starts_with("_:") || subj.starts_with(&local),
            "a subject {subj} outside this document in\n{text}"
        );
        for iri in [&subj, &object] {
            if let Some(iri) = iri.strip_prefix('<').and_then(|i| i.strip_suffix('>')) {
                assert!(
                    !iri.to_ascii_lowercase().starts_with("did:") || iri == owner_did,
                    "a foreign identifier {iri} in\n{text}"
                );
            }
        }
        assert!(
            !BANNED_PREDICATES.contains(&predicate.as_str()),
            "a key or identity property {predicate} in\n{text}"
        );
        if let Some(local_name) = predicate.strip_prefix(CID_NS) {
            assert!(
                CID_ALLOWED.contains(&local_name),
                "key material {predicate} in\n{text}"
            );
            if local_name == "controller" {
                assert!(
                    subj == root && object == root,
                    "a controller triple {subj} -> {object} in\n{text}"
                );
            }
        }
        let same_as = predicate == "http://www.w3.org/2002/07/owl#sameAs"
            || predicate == "http://schema.org/sameAs";
        if same_as {
            assert!(
                subj == root && object == format!("<{owner_did}>"),
                "a sameAs triple {subj} -> {object} in\n{text}"
            );
            linked = true;
        } else {
            assert!(
                object != format!("<{owner_did}>"),
                "the owner's DID is the object of {predicate} in\n{text}"
            );
        }
    }
    assert!(linked, "the owner is not linked from {root} in\n{text}");
}

fn oracle_accepted(text: &str, owner: &DidNostr) {
    oracle(text, &card_url(owner), owner);
    jss_oracle(text, &card_url(owner), owner);
}

// ------------------------------------------------------- JSS raw reader

/// Turns a JSON `@id`-or-string entry into its id, as `collectIds` does.
fn collect_ids(value: Option<&Value>, base: &str) -> Vec<String> {
    let absolutize = |s: &str| {
        if s.starts_with('#') {
            format!("{base}{s}")
        } else {
            s.to_owned()
        }
    };
    let items: Vec<&Value> = match value {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other],
    };
    items
        .into_iter()
        .filter_map(|e| match e {
            Value::String(s) => Some(absolutize(s)),
            Value::Object(o) => o
                .get("@id")
                .or_else(|| o.get("id"))
                .and_then(Value::as_str)
                .map(absolutize),
            _ => None,
        })
        .collect()
}

/// Port of JSS `checkSameAsLink`: the raw keys `owl:sameAs`, `sameAs`,
/// `schema:sameAs` and the absolute owl IRI, compared to the DID in lower
/// case.
fn jss_same_as_link(card: &Value, did: &str) -> bool {
    let matches = |v: &Value| match v {
        Value::String(s) => s.to_lowercase() == did,
        Value::Object(o) => o
            .get("@id")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_lowercase() == did),
        _ => false,
    };
    [
        "owl:sameAs",
        "sameAs",
        "schema:sameAs",
        "http://www.w3.org/2002/07/owl#sameAs",
    ]
    .iter()
    .filter_map(|k| card.get(*k))
    .any(|field| match field {
        Value::Array(items) => items.iter().any(matches),
        other => matches(other),
    })
}

/// Port of JSS `extractNostrPubkeysFromProfile`: the x-only keys of the
/// root's `verificationMethod` entries, from an f-form Multikey or a
/// secp256k1 JWK. The JWK's `y` is not checked against the curve here, so
/// the port reports at least every key JSS would.
fn jss_vm_keys(card: &Value) -> Vec<(String, Value)> {
    use base64::Engine as _;
    let raw = match card.get("verificationMethod") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    };
    let mut out = Vec::new();
    for vm in raw {
        if !vm.is_object() {
            continue;
        }
        if let Some(mb) = vm.get("publicKeyMultibase").and_then(Value::as_str) {
            let hex = mb.strip_prefix('f').map(str::to_lowercase);
            if let Some(rest) = hex.as_deref().and_then(|h| h.strip_prefix("e701")) {
                if rest.len() == 66 && (rest.starts_with("02") || rest.starts_with("03")) {
                    out.push((rest[2..].to_owned(), vm.clone()));
                }
            }
        } else if let Some(jwk) = vm.get("publicKeyJwk").and_then(Value::as_object) {
            let curve_ok = matches!(
                jwk.get("crv").and_then(Value::as_str),
                Some("secp256k1" | "P-256K")
            );
            if jwk.get("kty").and_then(Value::as_str) == Some("EC") && curve_ok {
                if let Some(x) = jwk.get("x").and_then(Value::as_str) {
                    if let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(x) {
                        if bytes.len() == 32 {
                            out.push((hex_of(&bytes), vm.clone()));
                        }
                    }
                }
            }
        }
    }
    out
}

fn hex_of(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Port of JSS `checkCidVmBacklink`: a verification method for `pubkey`,
/// listed under `authentication`, whose `controller` is in the root's
/// controller set (or the subject when none is declared).
fn jss_cid_backlink(card: &Value, pubkey: &str, doc_url: &str) -> bool {
    let vms = jss_vm_keys(card);
    if vms.is_empty() {
        return false;
    }
    let subject = card
        .get("@id")
        .or_else(|| card.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let base = if subject.starts_with("http") {
        subject.split('#').next().unwrap_or("").to_owned()
    } else {
        doc_url.split('#').next().unwrap_or("").to_owned()
    };
    let profile_subject = if subject.starts_with('#') {
        format!("{base}{subject}")
    } else {
        subject.to_owned()
    };
    let auth: Vec<String> = collect_ids(card.get("authentication"), &base);
    let mut expected = collect_ids(card.get("controller"), &base);
    if expected.is_empty() && !profile_subject.is_empty() {
        expected.push(profile_subject);
    }
    for (key, vm) in vms {
        if key != pubkey {
            continue;
        }
        let id = vm
            .get("id")
            .or_else(|| vm.get("@id"))
            .and_then(Value::as_str);
        let Some(id) = id else { continue };
        let id = if id.starts_with('#') {
            format!("{base}{id}")
        } else {
            id.to_owned()
        };
        if !auth.contains(&id) {
            continue;
        }
        let controllers = collect_ids(vm.get("controller"), &base);
        if controllers.iter().any(|c| expected.contains(c)) {
            return true;
        }
    }
    false
}

/// Does JSS bind `key` (x-only hex) to this card's `WebID`?
fn jss_binds(card: &Value, key: &DidNostr, doc_url: &str) -> bool {
    jss_cid_backlink(card, &key.to_hex(), doc_url) || jss_same_as_link(card, &key.to_string())
}

/// For an accepted card: JSS reading the raw keys binds the owner, every
/// key its reader extracts and accepts is the owner's, and every DID-like
/// value in the four raw sameAs fields is the owner's.
fn jss_oracle(text: &str, doc_url: &str, owner: &DidNostr) {
    let card: Value = serde_json::from_str(text).expect("an accepted card is JSON");
    assert!(
        jss_binds(&card, owner, doc_url),
        "JSS does not bind the owner in\n{text}"
    );
    for (key, _) in jss_vm_keys(&card) {
        let bound = jss_cid_backlink(&card, &key, doc_url);
        assert!(
            !bound || key == owner.to_hex(),
            "JSS binds the key {key} through verificationMethod in\n{text}"
        );
    }
    let did = owner.to_string();
    for field in [
        "owl:sameAs",
        "sameAs",
        "schema:sameAs",
        "http://www.w3.org/2002/07/owl#sameAs",
    ] {
        let Some(value) = card.get(field) else {
            continue;
        };
        let items: Vec<&Value> = match value {
            Value::Array(a) => a.iter().collect(),
            other => vec![other],
        };
        for item in items {
            let text_value = match item {
                Value::String(s) => Some(s.as_str()),
                Value::Object(o) => o.get("@id").and_then(Value::as_str),
                _ => None,
            };
            if let Some(v) = text_value.filter(|v| v.trim().to_lowercase().starts_with("did:")) {
                assert_eq!(v.to_lowercase(), did, "a foreign DID in {field} of\n{text}");
            }
        }
    }
}

// -------------------------------------------------------------- standard

#[test]
fn the_standard_card_is_these_exact_bytes() {
    let hex = owner().to_hex();
    let expected = format!(
        "{{\n  \"@context\": {{\n    \"foaf\": \"http://xmlns.com/foaf/0.1/\",\n    \
         \"owl\": \"http://www.w3.org/2002/07/owl#\"\n  }},\n  \"@id\": \"#me\",\n  \
         \"@type\": \"foaf:Person\",\n  \"owl:sameAs\": {{\n    \"@id\": \"did:nostr:{hex}\"\n  }}\n}}\n"
    );
    assert_eq!(profile_card(&owner()), expected);
}

#[test]
fn the_standard_acl_is_these_exact_bytes() {
    let hex = owner().to_hex();
    let expected = format!(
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
        "@id": "did:nostr:{hex}"
      }},
      "acl:accessTo": {{
        "@id": "/pods/{hex}/profile/card.jsonld"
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
        "@id": "/pods/{hex}/profile/card.jsonld"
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
    );
    assert_eq!(profile_acl(&owner()), expected);
}

#[test]
fn the_acl_means_what_it_says_to_a_processor() {
    let acl = profile_acl(&owner());
    let base = format!(
        "https://stratum.example/pods/{}/profile/card.jsonld.acl",
        owner().to_hex()
    );
    let card_iri = card_url(&owner());
    let mut triples = Vec::new();
    for quad in oxjsonld::JsonLdParser::new()
        .with_base_iri(&base)
        .expect("base")
        .for_slice(&acl)
    {
        let quad = quad.expect("the ACL is JSON-LD");
        triples.push((
            quad.subject.to_string(),
            quad.predicate.as_str().to_owned(),
            quad.object.to_string(),
        ));
    }
    let has = |p: &str, o: &str| triples.iter().any(|(_, tp, to)| tp == p && to == o);
    let acl_ns = "http://www.w3.org/ns/auth/acl#";
    assert!(has(&format!("{acl_ns}agent"), &format!("<{}>", owner())));
    assert!(has(&format!("{acl_ns}accessTo"), &format!("<{card_iri}>")));
    assert!(has(
        &format!("{acl_ns}agentClass"),
        "<http://xmlns.com/foaf/0.1/Agent>"
    ));
    assert!(!triples.iter().any(|(_, p, _)| p.ends_with("default")));
}

#[test]
fn constants_paths_and_webid() {
    assert_eq!(PROFILE_CARD_RELATIVE, "profile/card.jsonld");
    assert_eq!(PROFILE_CONTENT_TYPE, "application/ld+json");
    let path = profile_card_path(&owner());
    assert_eq!(
        path.as_str(),
        format!("/pods/{}/profile/card.jsonld", owner().to_hex())
    );
    assert_eq!(
        profile_webid("https://stratum.example//", &owner()),
        format!("{}#me", card_url(&owner()))
    );
}

#[test]
fn the_matcher_is_byte_exact() {
    let hex = owner().to_hex();
    let good = format!("/pods/{hex}/profile/card.jsonld");
    assert_eq!(profile_owner(good.as_bytes()), Some(owner()));
    for refused in [
        format!("/pods/{hex}/profile/card"),
        format!("/pods/{hex}/profile/card.jsonld.acl"),
        format!("/pods/{hex}/profile/card.jsonld/"),
        format!("/pods/{hex}/profile/card.JSONLD"),
        format!("/pods/{hex}/profile/card%2ejsonld"),
        format!("/pods/{hex}/profile/card.json"),
        format!("/pods/{hex}/profile/card.jsonld?"),
        format!("/pods/{hex}/profile/card.jsonld#me"),
        format!("/pods/{hex}/profile/./card.jsonld"),
        format!("/pods/{hex}/profile//card.jsonld"),
        format!("/pods/{hex}/./profile/card.jsonld"),
        format!("./pods/{hex}/profile/card.jsonld"),
        format!("/pods/{}/profile/card.jsonld", hex.to_uppercase()),
        format!("/pods/{}/profile/card.jsonld", &hex[..63]),
        format!("/pods/{hex}/profile/card.jsonld\n"),
        "card.jsonld".to_owned(),
    ] {
        assert_eq!(profile_owner(refused.as_bytes()), None, "{refused}");
    }
}

// -------------------------------------------------------------- accepted

#[test]
fn a1_the_standard_card() {
    let card = profile_card(&owner());
    assert!(names(&card, None));
    let url = card_url(&owner());
    assert!(names(&card, Some(&url)));
    oracle_accepted(&card, &owner());
}

#[test]
fn a2_reformatted() {
    let minified = serde_json::to_string(&a1()).expect("json");
    assert!(names(&minified, None));
    oracle_accepted(&minified, &owner());

    let reordered = format!(
        "{{\"owl:sameAs\":{{\"@id\":\"{}\"}},\"@type\":[\"foaf:Person\"],\"@id\":\"#me\",\
         \"@context\":{{\"owl\":\"http://www.w3.org/2002/07/owl#\",\"foaf\":\"http://xmlns.com/foaf/0.1/\"}}}}",
        owner()
    );
    assert!(names(&reordered, None));
    oracle_accepted(&reordered, &owner());

    let crlf = profile_card(&owner()).replace('\n', "\r\n");
    assert!(names(&crlf, None));
    oracle_accepted(&crlf, &owner());
}

#[test]
fn a3_same_as_array_of_the_owner() {
    let card = with(a1(), "owl:sameAs", json!([owner_ref(), owner_ref()]));
    assert!(names_value(&card));
    oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
    // F2: nothing but the owner is a sameAs target, so the old fixture A3
    // (a second https IRI beside the owner) is refused.
    refused_value(
        "A3 old",
        &with(
            a1(),
            "owl:sameAs",
            json!([owner_ref(), {"@id": "https://example.org/someone"}]),
        ),
    );
}

#[test]
fn a4_a_jss_profile_with_the_link_added() {
    let url = card_url(&owner());
    let card = jss_profile(&format!("{url}#me"), "schema:sameAs");
    let text = serde_json::to_string_pretty(&card).expect("json");
    assert!(names(&text, Some(&url)));
    assert!(!names(&text, None), "an absolute subject needs the URL");
    oracle_accepted(&text, &owner());
}

#[test]
fn a5_a_jss_profile_with_a_relative_subject() {
    let mut card = jss_profile("#me", "schema:sameAs");
    card["controller"] = json!("#me");
    card["service"][0]["@id"] = json!("#oidc");
    let text = serde_json::to_string(&card).expect("json");
    assert!(names(&text, None));
    oracle_accepted(&text, &owner());
}

#[test]
fn a6_a_jss_profile_with_owl() {
    let url = card_url(&owner());
    let mut card = jss_profile(&format!("{url}#me"), "owl:sameAs");
    card = with_context(card, "owl", json!("http://www.w3.org/2002/07/owl#"));
    let text = serde_json::to_string(&card).expect("json");
    assert!(names(&text, Some(&url)));
    oracle_accepted(&text, &owner());
}

#[test]
fn a7_a_rich_card() {
    let text = serde_json::to_string_pretty(&rich_card()).expect("json");
    assert!(names(&text, None));
    oracle_accepted(&text, &owner());
}

#[test]
fn a8_lists_values_and_languages() {
    let mut card = with_xsd(rich_card());
    card = with(card, "foaf:interest", json!({"@list": ["a", "b"]}));
    card = with(
        card,
        "dct:created",
        json!({"@value": "2026-12-09", "@type": "xsd:date"}),
    );
    card = with(
        card,
        "foaf:name",
        json!({"@value": "Ada", "@language": "en-GB"}),
    );
    assert!(names_value(&card));
    oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
}

#[test]
fn a9_an_embedded_node() {
    let card = with(
        rich_card(),
        "foaf:holdsAccount",
        json!({
            "@type": "foaf:OnlineAccount",
            "foaf:accountServiceHomepage": {"@id": "https://example.org/"},
            "foaf:accountName": "ada"
        }),
    );
    assert!(names_value(&card));
    oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
}

#[test]
fn a10_did_in_the_middle_of_a_literal() {
    let card = with(
        rich_card(),
        "rdfs:comment",
        json!("I am candid: no DIDs here"),
    );
    assert!(names_value(&card));
    oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
}

// -------------------------------------------------------------- refused

#[track_caller]
fn refused(label: &str, text: &str) {
    assert!(!names(text, None), "{label} was accepted:\n{text}");
}

#[track_caller]
fn refused_value(label: &str, card: &Value) {
    refused(label, &serde_json::to_string(card).expect("json"));
}

#[test]
fn x1_x2_duplicate_members() {
    let hex_other = other().to_string();
    let owner = owner().to_string();
    refused(
        "X1",
        &format!(
            r##"{{"@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
              "@id": "#me", "@type": "foaf:Person",
              "owl:sameAs": {{"@id": "{owner}"}}, "owl:sameAs": {{"@id": "{hex_other}"}}}}"##
        ),
    );
    refused(
        "X2",
        &format!(
            r##"{{"@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
              "@id": "#me", "@type": "foaf:Person",
              "owl:sameAs": {{"@id": "{owner}"}}, "owl\u003asameAs": {{"@id": "{hex_other}"}}}}"##
        ),
    );
    // A duplicate in a nested object and in the context.
    refused(
        "X1 nested",
        &format!(
            r##"{{"@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
              "@id": "#me", "owl:sameAs": {{"@id": "{owner}", "@id": "{owner}"}}}}"##
        ),
    );
    refused(
        "X1 context",
        &format!(
            r##"{{"@context": {{"owl": "http://www.w3.org/2002/07/owl#", "owl": "http://schema.org/"}},
              "@id": "#me", "owl:sameAs": {{"@id": "{owner}"}}}}"##
        ),
    );
}

#[test]
fn x3_to_x9_the_context() {
    let ctx = |name: &str, value: Value| with_context(a1(), name, value);
    refused_value("X3", &ctx("owl", json!("http://schema.org/")));
    refused_value(
        "X4",
        &ctx("owl", json!({"@id": "http://www.w3.org/2002/07/owl#"})),
    );
    let mut x5 = a1();
    x5["@context"].as_object_mut().expect("ctx").remove("owl");
    refused_value("X5", &x5);
    let mut x6 = ctx("id", json!("@id"));
    x6.as_object_mut().expect("obj").remove("@id");
    x6["id"] = json!("#me");
    refused_value("X6", &x6);
    refused_value("X7 vocab", &ctx("@vocab", json!("did:nostr:")));
    refused_value("X7 base", &ctx("@base", json!("https://evil.example/")));
    refused_value("X7 language", &ctx("@language", json!("en")));
    refused_value("X7 protected", &ctx("@protected", json!(true)));
    refused_value(
        "X7 import",
        &ctx("@import", json!("https://evil.example/c")),
    );
    refused_value(
        "X8 string",
        &with(a1(), "@context", json!("https://www.w3.org/ns/cid/v1")),
    );
    let mut x8 = a1();
    x8["@context"] = json!([a1()["@context"].clone(), "https://www.w3.org/ns/cid/v1"]);
    refused_value("X8 array", &x8);
    let x9 = with(
        ctx("d", json!("di")),
        "foaf:knows",
        json!({"@id": format!("d:{}", other().to_string().strip_prefix("di").expect("prefix"))}),
    );
    refused_value("X9", &x9);
    refused_value(
        "an unknown prefix",
        &ctx("ex", json!("http://example.org/")),
    );
    refused_value(
        "a prefix with another IRI",
        &ctx("foaf", json!("http://xmlns.com/foaf/0.1")),
    );
    refused_value(
        "a JSS term with another definition",
        &ctx("inbox", json!({"@id": "ldp:inbox"})),
    );
}

#[test]
fn x10_to_x12_hidden_places() {
    let graph = json!({
        "@context": a1()["@context"].clone(),
        "@graph": [{"@id": "#me", "owl:sameAs": owner_ref()}]
    });
    refused_value("X10", &graph);
    refused_value(
        "X10 beside",
        &with(
            a1(),
            "@graph",
            json!([{"@id": "#me", "owl:sameAs": other_ref()}]),
        ),
    );
    refused_value(
        "X11",
        &with(a1(), "@reverse", json!({"owl:sameAs": other_ref()})),
    );
    refused_value(
        "X12",
        &with(
            a1(),
            "@included",
            json!([{"@id": other().to_string(), "owl:sameAs": {"@id": "#me"}}]),
        ),
    );
    for keyword in [
        "@nest", "@index", "@set", "@list", "@value", "@json", "@none", "@Id", "@foo",
    ] {
        refused_value(keyword, &with(a1(), keyword, json!("x")));
    }
}

#[test]
fn x13_x14_other_identifiers() {
    refused_value(
        "X13",
        &with(a1(), "foaf:account", json!({"@id": other().to_string()})),
    );
    let hex = owner().to_hex();
    for variant in [
        format!("DID:nostr:{hex}"),
        format!("did:NOSTR:{hex}"),
        format!("did:nostr:{}", hex.to_uppercase()),
        format!(" did:nostr:{hex}"),
        format!("did:nostr:{hex} "),
    ] {
        refused_value(
            "X14 link",
            &with(a1(), "owl:sameAs", json!({"@id": variant})),
        );
        refused_value("X14 literal", &with(a1(), "foaf:nick", json!(variant)));
        refused_value(
            "X14 second link",
            &with(
                a1(),
                "owl:sameAs",
                json!([owner_ref(), {"@id": variant.clone()}]),
            ),
        );
    }
    refused_value(
        "a literal DID of another",
        &with(a1(), "foaf:nick", json!(other().to_string())),
    );
    refused_value(
        "the owner as a literal",
        &with(a1(), "foaf:nick", json!(owner().to_string())),
    );
    refused_value(
        "the owner in a value object",
        &with(a1(), "foaf:nick", json!({"@value": owner().to_string()})),
    );
    refused_value(
        "a DID member name",
        &with(a1(), &other().to_string(), json!("x")),
    );
    refused_value(
        "a DID in the context",
        &with_context(a1(), "foaf", json!(other().to_string())),
    );
}

#[test]
fn x15_to_x18_links_and_subjects() {
    refused_value("X15", &with(a1(), "owl:sameAs", json!(owner().to_string())));
    refused_value(
        "X15 value object",
        &with(a1(), "owl:sameAs", json!({"@value": owner().to_string()})),
    );
    refused_value(
        "X15 array",
        &with(a1(), "owl:sameAs", json!([owner().to_string()])),
    );
    refused_value(
        "X16 other host",
        &with(a1(), "@id", json!("https://evil.example/#me")),
    );
    refused_value("X16 other fragment", &with(a1(), "@id", json!("#alice")));
    let url = card_url(&owner());
    refused_value(
        "X16 absolute without URL",
        &with(a1(), "@id", json!(format!("{url}#me"))),
    );
    let with_url = with(a1(), "@id", json!(format!("{url}#me")));
    assert!(names(
        &serde_json::to_string(&with_url).expect("json"),
        Some(&url)
    ));
    assert!(
        !names(
            &serde_json::to_string(&with_url).expect("json"),
            Some("https://evil.example/card.jsonld")
        ),
        "another card URL"
    );
    refused_value(
        "X17",
        &with(
            with(a1(), "owl:sameAs", json!({"@id": "https://example.org/x"})),
            "foaf:knows",
            json!({"@id": "#me2", "owl:sameAs": owner_ref()}),
        ),
    );
    refused_value(
        "X17 with nothing at the root",
        &json!({
            "@context": a1()["@context"].clone(),
            "@id": "#me",
            "foaf:knows": {"@id": "#me2", "owl:sameAs": owner_ref()}
        }),
    );
    refused_value(
        "X18",
        &json!({
            "@context": {"foaf": "http://xmlns.com/foaf/0.1/"},
            "@id": "#me",
            "http://www.w3.org/2002/07/owl#sameAs": owner_ref()
        }),
    );
    refused_value(
        "a bare sameAs",
        &json!({
            "@context": {"foaf": "http://xmlns.com/foaf/0.1/"},
            "@id": "#me",
            "sameAs": owner_ref()
        }),
    );
}

#[test]
fn x19_to_x22_key_material_and_foreign_controllers() {
    let f = format!("fe70102{}", other().to_hex());
    let mut x19 = a1();
    x19["@context"] = jss_context();
    x19 = with(
        x19,
        "verificationMethod",
        json!([{"@id": "#k", "@type": "Multikey", "controller": "#me", "publicKeyMultibase": f}]),
    );
    x19 = with(x19, "authentication", json!(["#k"]));
    x19["@context"]
        .as_object_mut()
        .expect("ctx")
        .insert("owl".into(), json!("http://www.w3.org/2002/07/owl#"));
    refused_value("X19", &x19);
    for name in [
        "cid:verificationMethod",
        "cid:authentication",
        "cid:assertionMethod",
        "cid:controller",
    ] {
        let mut x20 = a1();
        x20["@context"] = jss_context();
        x20["@context"]
            .as_object_mut()
            .expect("ctx")
            .insert("owl".into(), json!("http://www.w3.org/2002/07/owl#"));
        refused_value(name, &with(x20, name, json!({"@id": "#k"})));
    }
    // The same JSS card without key material passes, so the refusals above
    // are about the key terms and nothing else.
    let mut ok = a1();
    ok["@context"] = jss_context();
    ok["@context"]
        .as_object_mut()
        .expect("ctx")
        .insert("owl".into(), json!("http://www.w3.org/2002/07/owl#"));
    assert!(names_value(&ok));
    refused_value(
        "X21",
        &with(
            ok.clone(),
            "controller",
            json!("https://evil.example/profile/card.jsonld#me"),
        ),
    );
    refused_value(
        "X21 reference",
        &with(ok.clone(), "controller", json!({"@id": "#other"})),
    );
    assert!(names_value(&with(ok.clone(), "controller", json!("#me"))));
    refused_value(
        "a key term as a key",
        &with(ok, "publicKeyMultibase", json!("z")),
    );
    refused_value("X22", &with(a1(), "nostr:pubkey", json!(other().to_hex())));
    refused_value("an undeclared prefix", &with(a1(), "as:inbox", json!("x")));
}

#[test]
fn x23_to_x24_scoped_contexts_and_json_literals() {
    refused_value(
        "X23 term",
        &with_context(
            a1(),
            "foaf:knows",
            json!({"@id": "foaf:knows", "@context": {"owl": "http://schema.org/"}}),
        ),
    );
    refused_value(
        "X23 node",
        &with(a1(), "@context", json!({"owl": "http://schema.org/"})),
    );
    refused_value(
        "X23 nested",
        &with(
            a1(),
            "foaf:knows",
            json!({"@context": {"owl": "http://schema.org/"}, "foaf:name": "x"}),
        ),
    );
    refused_value(
        "X24",
        &with(
            a1(),
            "foaf:nick",
            json!({"@value": {"x": other().to_string()}, "@type": "@json"}),
        ),
    );
    refused_value(
        "a value object with two modifiers",
        &with(
            with_xsd(a1()),
            "foaf:nick",
            json!({"@value": "x", "@language": "en", "@type": "xsd:string"}),
        ),
    );
    refused_value(
        "a value object with another member",
        &with(a1(), "foaf:nick", json!({"@value": "x", "@id": "#a"})),
    );
}

#[test]
fn x25_shapes_and_depth() {
    refused("X25 array", &format!("[{}]", profile_card(&owner())));
    refused("X25 scalar", "\"x\"");
    refused("X25 empty", "");
    // Containers nested to `levels`: the root, then `levels - 1` objects.
    let chain = |levels: usize| {
        let mut inner = json!({"foaf:nick": "x"});
        for _ in 0..levels.saturating_sub(2) {
            inner = json!({"foaf:knows": inner});
        }
        with(a1(), "foaf:knows", inner)
    };
    assert!(names_value(&chain(8)), "eight deep is the limit");
    refused_value("X25 nine deep", &chain(9));
    let mut shallow = a1();
    shallow["foaf:knows"] = json!({"foaf:knows": {"foaf:nick": "x"}});
    assert!(names_value(&shallow), "a modest nesting is fine");
    refused_value("X25 null context", &with(a1(), "@context", Value::Null));
    refused_value(
        "a missing context",
        &json!({"@id": "#me", "owl:sameAs": owner_ref()}),
    );
    let mut missing_id = a1();
    missing_id.as_object_mut().expect("obj").remove("@id");
    refused_value("a missing subject", &missing_id);
    refused_value("a numeric subject", &with(a1(), "@id", json!(1)));
}

#[test]
fn x26_bytes() {
    let text = profile_card(&owner());
    refused(
        "lone surrogate",
        &text.replace(
            "\"foaf:Person\"",
            "\"foaf:Person\", \"foaf:nick\": \"\\ud800\"",
        ),
    );
    // A card whose last member is a lone-surrogate string.
    let with_nick = text.replace(
        "\"@type\": \"foaf:Person\",",
        "\"@type\": \"foaf:Person\", \"foaf:nick\": \"ok\",",
    );
    assert!(names(&with_nick, None), "the control passes");
    refused(
        "lone surrogate 2",
        &with_nick.replace("\"ok\"", "\"\\udc00\""),
    );
    assert!(!card_names_owner(b"\xff\xfe{}", &owner(), None));
    let mut invalid = text.clone().into_bytes();
    let at = text.find("foaf:Person").expect("present");
    invalid[at] = 0xff;
    assert!(!card_names_owner(&invalid, &owner(), None), "invalid UTF-8");
    let mut bom = b"\xef\xbb\xbf".to_vec();
    bom.extend_from_slice(text.as_bytes());
    assert!(!card_names_owner(&bom, &owner(), None), "BOM");
    let mut padded = text.clone().into_bytes();
    padded.resize(PROFILE_MAX_BYTES, b' ');
    assert!(card_names_owner(&padded, &owner(), None), "at the limit");
    padded.push(b' ');
    assert!(!card_names_owner(&padded, &owner(), None), "over the limit");
    refused("trailing bytes", &format!("{text}{{}}"));
}

#[test]
fn x27_x28_nulls_and_absolute_names() {
    refused_value("null subject", &with(a1(), "@id", Value::Null));
    refused_value("null link", &with(a1(), "owl:sameAs", Value::Null));
    refused_value("empty link", &with(a1(), "owl:sameAs", json!([])));
    refused_value("null property", &with(a1(), "foaf:nick", Value::Null));
    refused_value("empty property", &with(a1(), "foaf:nick", json!([])));
    refused_value("nested arrays", &with(a1(), "foaf:nick", json!([["x"]])));
    refused_value("X28", &with(a1(), "foaf://evil.example/x", json!("x")));
    refused_value("the empty name", &with(a1(), "", json!("x")));
    refused_value(
        "owl other than sameAs",
        &with(a1(), "owl:differentFrom", owner_ref()),
    );
    refused_value(
        "blank node id",
        &with(a1(), "foaf:knows", json!({"@id": "_:b0", "foaf:nick": "x"})),
    );
    refused_value(
        "a bad IRI",
        &with(
            a1(),
            "foaf:homepage",
            json!({"@id": "https://example.org/a b"}),
        ),
    );
    refused_value(
        "a javascript IRI",
        &with(a1(), "foaf:homepage", json!({"@id": "javascript:alert(1)"})),
    );
    refused_value("a Multikey type", &with(a1(), "@type", json!("Multikey")));
}

// ------------------------------------------------------- review fixes

/// A card context wide enough for the reviewer's cards.
fn review_context() -> Value {
    json!({
        "foaf": "http://xmlns.com/foaf/0.1/",
        "owl": "http://www.w3.org/2002/07/owl#",
        "solid": "http://www.w3.org/ns/solid/terms#",
        "vcard": "http://www.w3.org/2006/vcard/ns#",
        "cid": "https://www.w3.org/ns/cid/v1#",
        "controller": {"@id": "cid:controller", "@type": "@id"},
        "oidcIssuer": {"@id": "solid:oidcIssuer", "@type": "@id"},
        "service": {"@id": "cid:service", "@container": "@set"},
        "serviceEndpoint": {"@id": "cid:serviceEndpoint", "@type": "@id"}
    })
}

/// The owner's card over [`review_context`], with `extra` members added.
fn review_card(extra: &[(&str, Value)]) -> Value {
    let mut card = json!({
        "@context": review_context(),
        "@id": "#me",
        "owl:sameAs": owner_ref()
    });
    for (name, value) in extra {
        card = with(card, name, value.clone());
    }
    card
}

/// Another member's `WebID` on the same origin.
fn foreign_web_id() -> String {
    format!("{}#me", card_url(&other()))
}

/// Asserts `oracle` rejects `card`, the way it would have had the rule
/// accepted it.
#[track_caller]
fn oracle_rejects(label: &str, card: &Value) {
    let text = serde_json::to_string(card).expect("json");
    let url = card_url(&owner());
    let outcome = std::panic::catch_unwind(|| oracle(&text, &url, &owner()));
    assert!(outcome.is_err(), "{label}: the oracle let the card through");
}

#[test]
fn f1_embedded_node_subjects() {
    let url = card_url(&owner());
    let node = |id: Option<&str>| {
        let mut n = json!({"foaf:nick": "x"});
        if let Some(id) = id {
            n["@id"] = json!(id);
        }
        with(a1(), "foaf:knows", n)
    };
    let text = |card: &Value| serde_json::to_string(card).expect("json");
    // Allowed: no subject, #frag, and U#frag with the card URL.
    for (label, id) in [("no id", None), ("fragment", Some("#frag"))] {
        let card = node(id);
        assert!(names(&text(&card), None), "{label}");
        assert!(names(&text(&card), Some(&url)), "{label} with a URL");
        oracle_accepted(&text(&card), &owner());
    }
    let absolute = node(Some(&format!("{url}#frag")));
    assert!(names(&text(&absolute), Some(&url)));
    assert!(!names(&text(&absolute), None), "U#frag needs the URL");
    oracle_accepted(&text(&absolute), &owner());
    // Refused: every other subject, and the root's own.
    for (label, id) in [
        ("foreign WebID", foreign_web_id()),
        ("absolute", "https://example.org/x".to_owned()),
        ("the document", url.clone()),
        ("empty", String::new()),
        ("compact", "foaf:Person".to_owned()),
        ("blank", "_:b0".to_owned()),
        ("the root", "#me".to_owned()),
        ("the absolute root", format!("{url}#me")),
        ("an empty fragment", "#".to_owned()),
        ("another card", format!("{}#frag", card_url(&other()))),
        ("a DID", other().to_string()),
    ] {
        let card = node(Some(&id));
        assert!(!names(&text(&card), Some(&url)), "{label} with a URL");
        assert!(!names(&text(&card), None), "{label}");
    }
    // A plain reference to anything allowed stays allowed.
    let reference = with(a1(), "foaf:knows", json!({"@id": foreign_web_id()}));
    assert!(names_value(&reference));
    oracle_accepted(&serde_json::to_string(&reference).expect("json"), &owner());
    // Identity links belong to the root alone.
    let ctx = review_context();
    for (label, member) in [
        ("controller", ("controller", json!("#me"))),
        ("owl:sameAs", ("owl:sameAs", owner_ref())),
        (
            "owl:sameAs elsewhere",
            ("owl:sameAs", json!({"@id": "#me"})),
        ),
    ] {
        let mut card = review_card(&[]);
        card["@context"] = ctx.clone();
        card["foaf:knows"] = json!({"@id": "#frag", member.0: member.1});
        assert!(!names_value(&card), "embedded {label}");
        card["foaf:knows"] = json!({member.0: member.1});
        assert!(!names_value(&card), "blank embedded {label}");
    }
    // The same members on the root are fine.
    assert!(names_value(&review_card(&[("controller", json!("#me"))])));
}

#[test]
fn f2_same_as_is_the_owner_only() {
    for (label, value) in [
        (
            "owner and a WebID",
            json!([owner_ref(), {"@id": foreign_web_id()}]),
        ),
        ("a WebID only", json!({"@id": foreign_web_id()})),
        (
            "owner and https",
            json!([owner_ref(), {"@id": "https://example.org/a"}]),
        ),
        ("owner and the root", json!([owner_ref(), {"@id": "#me"}])),
        ("a foreign DID", json!([owner_ref(), other_ref()])),
    ] {
        refused_value(label, &with(a1(), "owl:sameAs", value.clone()));
        refused_value(
            label,
            &with(
                with_context(a1(), "schema", json!("http://schema.org/")),
                "schema:sameAs",
                value,
            ),
        );
    }
    // The owner twice, or under both predicates, is fine.
    let both = with(
        with_context(a1(), "schema", json!("http://schema.org/")),
        "schema:sameAs",
        json!([owner_ref()]),
    );
    assert!(names_value(&both));
    oracle_accepted(&serde_json::to_string(&both).expect("json"), &owner());
    // Other accounts have a home that is not sameAs.
    assert!(names_value(&with(
        a1(),
        "foaf:account",
        json!({"@id": "https://example.org/ada"})
    )));
}

#[test]
fn f3_key_and_identity_binding_properties() {
    let hex = other().to_hex();
    for (name, value) in [
        ("vcard:hasKey", json!({"@id": "https://evil.example/k.pem"})),
        ("vcard:key", json!(format!("fe70102{hex}"))),
        ("foaf:openid", json!({"@id": "https://evil.example/id"})),
        ("foaf:openid", json!(true)),
    ] {
        let root = review_card(&[(name, value.clone())]);
        refused_value(&format!("root {name}"), &root);
        let embedded = review_card(&[("foaf:knows", json!({name: value}))]);
        refused_value(&format!("embedded {name}"), &embedded);
    }
    // foaf:mbox is ordinary contact data and stays.
    let mbox = review_card(&[("foaf:mbox", json!({"@id": "mailto:ada@example.org"}))]);
    assert!(names_value(&mbox));
    oracle_accepted(&serde_json::to_string(&mbox).expect("json"), &owner());
}

#[test]
fn f4_list_items() {
    for (label, list) in [
        ("empty object", json!({"@list": [{}]})),
        ("type only", json!({"@list": [{"@type": "foaf:Person"}]})),
        ("language only", json!({"@list": [{"@language": "en"}]})),
        ("node", json!({"@list": [{"foaf:nick": "x"}]})),
        (
            "id and member",
            json!({"@list": [{"@id": "#a", "foaf:nick": "x"}]}),
        ),
        (
            "foreign DID",
            json!({"@list": [{"@id": other().to_string()}]}),
        ),
    ] {
        refused_value(label, &with(a1(), "foaf:knows", list));
    }
    for (label, list) in [
        (
            "references",
            json!({"@list": [{"@id": "https://example.org/a"}]}),
        ),
        (
            "value objects",
            json!({"@list": [{"@value": "x", "@language": "en"}]}),
        ),
        ("literals", json!({"@list": ["a", 1, true]})),
    ] {
        let card = with(a1(), "foaf:knows", list);
        assert!(names_value(&card), "{label}");
        oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
    }
    // An IRI-valued term takes no list at all.
    let controller_list = |item: Value| review_card(&[("controller", json!({"@list": [item]}))]);
    refused_value("controller list", &controller_list(json!({"@id": "#me"})));
    refused_value(
        "controller list, another reference",
        &controller_list(json!({"@id": foreign_web_id()})),
    );
}

#[test]
fn e1_to_e5_the_reviewers_cards_are_refused() {
    let url = card_url(&owner());
    let foreign = foreign_web_id();
    let cards = [
        (
            "E1",
            review_card(&[(
                "foaf:knows",
                json!({
                    "@id": foreign,
                    "controller": "#me",
                    "owl:sameAs": {"@id": "#me"},
                    "oidcIssuer": "https://evil.example/"
                }),
            )]),
        ),
        (
            "E2",
            review_card(&[(
                "owl:sameAs",
                json!([owner_ref(), {"@id": foreign_web_id()}]),
            )]),
        ),
        (
            "E3",
            review_card(&[(
                "foaf:knows",
                json!({"@list": [{}, {"@type": "foaf:Person"}]}),
            )]),
        ),
        (
            "E3b",
            review_card(&[("foaf:knows", json!({"@list": [{"@language": "en"}]}))]),
        ),
        (
            "E4",
            review_card(&[
                ("vcard:hasKey", json!({"@id": "https://evil.example/k.pem"})),
                ("vcard:key", json!(format!("fe70102{}", other().to_hex()))),
            ]),
        ),
        (
            "E5",
            review_card(&[(
                "service",
                json!([{
                    "@id": foreign_web_id(),
                    "controller": "#me",
                    "serviceEndpoint": "https://evil.example/"
                }]),
            )]),
        ),
        (
            "E15",
            review_card(&[("foaf:openid", json!({"@id": "https://evil.example/id"}))]),
        ),
    ];
    for (label, card) in &cards {
        let text = serde_json::to_string(card).expect("json");
        assert!(!names(&text, None), "{label}");
        assert!(
            !card_names_owner(text.as_bytes(), &owner(), Some(&url)),
            "{label}"
        );
    }
    // The oracle is real: it rejects the cards that carry the identity
    // statements, so it would have flagged them had the rule let them in.
    for (label, card) in &cards {
        if matches!(*label, "E3" | "E3b") {
            continue; // no identity is reachable through these
        }
        oracle_rejects(label, card);
    }
}

#[test]
fn r2_topic_properties_name_this_document_only() {
    let url = card_url(&owner());
    let jss = |value: Value| {
        let mut card = jss_profile("#me", "schema:sameAs");
        card["controller"] = json!("#me");
        card["service"][0]["@id"] = json!("#oidc");
        card["isPrimaryTopicOf"] = value;
        card
    };
    let text = |c: &Value| serde_json::to_string(c).expect("json");
    for good in [json!(""), json!(url)] {
        assert!(names(&text(&jss(good.clone())), Some(&url)), "{good}");
    }
    assert!(!names(&text(&jss(json!(url))), None), "U needs the URL");
    for bad in [
        json!(card_url(&other())),
        json!("https://example.org/"),
        json!("#me"),
        json!({"@id": "https://example.org/"}),
    ] {
        refused_value("isPrimaryTopicOf", &jss(bad.clone()));
        refused_value(
            "mainEntityOfPage",
            &with(jss(json!("")), "mainEntityOfPage", bad),
        );
    }
    // Compact names follow the same rule, and only on the root.
    let compact = |name: &str, value: Value| {
        with(
            with_context(a1(), "schema", json!("http://schema.org/")),
            name,
            value,
        )
    };
    for name in ["foaf:isPrimaryTopicOf", "schema:mainEntityOfPage"] {
        let ok = compact(name, json!({"@id": ""}));
        assert!(names(&text(&ok), Some(&url)), "{name}");
        oracle_accepted(&text(&ok), &owner());
        refused_value(name, &compact(name, json!({"@id": card_url(&other())})));
        refused_value(
            name,
            &with(a1(), "foaf:knows", json!({"@id": "#f", name: {"@id": ""}})),
        );
    }
    // The ordinary profile properties named by the review stay allowed.
    for name in ["foaf:homepage", "foaf:weblog", "foaf:jabberID", "foaf:mbox"] {
        assert!(
            names_value(&with(a1(), name, json!({"@id": "https://example.org/a"}))),
            "{name}"
        );
    }
    refused_value(
        "foaf:mbox_sha1sum",
        &with(a1(), "foaf:mbox_sha1sum", json!("abc")),
    );
}

#[test]
fn r2_the_lws_prefix_is_not_a_property_prefix() {
    let lws = |card: Value| with_context(card, "lws", json!("https://www.w3.org/ns/lws#"));
    for (name, value) in [
        ("lws:controller", json!({"@id": foreign_web_id()})),
        (
            "lws:verificationMethod",
            json!({"@id": "https://evil.example/k"}),
        ),
        ("lws:anything", json!("x")),
    ] {
        refused_value(name, &lws(with(a1(), name, value)));
    }
    // It stays usable as a type, which JSS needs for `lws:OpenIdProvider`.
    let typed = lws(with(
        a1(),
        "@type",
        json!(["foaf:Person", "lws:OpenIdProvider"]),
    ));
    assert!(names_value(&typed));
    let url = card_url(&owner());
    let a4 = jss_profile(&format!("{url}#me"), "schema:sameAs");
    assert!(names(
        &serde_json::to_string(&a4).expect("json"),
        Some(&url)
    ));
}

#[test]
fn the_jss_reader_port_reports_what_jss_reports() {
    let doc = card_url(&owner());
    let text = profile_card(&owner());
    let card: Value = serde_json::from_str(&text).expect("json");
    assert!(jss_binds(&card, &owner(), &doc));
    assert!(!jss_binds(&card, &other(), &doc));
    // A card that carried key material would be seen by the port.
    let f = other();
    let mut keyed = card.clone();
    keyed["@id"] = json!("#me");
    keyed["verificationMethod"] = json!([{
        "id": "#k", "controller": "#me",
        "publicKeyMultibase": format!("fe70102{}", f.to_hex())
    }]);
    keyed["authentication"] = json!(["#k"]);
    assert!(jss_binds(&keyed, &f, &doc), "the port misses a bound key");
    // And the raw sameAs reader is case-insensitive and sees string values.
    let mut shouting = card;
    shouting["sameAs"] = json!(f.to_string().to_uppercase());
    assert!(jss_binds(&shouting, &f, &doc));
}

// ---------------------------------------------------------------- mutants

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).expect("fits")).expect("fits")
    }
}

/// A verification-method-shaped object carrying the foreign key.
fn key_method(pick: usize) -> Value {
    use base64::Engine as _;
    let hex = other().to_hex();
    if pick.is_multiple_of(2) {
        json!({"id": "#k", "controller": "#me", "publicKeyMultibase": format!("fe70102{hex}")})
    } else {
        let x: Vec<u8> = (0..32)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
            .collect();
        json!({
            "id": "#k",
            "controller": "#me",
            "publicKeyJwk": {
                "kty": "EC",
                "crv": "secp256k1",
                "x": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(x),
                "y": "AA"
            }
        })
    }
}

fn count(v: &Value) -> usize {
    1 + match v {
        Value::Array(a) => a.iter().map(count).sum(),
        Value::Object(o) => o.values().map(count).sum(),
        _ => 0,
    }
}

fn apply(v: &mut Value, n: &mut usize, f: &mut dyn FnMut(&mut Value)) {
    if *n == 0 {
        f(v);
        *n = usize::MAX;
        return;
    }
    *n -= 1;
    match v {
        Value::Array(a) => {
            for item in a {
                apply(item, n, f);
                if *n == usize::MAX {
                    return;
                }
            }
        }
        Value::Object(o) => {
            for item in o.values_mut() {
                apply(item, n, f);
                if *n == usize::MAX {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn pool_strings() -> Vec<String> {
    let url = card_url(&owner());
    vec![
        foreign_web_id(),
        format!("{url}#me"),
        format!("{url}#frag"),
        url,
        "#frag".into(),
        "#oidc".into(),
        owner().to_string(),
        other().to_string(),
        owner().to_string().to_uppercase(),
        format!(" {}", owner()),
        "#me".into(),
        "#other".into(),
        String::new(),
        "owl".into(),
        "foaf".into(),
        "http://schema.org/".into(),
        "http://www.w3.org/2002/07/owl#".into(),
        "https://evil.example/".into(),
        "did:".into(),
        "di".into(),
        "@id".into(),
        "@vocab".into(),
        "x".into(),
        "foaf:Person".into(),
        "owl:sameAs".into(),
        "schema:sameAs".into(),
        "mailto:a@example.org".into(),
    ]
}

fn pool_keys() -> Vec<String> {
    [
        "owl:sameAs",
        "schema:sameAs",
        "sameAs",
        "@graph",
        "@reverse",
        "@included",
        "@id",
        "@type",
        "@context",
        "@value",
        "@list",
        "owl",
        "foaf",
        "schema",
        "cid",
        "cid:authentication",
        "verificationMethod",
        "authentication",
        "controller",
        "foaf:knows",
        "foaf:account",
        "foaf:nick",
        "inbox",
        "service",
        "oidcIssuer",
        "serviceEndpoint",
        "vcard:hasKey",
        "vcard:key",
        "foaf:openid",
        "foaf:mbox",
        "vcard:note",
        "d",
        "http://www.w3.org/2002/07/owl#sameAs",
        "nostr:pubkey",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

fn pool_value(rng: &mut Rng, strings: &[String]) -> Value {
    let s = strings[rng.below(strings.len())].clone();
    match rng.below(11) {
        0 => json!(s),
        10 => json!({"@id": "#frag", "controller": "#me"}),
        6 => json!({"@id": s, "controller": s}),
        7 => json!({"@id": s, "foaf:nick": "x", "oidcIssuer": s}),
        8 => json!({"@list": [{"@id": s}, {}, {"@type": "foaf:Person"}]}),
        9 => json!([{"@id": s}, {"@id": "#me"}]),
        1 => json!({ "@id": s }),
        2 => json!([{ "@id": s }]),
        3 => json!({ "@value": s }),
        4 => json!([s]),
        _ => json!({"@id": s, "owl:sameAs": {"@id": s}}),
    }
}

fn mutate(card: &mut Value, rng: &mut Rng, strings: &[String], keys: &[String]) {
    let total = count(card);
    let mut n = rng.below(total);
    let op = rng.below(9);
    let key = keys[rng.below(keys.len())].clone();
    let value = pool_value(rng, strings);
    let pick = rng.below(1 << 20);
    apply(card, &mut n, &mut |node| match (op, &mut *node) {
        (0, _) => *node = value.clone(),
        (1, Value::Object(o)) => {
            o.insert(key.clone(), value.clone());
        }
        (2, Value::Object(o)) if !o.is_empty() => {
            let at = pick % o.len();
            let old = o.keys().nth(at).cloned().expect("a key");
            if let Some(v) = o.remove(&old) {
                o.insert(key.clone(), v);
            }
        }
        (3, Value::Object(o)) if !o.is_empty() => {
            let at = pick % o.len();
            let old = o.keys().nth(at).cloned().expect("a key");
            o.remove(&old);
        }
        (4, Value::Object(o)) if !o.is_empty() => {
            let at = pick % o.len();
            let copy = o.values().nth(at).cloned().expect("a value");
            o.insert(key.clone(), copy);
        }
        (5, Value::Array(a)) => a.push(value.clone()),
        (6, Value::String(_)) => *node = json!(strings[pick % strings.len()]),
        (7, _) => *node = json!([node.clone(), value.clone()]),
        (8, Value::Object(o)) => {
            // A verification method for a foreign key, in both encodings the
            // JSS reader knows, listed under `authentication`.
            o.insert("verificationMethod".into(), json!([key_method(pick)]));
            o.insert("authentication".into(), json!(["#k"]));
        }
        _ => {}
    });
}

/// Duplicates one member line of the pretty text, to give the parsers a
/// repeated name.
fn duplicate_line(text: &str, rng: &mut Rng) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let candidates: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains("\": "))
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        return text.to_owned();
    }
    let at = candidates[rng.below(candidates.len())];
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        out.push((*line).to_owned());
        if i == at {
            out.push(if line.trim_end().ends_with(',') {
                (*line).to_owned()
            } else {
                format!("{line},")
            });
        }
    }
    out.join("\n")
}

#[test]
fn accepted_mutants_are_safe_to_a_json_ld_processor() {
    let url = card_url(&owner());
    let seeds = [
        a1(),
        jss_profile(&format!("{url}#me"), "schema:sameAs"),
        rich_card(),
        review_card(&[
            ("foaf:knows", json!({"@id": "#frag", "foaf:nick": "x"})),
            ("controller", json!("#me")),
            (
                "service",
                json!([{"@id": "#oidc", "serviceEndpoint": "https://example.org/"}]),
            ),
        ]),
    ];
    let strings = pool_strings();
    let keys = pool_keys();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut accepted = 0_usize;
    let mut accepted_changed = 0_usize;
    let mut generated = [0_usize; 5];
    for round in 0..10_000 {
        let seed = &seeds[round % seeds.len()];
        let mut mutant = seed.clone();
        for _ in 0..=rng.below(3) {
            mutate(&mut mutant, &mut rng, &strings, &keys);
        }
        let mut text = serde_json::to_string_pretty(&mutant).expect("json");
        if rng.below(8) == 0 {
            text = duplicate_line(&text, &mut rng);
        }
        // The generator can reach the shapes the review found.
        let foreign = foreign_web_id();
        for (slot, hit) in [
            text.contains(&foreign),
            ["vcard:hasKey", "vcard:key", "foaf:openid"]
                .iter()
                .any(|k| text.contains(k)),
            text.contains("\"owl:sameAs\": [") || text.contains("\"schema:sameAs\": ["),
            text.contains("publicKeyMultibase") && text.contains("\"authentication\": ["),
            text.contains("publicKeyJwk") && text.contains("\"authentication\": ["),
        ]
        .into_iter()
        .enumerate()
        {
            generated[slot] += usize::from(hit);
        }
        for card_url in [None, Some(url.as_str())] {
            if card_names_owner(text.as_bytes(), &owner(), card_url) {
                accepted += 1;
                if &mutant != seed {
                    accepted_changed += 1;
                }
                oracle_accepted(&text, &owner());
            }
        }
    }
    assert!(
        generated.iter().all(|&n| n > 50),
        "the generator rarely reaches the reviewed shapes: {generated:?}"
    );
    assert!(accepted > 100, "only {accepted} mutants were accepted");
    assert!(
        accepted_changed > 10,
        "only {accepted_changed} changed mutants were accepted"
    );
}
