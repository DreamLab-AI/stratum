//! Step 4f, slice 3, the node-core cases: SJ80 (the manifest's `egress`),
//! SJ81 and SJ82 (the terms of a consent) and SJ88 (the consent body
//! carries a hash and nothing else). Slice 4 changed the lines that said
//! the LAN class was refused (SJ80), the offer (SJ85) and the statement
//! (SJ122); its own cases are in `egress_lan.rs`.

use serde_json::{json, Value};
use stratum_node_core::{
    is_valid_egress_host, ApplicationId, ConsentRequest, EgressDestination, EgressTerms,
    InstallationId, JobCeilings, ManifestRule, Sha256Digest, ValidManifest,
    MAX_EGRESS_DESTINATIONS,
};

fn base() -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": "none",
        "max_body_bytes": 65536
    })
}

fn with_egress(egress: &Value) -> Value {
    let mut m = base();
    m["egress"] = egress.clone();
    m
}

fn refused(manifest: &Value) -> (ManifestRule, String) {
    let err = ValidManifest::from_value(manifest, &JobCeilings::DEFAULT).expect_err("refused");
    (err.rule(), err.field().to_owned())
}

fn none() -> Vec<EgressDestination> {
    Vec::new()
}

fn dest(host: &str, port: u16) -> EgressDestination {
    EgressDestination::new(host, port).expect("a valid destination")
}

#[test]
fn sj80_a_manifest_may_declare_up_to_eight_exact_destinations_and_round_trips() {
    let egress = json!({
        "external": [
            {"host": "api.example.org", "port": 443},
            {"host": "files.example.org", "port": 8443}
        ],
        "max_bytes": 1_048_576
    });
    let valid =
        ValidManifest::from_value(&with_egress(&egress), &JobCeilings::DEFAULT).expect("valid");
    let declared = valid.manifest().egress.as_ref().expect("declared");
    assert_eq!(declared.external.len(), 2);
    assert_eq!(declared.max_bytes, Some(1_048_576));
    let back =
        ValidManifest::parse(valid.to_json().as_bytes(), &JobCeilings::DEFAULT).expect("parses");
    assert_eq!(back, valid);

    let eight: Vec<Value> = (0..MAX_EGRESS_DESTINATIONS)
        .map(|i| json!({"host": format!("h{i}.example.org"), "port": 443}))
        .collect();
    ValidManifest::from_value(
        &with_egress(&json!({ "external": eight })),
        &JobCeilings::DEFAULT,
    )
    .expect("eight are allowed");
}

#[test]
fn sj80_a_manifest_without_egress_serialises_without_the_member() {
    let valid = ValidManifest::from_value(&base(), &JobCeilings::DEFAULT).expect("valid");
    assert!(valid.manifest().egress.is_none());
    assert!(!valid.to_json().contains("egress"), "{}", valid.to_json());
}

#[test]
fn sj80_refusals_name_their_rule_and_member() {
    let one =
        |host: &str, port: Value| with_egress(&json!({"external": [{"host": host, "port": port}]}));
    for host in [
        "*.example.org",
        "*",
        "192.0.2.1",
        "127.0.0.1",
        "::1",
        "[::1]",
        "2001:db8::1",
        "localhost",
        "API.example.org",
        "",
        "a..example.org",
        "-a.example.org",
        "a-.example.org",
        "exa mple.org",
        "example.org:443",
        "example.org.",
    ] {
        assert_eq!(
            refused(&one(host, json!(443))),
            (ManifestRule::Egress, "egress.external[0].host".to_owned()),
            "{host:?}"
        );
    }
    let long = format!("{}.example.org", "a".repeat(64));
    assert_eq!(refused(&one(&long, json!(443))).0, ManifestRule::Egress);
    let label = "a".repeat(60);
    let over_all = format!("{}.org", [label.as_str(); 5].join("."));
    assert_eq!(refused(&one(&over_all, json!(443))).0, ManifestRule::Egress);

    for port in [json!(0), json!(65536), json!(-1), json!(1.5)] {
        assert_eq!(
            refused(&one("api.example.org", port.clone())),
            (ManifestRule::Egress, "egress.external[0].port".to_owned()),
            "{port}"
        );
    }
    assert_eq!(
        refused(&one("api.example.org", json!("443"))).0,
        ManifestRule::Egress
    );

    let twice = with_egress(&json!({"external": [
        {"host": "api.example.org", "port": 443},
        {"host": "api.example.org", "port": 443}
    ]}));
    assert_eq!(
        refused(&twice),
        (ManifestRule::Egress, "egress.external[1]".to_owned())
    );

    let nine: Vec<Value> = (0..=MAX_EGRESS_DESTINATIONS)
        .map(|i| json!({"host": format!("h{i}.example.org"), "port": 443}))
        .collect();
    assert_eq!(
        refused(&with_egress(&json!({ "external": nine }))),
        (ManifestRule::Egress, "egress.external".to_owned())
    );
    assert_eq!(
        refused(&with_egress(&json!({"external": []}))),
        (ManifestRule::Egress, "egress.external".to_owned())
    );

    // The LAN class is slice 4 (`egress_lan.rs`); an empty list of either
    // class is still no list.
    assert_eq!(
        refused(&with_egress(&json!({"lan": []}))).0,
        ManifestRule::Egress
    );

    // Any other member, a missing list, a zero ceiling.
    assert_eq!(
        refused(&with_egress(&json!({
            "external": [{"host": "api.example.org", "port": 443}],
            "wildcard": true
        })))
        .0,
        ManifestRule::UnknownMember
    );
    assert_eq!(
        refused(&with_egress(&json!({"max_bytes": 5}))),
        (ManifestRule::Egress, "egress".to_owned()),
        "a ceiling alone names no destination"
    );
    assert_eq!(
        refused(&with_egress(&json!({
            "external": [{"host": "api.example.org", "port": 443}],
            "max_bytes": 0
        })))
        .0,
        ManifestRule::Egress
    );
    assert_eq!(
        refused(&with_egress(&json!({
            "external": [{"host": "api.example.org", "port": 443, "path": "/"}]
        })))
        .0,
        ManifestRule::UnknownMember
    );
}

#[test]
fn sj80_the_host_grammar_is_exact() {
    for good in ["a.example.org", "a-b.c1.example", "x.io", "1a.example.org"] {
        assert!(is_valid_egress_host(good), "{good}");
    }
    for bad in [
        "example",
        "1.2.3.4",
        "a.b.1",
        "1.0x2",
        "0xc0.0xa8.0xa.0x7",
        "10.1",
        "a.1b",
        "A.example.org",
        "a_b.example.org",
    ] {
        assert!(!is_valid_egress_host(bad), "{bad}");
    }
}

fn ids() -> (InstallationId, ApplicationId) {
    (
        InstallationId::from_bytes([1; 16]),
        ApplicationId::from_bytes([2; 16]),
    )
}

#[test]
fn sj81_the_terms_hash_is_order_independent_and_covers_every_part() {
    let (i, a) = ids();
    let d1 = dest("a.example.org", 443);
    let d2 = dest("b.example.org", 443);
    let secrets = vec!["token".to_owned(), "extra".to_owned()];
    let base = EgressTerms::new(i, a, vec![d1.clone(), d2.clone()], secrets.clone());
    let reordered = EgressTerms::new(
        i,
        a,
        vec![d2.clone(), d1.clone(), d1.clone()],
        vec!["extra".to_owned(), "token".to_owned(), "token".to_owned()],
    );
    assert_eq!(base.sha256(), reordered.sha256());
    assert_eq!(
        base.canonical_text(),
        format!(
            "stratum-egress-terms/v2\nstatement:{}\ninstallation:{i}\napplication:{a}\nexternal:a.example.org:443\nexternal:b.example.org:443\nsecret:extra\nsecret:token\n",
            Sha256Digest::of(stratum_node_core::EGRESS_STATEMENT.as_bytes())
        )
    );

    let changed = [
        EgressTerms::new(
            InstallationId::from_bytes([9; 16]),
            a,
            vec![d1.clone(), d2.clone()],
            secrets.clone(),
        ),
        EgressTerms::new(
            i,
            ApplicationId::from_bytes([9; 16]),
            vec![d1.clone(), d2.clone()],
            secrets.clone(),
        ),
        EgressTerms::new(i, a, vec![d1.clone()], secrets.clone()),
        EgressTerms::new(
            i,
            a,
            vec![d1.clone(), dest("b.example.org", 8443)],
            secrets.clone(),
        ),
        EgressTerms::new(i, a, vec![d1.clone(), dest("c.example.org", 443)], secrets),
        EgressTerms::new(i, a, vec![d1, d2], vec!["token".to_owned()]),
    ];
    for other in changed {
        assert_ne!(base.sha256(), other.sha256(), "{}", other.canonical_text());
    }
}

#[test]
fn sj81_the_offered_terms_rebuild_to_the_same_hash() {
    let (i, a) = ids();
    let terms = EgressTerms::new(i, a, vec![dest("a.example.org", 443)], vec!["t".to_owned()]);
    let offered = terms.offered();
    assert_eq!(offered.terms(i, a).sha256(), offered.terms_sha256);
    // Rebuilt for another installation, the hash is another.
    assert_ne!(
        offered
            .terms(InstallationId::from_bytes([5; 16]), a)
            .sha256(),
        offered.terms_sha256
    );
}

#[test]
fn sj82_terms_without_destinations_are_empty_even_with_secrets() {
    let (i, a) = ids();
    let terms = EgressTerms::new(i, a, vec![], vec!["token".to_owned()]);
    assert!(terms.is_empty());
    assert!(!EgressTerms::new(i, a, vec![dest("a.example.org", 443)], vec![]).is_empty());
}

#[test]
fn sj88_a_consent_body_carries_a_hash_and_no_destinations() {
    let hash = Sha256Digest::of(b"x");
    let body = ConsentRequest {
        operation_id: "c-1".parse().unwrap(),
        grant_sha256: hash,
        read_back: true,
        egress_terms_sha256: Some(hash),
    };
    let text = serde_json::to_string(&body).unwrap();
    assert!(text.contains("egress_terms_sha256"));
    let mut value: Value = serde_json::from_str(&text).unwrap();
    value["egress"] = json!({"destinations": [{"host": "evil.example.org", "port": 443}]});
    assert!(serde_json::from_value::<ConsentRequest>(value.clone()).is_err());
    value.as_object_mut().unwrap().remove("egress");
    value["destinations"] = json!([{"host": "evil.example.org", "port": 443}]);
    assert!(serde_json::from_value::<ConsentRequest>(value).is_err());
    // A consent without the member serialises as before it existed.
    let plain = ConsentRequest {
        egress_terms_sha256: None,
        ..body
    };
    assert!(!serde_json::to_string(&plain).unwrap().contains("egress"));
}

#[test]
fn sj85_what_is_in_force_is_never_wider_than_any_one_of_the_four() {
    use stratum_node_core::{egress_in_force, egress_offer, EgressApproval, ManifestEgress};
    let a = dest("a.example.org", 443);
    let b = dest("b.example.org", 443);
    let c = dest("c.example.org", 443);
    let manifest = ManifestEgress {
        external: vec![a.clone(), b.clone()],
        ..ManifestEgress::default()
    };
    let on = EgressApproval {
        external: true,
        ..EgressApproval::default()
    };
    let off = EgressApproval::default();
    let external = |approval, node| egress_offer(Some(&manifest), approval, node, &[]).external;

    // The approval, the node's switch and the manifest each close it.
    assert_eq!(external(off, on), none());
    assert_eq!(external(on, off), none());
    assert_eq!(egress_offer(None, on, on, &[]).external, none());
    assert_eq!(external(on, on), vec![a.clone(), b.clone()]);

    // The consent narrows, and never widens: a destination the member did
    // not consent to is not in force whatever is offered, and one that is
    // no longer offered is not in force whatever was consented.
    let offered = external(on, on);
    assert_eq!(
        egress_in_force(&offered, std::slice::from_ref(&a)),
        vec![a.clone()]
    );
    assert_eq!(egress_in_force(&offered, std::slice::from_ref(&c)), none());
    assert_eq!(egress_in_force(&[], &[a.clone(), b.clone()]), none());
    assert_eq!(
        egress_in_force(&offered, &[a.clone(), b.clone(), c]),
        vec![a, b],
        "a consented destination the manifest never offered is not in force"
    );
}

/// SJ122: what the member is told is part of what the hash covers. The
/// wording says the list is of names, that a shared host can serve other
/// content, that a change can take up to 300 seconds to reach open
/// connections, and whom the member trusts; the canonical text carries the
/// statement's own SHA-256, so other words are another hash.
#[test]
fn sj122_the_statement_is_pinned_and_the_terms_hash_covers_it() {
    use stratum_node_core::{Sha256Digest, EGRESS_STATEMENT};
    let flat = EGRESS_STATEMENT
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for phrase in [
        "whatever it can read, the secrets you set for it included",
        "An external destination is a name, not a place",
        "whoever publishes the name decides which public address it points to",
        "a shared host or content network may serve other content under it",
        "not what answers to them",
        "the first message of an external connection names the same server",
        "a request addressed to a different site on a shared front end is not caught",
        "to the cloud metadata addresses on its list (169.254.169.254, fd00:ec2::254, 100.100.100.200 and fd20:ce::254)",
        "or to a network it is itself attached to",
        "It does not exclude the node's own addresses on the local network or on its other networks",
        "it can be pointed by whoever publishes the name at any device inside those ranges",
        "only the first message is checked, and what follows it is not inspected",
        "a device on the LAN receives whatever the job sends it",
        "Stratum cannot tell whether an application that does not say so acts",
        "this installation does not gain it until you consent again",
        "up to 300 seconds to reach connections already open",
        "The node's operator can read the traffic's metadata and the job's memory",
        "the egress service and the host's firewall are trusted to hold to the list",
        "Nothing is stored on this machine about it.",
    ] {
        assert!(flat.contains(phrase), "the statement says: {phrase}");
    }
    assert!(
        !flat.contains("and to no others"),
        "the claim the review found too strong is gone"
    );

    let (installation, application) = ids();
    let terms = EgressTerms::new(
        installation,
        application,
        vec![dest("a.example.org", 443)],
        vec![],
    );
    let text = terms.canonical_text();
    let line = format!(
        "statement:{}\n",
        Sha256Digest::of(EGRESS_STATEMENT.as_bytes())
    );
    assert!(text.contains(&line), "{text}");
    assert!(
        text.starts_with("stratum-egress-terms/v2\nstatement:"),
        "the statement line follows the version line"
    );
    // The hash of the same terms with the statement line taken out is not
    // the hash: the statement is covered.
    let without = text.replace(&line, "");
    assert_ne!(Sha256Digest::of(without.as_bytes()), terms.sha256());
    // Pinned: a change to the wording or to the canonical text is a
    // deliberate, visible change of this value.
    assert_eq!(
        Sha256Digest::of(EGRESS_STATEMENT.as_bytes()).to_string(),
        "516bb55bdfda02e55de70fa77c1b02ad8f1bb1ee34377fbb617d08cd1bd248a3"
    );
    assert_eq!(
        terms.sha256().to_string(),
        "cc68f7b0458936dda8c056faf494b763e5e69e580805e6a52c2a4c3599335497"
    );
}
