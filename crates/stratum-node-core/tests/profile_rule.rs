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
        "foaf:openid": true,
        "foaf:workplaceHomepage": {"@id": "https://example.org/"},
        "foaf:homepage": {"@id": "https://example.org/people/ada/"},
        "foaf:account": {"@id": "https://example.org/ada"}
    })
}

fn with_xsd(card: Value) -> Value {
    with_context(card, "xsd", json!("http://www.w3.org/2001/XMLSchema#"))
}

// ---------------------------------------------------------------- oracle

/// Parses `text` as JSON-LD against `base` and asserts the "accepted implies
/// safe" properties for `owner`.
fn oracle(text: &str, base: &str, owner: &DidNostr) {
    let owner_did = owner.to_string();
    let subject = format!("<{base}#me>");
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
        for iri in [&subj, &object] {
            if let Some(iri) = iri.strip_prefix('<').and_then(|i| i.strip_suffix('>')) {
                assert!(
                    !iri.to_ascii_lowercase().starts_with("did:") || iri == owner_did,
                    "a foreign identifier {iri} in\n{text}"
                );
            }
        }
        for forbidden in [
            "verificationMethod",
            "authentication",
            "assertionMethod",
            "publicKeyJwk",
            "publicKeyMultibase",
        ] {
            assert_ne!(
                predicate,
                format!("https://www.w3.org/ns/cid/v1#{forbidden}"),
                "key material in\n{text}"
            );
        }
        let same_as = predicate == "http://www.w3.org/2002/07/owl#sameAs"
            || predicate == "http://schema.org/sameAs";
        if same_as {
            assert!(
                !object.starts_with('"'),
                "a literal sameAs object {object} in\n{text}"
            );
            if subj == subject && object == format!("<{owner_did}>") {
                linked = true;
            }
        }
    }
    assert!(linked, "the owner is not linked from {subject} in\n{text}");
}

fn oracle_accepted(text: &str, owner: &DidNostr) {
    oracle(text, &card_url(owner), owner);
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
fn a3_same_as_array() {
    let card = with(
        a1(),
        "owl:sameAs",
        json!([owner_ref(), {"@id": "https://example.org/someone"}]),
    );
    assert!(names_value(&card));
    oracle_accepted(&serde_json::to_string(&card).expect("json"), &owner());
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
    vec![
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
    match rng.below(6) {
        0 => json!(s),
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
    let op = rng.below(8);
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
        serde_json::to_value(a1()).expect("a1"),
        jss_profile(&format!("{url}#me"), "schema:sameAs"),
        rich_card(),
    ];
    let strings = pool_strings();
    let keys = pool_keys();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut accepted = 0_usize;
    let mut accepted_changed = 0_usize;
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
    assert!(accepted > 100, "only {accepted} mutants were accepted");
    assert!(
        accepted_changed > 10,
        "only {accepted_changed} changed mutants were accepted"
    );
}
