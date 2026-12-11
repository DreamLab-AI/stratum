//! Step 4f slice 4, the node-core cases: SJ127 to SJ133 (the LAN class in
//! the manifest, the actuation declaration, the offer, and the terms).

#![allow(
    clippy::assert_is_empty,
    clippy::fn_params_excessive_bools,
    clippy::redundant_clone,
    reason = "a test file: an empty offer is the assertion, one helper names the three classes, and clones keep the cases independent"
)]

use serde_json::{json, Value};
use stratum_node_core::{
    egress_offer, egress_widens, is_valid_lan_host, ApplicationId, Cidr, EgressApproval,
    EgressDestination, EgressTerms, InstallationId, JobCeilings, LanDestination, ManifestEgress,
    ManifestRule, Sha256Digest, ValidManifest, EGRESS_STATEMENT, MAX_LAN_DESTINATIONS,
};

fn base() -> Value {
    json!({
        "name": "heating",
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

fn with(egress: &Value, schedule: Option<&Value>) -> Value {
    let mut m = base();
    m["egress"] = egress.clone();
    if let Some(schedule) = schedule {
        m["schedule"] = schedule.clone();
    }
    m
}

fn refused(manifest: &Value) -> (ManifestRule, String) {
    let err = ValidManifest::from_value(manifest, &JobCeilings::DEFAULT).expect_err("refused");
    (err.rule(), err.field().to_owned())
}

fn lan(host: &str, port: u16) -> LanDestination {
    LanDestination::new(host, port).expect("a LAN destination")
}

fn ext(host: &str, port: u16) -> EgressDestination {
    EgressDestination::new(host, port).expect("an external destination")
}

fn ids() -> (InstallationId, ApplicationId) {
    (
        InstallationId::from_bytes([1; 16]),
        ApplicationId::from_bytes([2; 16]),
    )
}

/// SJ127: a manifest may declare `egress.lan`: up to eight entries, each a
/// DNS name or an IP literal in private space written in its canonical
/// text. Everything that could name an address no class may reach, or
/// carries another address inside it, or reads as a different address in
/// another parser, is refused with the rule `egress` and the member.
#[test]
fn sj127_a_manifest_may_declare_lan_destinations_by_name_or_canonical_literal() {
    let egress = json!({
        "lan": [
            {"host": "192.168.10.7", "port": 8080},
            {"host": "fd12:3456::7", "port": 443},
            {"host": "nas.home.example", "port": 445}
        ]
    });
    let valid =
        ValidManifest::from_value(&with(&egress, None), &JobCeilings::DEFAULT).expect("valid");
    let declared = valid.manifest().egress.as_ref().expect("declared");
    assert_eq!(declared.lan.len(), 3);
    assert!(declared.external.is_empty());
    let back =
        ValidManifest::parse(valid.to_json().as_bytes(), &JobCeilings::DEFAULT).expect("parses");
    assert_eq!(back.manifest(), valid.manifest(), "round trip");

    for bad in [
        "127.0.0.1",
        "127.1",
        "0.0.0.0",
        "169.254.169.254",
        "fd00:ec2::254",
        "224.0.0.251",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "ff02::1",
        "8.8.8.8",
        "2606:4700::1111",
        "::ffff:192.168.10.7",
        "::192.168.10.7",
        "64:ff9b::c0a8:a07",
        "2002:c0a8:a07::",
        "192.168.010.007",
        "0xc0.0xa8.0xa.0x7",
        "3232238087",
        "192.168.10.7%eth0",
        "fd12:3456::7%eth0",
        "[fd12:3456::7]",
        "FD12:3456::7",
        "fd12:3456:0:0:0:0:0:7",
        "*.home.example",
        "nas",
        "NAS.home.example",
        "",
    ] {
        let one = with(&json!({"lan": [{"host": bad, "port": 80}]}), None);
        assert_eq!(
            refused(&one),
            (ManifestRule::Egress, "egress.lan[0].host".to_owned()),
            "{bad:?}"
        );
        assert!(!is_valid_lan_host(bad), "{bad:?}");
    }
    let port0 = with(&json!({"lan": [{"host": "192.168.10.7", "port": 0}]}), None);
    assert_eq!(
        refused(&port0),
        (ManifestRule::Egress, "egress.lan[0].port".to_owned())
    );
}

/// SJ128: at most eight of each class, at least one in all, no repeat, no
/// host in both classes, no other member of a destination.
#[test]
fn sj128_the_lists_are_bounded_disjoint_and_not_both_empty() {
    let nine: Vec<Value> = (0..=MAX_LAN_DESTINATIONS)
        .map(|i| json!({"host": format!("192.168.10.{}", i + 1), "port": 80}))
        .collect();
    assert_eq!(
        refused(&with(&json!({ "lan": nine }), None)),
        (ManifestRule::Egress, "egress.lan".to_owned())
    );
    let twice = json!({"lan": [
        {"host": "192.168.10.7", "port": 80},
        {"host": "192.168.10.7", "port": 80}
    ]});
    assert_eq!(
        refused(&with(&twice, None)),
        (ManifestRule::Egress, "egress.lan[1]".to_owned())
    );
    // The same host in both classes, whatever the ports.
    let both = json!({
        "external": [{"host": "api.home.example", "port": 443}],
        "lan": [{"host": "api.home.example", "port": 8443}]
    });
    assert_eq!(
        refused(&with(&both, None)),
        (ManifestRule::Egress, "egress.lan".to_owned())
    );
    // Neither list.
    assert_eq!(
        refused(&with(&json!({"max_bytes": 5}), None)),
        (ManifestRule::Egress, "egress".to_owned())
    );
    assert_eq!(
        refused(&with(&json!({"external": [], "lan": []}), None)).0,
        ManifestRule::Egress
    );
    // Both classes together are fine.
    let ok = json!({
        "external": [{"host": "api.example.org", "port": 443}],
        "lan": [{"host": "192.168.10.7", "port": 8080}]
    });
    assert!(ValidManifest::from_value(&with(&ok, None), &JobCeilings::DEFAULT).is_ok());
    let extra = json!({"lan": [{"host": "192.168.10.7", "port": 8080, "path": "/"}]});
    assert_eq!(refused(&with(&extra, None)).0, ManifestRule::UnknownMember);
    // A manifest with neither class serialises exactly as before slice 4.
    let plain = ValidManifest::from_value(
        &with(
            &json!({"external": [{"host": "api.example.org", "port": 443}]}),
            None,
        ),
        &JobCeilings::DEFAULT,
    )
    .expect("valid");
    let text = plain.to_json();
    assert!(
        !text.contains("lan") && !text.contains("actuates"),
        "{text}"
    );
}

/// SJ129: `egress.actuates` is the author's declaration that the job acts
/// on something outside the node. It needs at least one destination and
/// `schedule.missed` of `"skip"`, so that a late run never acts.
#[test]
fn sj129_an_actuating_manifest_must_say_skip_and_name_a_destination() {
    let heating = json!({
        "lan": [{"host": "192.168.10.7", "port": 8080}],
        "actuates": true
    });
    let skip = json!({"missed": "skip"});
    let valid = ValidManifest::from_value(&with(&heating, Some(&skip)), &JobCeilings::DEFAULT)
        .expect("valid");
    assert!(valid.manifest().egress.as_ref().expect("egress").actuates);
    let back =
        ValidManifest::parse(valid.to_json().as_bytes(), &JobCeilings::DEFAULT).expect("parses");
    assert_eq!(back.manifest(), valid.manifest());

    // Without the skip policy, with a schedule that does not say it, with
    // no schedule at all.
    for schedule in [
        None,
        Some(json!({})),
        Some(json!({"min_interval_secs": 600})),
    ] {
        assert_eq!(
            refused(&with(&heating, schedule.as_ref())),
            (ManifestRule::Egress, "egress.actuates".to_owned()),
            "{schedule:?}"
        );
    }
    // Not a boolean.
    assert_eq!(
        refused(&with(
            &json!({"lan": [{"host": "192.168.10.7", "port": 8080}], "actuates": "yes"}),
            Some(&skip)
        ))
        .0,
        ManifestRule::WrongType
    );
    // `false` is the same as absent and is not written back.
    let quiet = json!({"lan": [{"host": "192.168.10.7", "port": 8080}], "actuates": false});
    let valid =
        ValidManifest::from_value(&with(&quiet, None), &JobCeilings::DEFAULT).expect("valid");
    assert!(!valid.to_json().contains("actuates"));
}

fn approval(external: bool, lan: bool, actuation: bool) -> EgressApproval {
    EgressApproval {
        external,
        lan,
        actuation,
    }
}

/// SJ130: what is offered is the manifest's list for each class that is
/// approved **and** switched on; an IP literal outside the node's ranges is
/// never offered; a name needs at least one range; an actuating manifest is
/// offered nothing without its own approval and switch; and `actuates` is
/// offered only with a destination to act on.
#[test]
fn sj130_the_offer_is_the_intersection_class_by_class() {
    let manifest = ManifestEgress {
        external: vec![ext("api.example.org", 443)],
        lan: vec![
            lan("192.168.10.7", 8080),
            lan("192.168.99.7", 8080),
            lan("nas.home.example", 445),
        ],
        ..ManifestEgress::default()
    };
    let ranges = [Cidr::parse("192.168.10.0/24").unwrap()];
    let all = approval(true, true, false);
    let offer =
        |approved, node, ranges: &[Cidr]| egress_offer(Some(&manifest), approved, node, ranges);

    let full = offer(all, all, &ranges);
    assert_eq!(full.external, vec![ext("api.example.org", 443)]);
    assert_eq!(
        full.lan,
        vec![lan("192.168.10.7", 8080), lan("nas.home.example", 445)],
        "the literal outside the range is not offered; the name is"
    );
    // Each of the approval, the switch and the manifest closes its class.
    assert!(offer(approval(true, false, false), all, &ranges)
        .lan
        .is_empty());
    assert!(offer(all, approval(true, false, false), &ranges)
        .lan
        .is_empty());
    assert!(offer(approval(false, true, false), all, &ranges)
        .external
        .is_empty());
    assert!(offer(all, approval(false, true, false), &ranges)
        .external
        .is_empty());
    assert!(egress_offer(None, all, all, &ranges).is_empty());
    // No range at all: no name, no literal.
    assert!(offer(all, all, &[]).lan.is_empty());
    // A hand-built range that is not private, or reaches the metadata
    // address, never offers a literal.
    let metadata = ManifestEgress {
        lan: vec![lan("192.168.10.7", 80)],
        ..ManifestEgress::default()
    };
    let wide = [Cidr::parse("0.0.0.0/0").unwrap()];
    assert!(egress_offer(Some(&metadata), all, all, &wide)
        .lan
        .is_empty());

    // The edges of the range are not hosts.
    let edges = ManifestEgress {
        lan: vec![
            lan("192.168.10.0", 80),
            lan("192.168.10.255", 80),
            lan("192.168.10.1", 80),
        ],
        ..ManifestEgress::default()
    };
    assert_eq!(
        egress_offer(Some(&edges), all, all, &ranges).lan,
        vec![lan("192.168.10.1", 80)]
    );

    // Actuation is a gate of its own.
    let acts = ManifestEgress {
        actuates: true,
        ..manifest.clone()
    };
    for (approved, node) in [
        (all, all),
        (approval(true, true, true), all),
        (all, approval(true, true, true)),
    ] {
        assert!(egress_offer(Some(&acts), approved, node, &ranges).is_empty());
    }
    let go = approval(true, true, true);
    let offered = egress_offer(Some(&acts), go, go, &ranges);
    assert!(offered.actuates && !offered.is_empty());
    // A manifest that does not actuate is not made to by an approval.
    assert!(!egress_offer(Some(&manifest), go, go, &ranges).actuates);
    // Nothing to act on: no actuation.
    let nothing = ManifestEgress {
        lan: vec![lan("192.168.99.7", 80)],
        actuates: true,
        ..ManifestEgress::default()
    };
    assert!(!egress_offer(Some(&nothing), go, go, &ranges).actuates);
}

/// SJ131: re-consent is needed exactly when the node offers a destination
/// of either class, or the actuation declaration, that the consent does not
/// hold; a narrower offer does not need it.
#[test]
fn sj131_a_widening_is_seen_and_a_narrowing_is_not() {
    use stratum_node_core::{EgressConsented, EgressOffered};
    let a = ext("a.example.org", 443);
    let b = ext("b.example.org", 443);
    let l = lan("192.168.10.7", 80);
    let offered = EgressOffered {
        external: vec![a.clone(), b.clone()],
        lan: vec![l.clone()],
        actuates: true,
    };
    let (ab, only_a, only_l) = ([a.clone(), b.clone()], [a.clone()], [l.clone()]);
    let more = [a, b, ext("c.example.org", 443)];
    let consented = |external, lan, actuates| EgressConsented {
        external,
        lan,
        actuates,
    };
    assert!(egress_widens(&offered, &consented(&only_a, &only_l, true)));
    assert!(egress_widens(&offered, &consented(&ab, &[], true)));
    assert!(egress_widens(&offered, &consented(&ab, &only_l, false)));
    assert!(!egress_widens(&offered, &consented(&ab, &only_l, true)));
    assert!(!egress_widens(&offered, &consented(&more, &only_l, true)));
    assert!(!egress_widens(
        &EgressOffered::default(),
        &consented(&only_a, &[], true)
    ));
}

/// SJ132: the terms are version 2: the LAN class and the actuation
/// declaration are in the canonical text and the hash, the statement is in
/// it by its own hash, and the version line says `v2` so that a consent
/// given to version 1 never matches.
#[test]
fn sj132_the_terms_cover_the_lan_class_and_the_actuation_declaration() {
    let (i, a) = ids();
    let one = EgressTerms::new(
        i,
        a,
        vec![ext("api.example.org", 443)],
        vec!["token".to_owned()],
    );
    let two = one.clone().with_lan(vec![
        lan("nas.home.example", 445),
        lan("192.168.10.7", 8080),
    ]);
    assert_eq!(
        two.canonical_text(),
        format!(
            "stratum-egress-terms/v2\nstatement:{}\ninstallation:{i}\napplication:{a}\nexternal:api.example.org:443\nlan:192.168.10.7:8080\nlan:nas.home.example:445\nsecret:token\n",
            Sha256Digest::of(EGRESS_STATEMENT.as_bytes())
        )
    );
    let acts = two.clone().with_actuation();
    assert!(acts.canonical_text().contains("\nactuates:true\n"));
    assert!(!two.canonical_text().contains("actuates"));
    let hashes = [one.sha256(), two.sha256(), acts.sha256()];
    assert_ne!(hashes[0], hashes[1]);
    assert_ne!(hashes[1], hashes[2]);
    // Order does not matter; a LAN destination is not an external one.
    let reordered = EgressTerms::new(
        i,
        a,
        vec![ext("api.example.org", 443)],
        vec!["token".to_owned()],
    )
    .with_lan(vec![
        lan("192.168.10.7", 8080),
        lan("nas.home.example", 445),
    ]);
    assert_eq!(reordered.sha256(), two.sha256());
    let moved = EgressTerms::new(i, a, vec![], vec!["token".to_owned()]).with_lan(vec![
        lan("nas.home.example", 445),
        lan("192.168.10.7", 8080),
        lan("api.example.org", 443),
    ]);
    assert_ne!(moved.sha256(), two.sha256());
    assert!(!two.is_empty());
    assert!(!EgressTerms::new(i, a, vec![], vec![])
        .with_lan(vec![lan("192.168.10.7", 80)])
        .is_empty());
    // What the node offers rebuilds the same terms on the client.
    let offered = acts.offered();
    assert_eq!(offered.terms(i, a).sha256(), acts.sha256());
    assert_eq!(offered.terms(i, a).sha256(), offered.terms_sha256);
    // The text the member is shown is the version-2 statement, and it is
    // not the version-1 one the old hash covered.
    assert_ne!(
        Sha256Digest::of(EGRESS_STATEMENT.as_bytes()).to_string(),
        "ae4ac6b8152ed1c974183c79e9d4a52a5a258f63076e2792a5b3254ac18a6d65"
    );
}

/// SJ133: the approval's wire form: `lan` and `actuation` are optional and
/// default off, so a client that sends only `external` leaves them off; an
/// unknown member is refused.
#[test]
fn sj133_the_approval_body_takes_lan_and_actuation_and_defaults_them_off() {
    use stratum_node_core::ApplicationEgressRequest;
    let node = "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    let old: ApplicationEgressRequest =
        serde_json::from_value(json!({"node": node, "operation_id": "e-1", "external": true}))
            .expect("the slice-3 body");
    assert!(old.external && !old.lan && !old.actuation);
    let all: ApplicationEgressRequest = serde_json::from_value(
        json!({"node": node, "operation_id": "e-2", "external": false, "lan": true, "actuation": true}),
    )
    .expect("the slice-4 body");
    assert!(!all.external && all.lan && all.actuation);
    assert!(serde_json::from_value::<ApplicationEgressRequest>(
        json!({"node": node, "operation_id": "e-3", "external": true, "wan": true})
    )
    .is_err());
}
