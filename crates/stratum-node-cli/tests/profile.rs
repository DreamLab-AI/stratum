//! Step 3a for the client's tenant commands: the profile document written
//! by `join` and `profile init`, read by `profile show`, and the gate's new
//! refusals (`suspended`, 507 over quota) on `pod`, `export` and `join`
//! (E3a.11, E3a.15, E3a.3 and E3a.21 from the client's side).
//!
//! The card and ACL are compared as parsed JSON against a hand-written
//! document, not against the text the client was built from.

mod gate_support;
mod support;

use gate_support::{etag, GateRequest, StandInGate, ORIGIN};
use serde_json::{json, Value};
use stratum_node_cli::exit;
use stratum_node_core::{profile_card, DidNostr, MemberState};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX};

/// The tenant: the fixture's key.
fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

fn card_path(owner: &DidNostr) -> String {
    format!("/pods/{}/profile/card.jsonld", owner.to_hex())
}

fn acl_path(owner: &DidNostr) -> String {
    format!("{}.acl", card_path(owner))
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

fn join(fx: &Fixture, gate: &StandInGate) -> Run {
    let invitation = gate.invite(tenant()).to_hex();
    let node = node().to_string();
    run(
        fx,
        gate,
        &[
            "join",
            "--invitation",
            &invitation,
            "--node",
            &node,
            "--yes",
        ],
    )
}

/// Parses a stored document as JSON.
fn parsed(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("valid JSON")
}

/// The card, written out by hand.
fn expected_card(owner: &DidNostr) -> Value {
    json!({
        "@context": {
            "foaf": "http://xmlns.com/foaf/0.1/",
            "owl": "http://www.w3.org/2002/07/owl#"
        },
        "@id": "#me",
        "@type": "foaf:Person",
        "owl:sameAs": {"@id": format!("did:nostr:{}", owner.to_hex())}
    })
}

/// The ACL, written out by hand: the owner with read, write and control,
/// everyone with read, both on the card itself, no default.
fn expected_acl(owner: &DidNostr) -> Value {
    let card = card_path(owner);
    json!({
        "@context": {
            "acl": "http://www.w3.org/ns/auth/acl#",
            "foaf": "http://xmlns.com/foaf/0.1/"
        },
        "@graph": [
            {
                "@id": "#owner",
                "@type": "acl:Authorization",
                "acl:agent": {"@id": format!("did:nostr:{}", owner.to_hex())},
                "acl:accessTo": {"@id": card},
                "acl:mode": [{"@id": "acl:Read"}, {"@id": "acl:Write"}, {"@id": "acl:Control"}]
            },
            {
                "@id": "#public",
                "@type": "acl:Authorization",
                "acl:agentClass": {"@id": "foaf:Agent"},
                "acl:accessTo": {"@id": card},
                "acl:mode": [{"@id": "acl:Read"}]
            }
        ]
    })
}

/// A card in the customised shape that names `owner`, with an extra name.
fn custom_card(owner: &DidNostr) -> String {
    format!(
        r##"{{
  "@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
  "@id": "#me",
  "@type": "foaf:Person",
  "foaf:name": "Ada",
  "owl:sameAs": {{"@id": "{owner}"}}
}}
"##
    )
}

/// The `PUT`s of the card and its ACL among `requests`.
fn profile_puts<'a>(requests: &'a [GateRequest], owner: &DidNostr) -> Vec<&'a GateRequest> {
    requests
        .iter()
        .filter(|r| {
            r.method == "PUT" && (r.path() == card_path(owner) || r.path() == acl_path(owner))
        })
        .collect()
}

fn stored(gate: &StandInGate, path: &str) -> Option<(String, Vec<u8>)> {
    gate.with(|st| {
        st.pods
            .get(path)
            .map(|s| (s.content_type.clone(), s.bytes.clone()))
    })
}

#[test]
fn e3a_11_join_writes_the_card_then_its_acl_while_provisioned_before_confirming() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let run = join(&fx, &gate);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
    assert!(
        run.stdout
            .contains(&format!("profile: {ORIGIN}{}", card_path(&tenant()))),
        "{}",
        run.stdout
    );

    let requests = gate.take();
    let lines: Vec<String> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect();
    let probe_delete = lines
        .iter()
        .position(|l| l.starts_with("DELETE ") && l.contains("stratum-join-probe-"))
        .expect("probe deleted");
    let card = card_path(&tenant());
    let acl = acl_path(&tenant());
    assert_eq!(
        lines[probe_delete + 1..],
        [
            format!("GET {card}"),
            format!("PUT {card}"),
            format!("GET {acl}"),
            format!("PUT {acl}"),
            "POST /api/v1/admission/confirm".to_owned(),
        ],
        "after the probe, before confirming: {lines:?}"
    );
    let card_put = &requests[probe_delete + 2];
    let acl_put = &requests[probe_delete + 4];
    for put in [card_put, acl_put] {
        assert_eq!(put.signer, Some(tenant()), "signed by the owner");
        assert_eq!(put.header("if-none-match"), Some("*"), "create only");
        assert_eq!(put.header("content-type"), Some("application/ld+json"));
    }
    assert_eq!(parsed(&card_put.body), expected_card(&tenant()));
    assert_eq!(parsed(&acl_put.body), expected_acl(&tenant()));
    assert!(
        !String::from_utf8_lossy(&acl_put.body).contains("acl:default"),
        "no acl:default"
    );
}

#[test]
fn e3a_11_an_interrupted_join_resumed_neither_fails_nor_writes_twice() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let acl = acl_path(&tenant());
    // The ACL is written but its answer is lost: the first run fails.
    gate.drop_once("PUT", &acl);
    let first = join(&fx, &gate);
    assert_eq!(first.code, i32::from(exit::UNREACHABLE), "{}", first.stderr);
    let state = gate.with(|st| st.members.get(&tenant()).map(|m| m.state));
    assert_eq!(state, Some(MemberState::Provisioned), "not confirmed");

    let second = join(&fx, &gate);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    assert!(
        second.stderr.contains("already there and names you"),
        "{}",
        second.stderr
    );
    let requests = gate.take();
    assert_eq!(
        profile_puts(&requests, &tenant()).len(),
        2,
        "one card and one ACL across both runs"
    );

    // Interrupted between the card and the ACL: the rerun writes only the
    // ACL.
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.fail_once(
        "PUT",
        &acl,
        503,
        r#"{"error":{"code":"gate_unavailable","message":"paused"}}"#,
    );
    let first = join(&fx, &gate);
    assert_eq!(
        first.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "{}",
        first.stderr
    );
    gate.take();
    let second = join(&fx, &gate);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    let requests = gate.take();
    let puts = profile_puts(&requests, &tenant());
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].path(), acl);
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

#[test]
fn e3a_11_a_customised_card_that_names_the_owner_is_kept() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let card = card_path(&tenant());
    let custom = custom_card(&tenant());
    gate.add_member(tenant(), MemberState::Active);
    gate.put(&card, "application/ld+json", custom.as_bytes());

    let run = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("card: kept, acl: written"),
        "{}",
        run.stdout
    );
    assert_eq!(
        stored(&gate, &card).map(|(_, b)| b),
        Some(custom.into_bytes()),
        "the card is unchanged"
    );
    let requests = gate.take();
    let puts = profile_puts(&requests, &tenant());
    assert_eq!(puts.len(), 1, "only the missing ACL");
    assert_eq!(puts[0].path(), acl_path(&tenant()));
    assert_eq!(parsed(&puts[0].body), expected_acl(&tenant()));
    assert_eq!(puts[0].header("content-type"), Some("application/ld+json"));
}

#[test]
fn e3a_11_profile_init_writes_both_and_a_repeat_changes_nothing() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let first = run(&fx, &gate, &["--json", "profile", "init"]);
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    let report = first.json();
    assert_eq!(report["card"]["outcome"], "written");
    assert_eq!(report["acl"]["outcome"], "written");
    assert_eq!(report["acl"]["standard"], true);
    let (content_type, card) = stored(&gate, &card_path(&tenant())).expect("card");
    assert_eq!(content_type, "application/ld+json");
    assert_eq!(parsed(&card), expected_card(&tenant()));
    assert_eq!(
        String::from_utf8(card).expect("utf-8"),
        profile_card(&tenant())
    );
    assert_eq!(report["legacy_card"], false);
    gate.take();

    for _ in 0..2 {
        let again = run(&fx, &gate, &["profile", "init"]);
        assert_eq!(again.code, 0, "stderr: {}", again.stderr);
        assert!(
            again.stdout.contains("card: kept, acl: kept"),
            "{}",
            again.stdout
        );
        let requests = gate.take();
        assert!(
            requests.iter().all(|r| r.method == "GET"),
            "a repeat only reads: {:?}",
            requests.iter().map(|r| &r.target).collect::<Vec<_>>()
        );
    }
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

#[test]
fn e3a_11_an_existing_acl_is_never_changed() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let private = format!(
        r##"{{"@context": {{"acl": "http://www.w3.org/ns/auth/acl#"}}, "@graph": [{{"@id": "#owner", "@type": "acl:Authorization", "acl:agent": {{"@id": "{}"}}, "acl:accessTo": {{"@id": "card.jsonld"}}, "acl:mode": [{{"@id": "acl:Read"}}, {{"@id": "acl:Write"}}, {{"@id": "acl:Control"}}]}}]}}"##,
        tenant()
    );
    gate.put(
        &acl_path(&tenant()),
        "application/ld+json",
        private.as_bytes(),
    );
    let run = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("card: written, acl: kept"),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains("not the standard one"),
        "{}",
        run.stderr
    );
    assert_eq!(
        stored(&gate, &acl_path(&tenant())).map(|(_, b)| b),
        Some(private.into_bytes())
    );
}

#[test]
fn e3a_11_a_card_that_does_not_name_the_owner_is_reported_and_left() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let card = card_path(&tenant());
    let other = key(OTHER_SECRET_HEX).public();
    let foreign = custom_card(&other);
    gate.put(&card, "application/ld+json", foreign.as_bytes());

    // join reports it, writes no ACL, and still activates the member.
    let joined = join(&fx, &gate);
    assert_eq!(joined.code, 0, "stderr: {}", joined.stderr);
    assert!(
        joined.stderr.contains("does not name") && joined.stderr.contains("--replace"),
        "{}",
        joined.stderr
    );
    let requests = gate.take();
    assert!(profile_puts(&requests, &tenant()).is_empty());
    assert!(
        !requests.iter().any(|r| r.path() == acl_path(&tenant())),
        "the ACL is not even read"
    );
    assert_eq!(
        gate.with(|st| st.members.get(&tenant()).map(|m| m.state)),
        Some(MemberState::Active)
    );

    // profile init: the conflict, nothing changed.
    let init = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(init.code, i32::from(exit::REFUSED), "{}", init.stderr);
    assert!(init.stderr.contains("--replace"), "{}", init.stderr);
    assert!(profile_puts(&gate.take(), &tenant()).is_empty());
    assert_eq!(
        stored(&gate, &card).map(|(_, b)| b),
        Some(foreign.clone().into_bytes())
    );

    // --replace: conditional on the version read, then the missing ACL.
    let replaced = run(&fx, &gate, &["profile", "init", "--replace"]);
    assert_eq!(replaced.code, 0, "stderr: {}", replaced.stderr);
    assert!(
        replaced.stdout.contains("card: replaced, acl: written"),
        "{}",
        replaced.stdout
    );
    let requests = gate.take();
    let puts = profile_puts(&requests, &tenant());
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].path(), card);
    assert_eq!(
        puts[0].header("if-match"),
        Some(etag(foreign.as_bytes()).as_str())
    );
    assert_eq!(parsed(&puts[0].body), expected_card(&tenant()));
    assert_eq!(puts[1].header("if-none-match"), Some("*"));
}

#[test]
fn e3a_11_a_card_the_gate_would_not_serve_is_a_conflict() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let card = card_path(&tenant());
    let own = custom_card(&tenant());
    gate.put(&card, "text/turtle", own.as_bytes());
    let init = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(init.code, i32::from(exit::REFUSED), "{}", init.stderr);
    assert!(
        init.stderr.contains("never served publicly"),
        "{}",
        init.stderr
    );

    let big = format!("{own}{}", " ".repeat(70_000));
    gate.put(&card, "application/ld+json", big.as_bytes());
    let init = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(init.code, i32::from(exit::REFUSED), "{}", init.stderr);
    assert!(
        init.stderr.contains("over the 65536 bytes"),
        "{}",
        init.stderr
    );
}

#[test]
fn e3a_11_a_replacement_lost_to_a_concurrent_change_writes_nothing() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let card = card_path(&tenant());
    gate.put(&card, "application/ld+json", b"{}");
    // Another writer replaces the card between the client's read and its
    // conditional PUT, so the PUT finds another version.
    let competing = custom_card(&tenant()).replace("Ada", "written meanwhile");
    gate.lose_race_once(&card, "application/ld+json", competing.as_bytes());
    let run = run(&fx, &gate, &["profile", "init", "--replace"]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(run.stderr.contains("changed while"), "{}", run.stderr);
    assert_eq!(
        stored(&gate, &card),
        Some(("application/ld+json".to_owned(), competing.into_bytes())),
        "the competing card survives"
    );
    assert_eq!(
        profile_puts(&gate.take(), &tenant()).len(),
        1,
        "one conditional PUT, no second attempt"
    );
    assert!(stored(&gate, &acl_path(&tenant())).is_none(), "no ACL");
}

#[test]
fn e3a_11_profile_show_reads_without_a_signature() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    assert_eq!(run(&fx, &gate, &["profile", "init"]).code, 0);
    gate.take();
    let did = tenant().to_string();

    // With the key file configured, it is still not read or used.
    let shown = run(&fx, &gate, &["profile", "show", &did]);
    assert_eq!(shown.code, 0, "stderr: {}", shown.stderr);
    assert!(shown.stdout.contains("owl:sameAs"), "{}", shown.stdout);
    assert!(
        shown.stdout.contains("names owner: yes"),
        "{}",
        shown.stdout
    );
    assert!(shown.stdout.contains(&did), "{}", shown.stdout);
    let requests = gate.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].target,
        card_path(&tenant()),
        "exact path, no query"
    );
    assert!(requests[0].authorization.is_none(), "unsigned");
    assert_eq!(requests[0].header("accept"), Some("application/ld+json"));

    // Without any key file.
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut no_key = std::process::Command::new(env!("CARGO_BIN_EXE_stratum"));
    no_key
        .args(["--json", "profile", "show", &did])
        .env_clear()
        .envs(pairs.iter().copied());
    let output = no_key.output().expect("run");
    assert_eq!(output.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(report["did"], did);
    assert_eq!(report["content_type"], "application/ld+json");
    assert_eq!(report["names_owner"], true);
    assert_eq!(
        parsed(report["profile"].as_str().expect("text").as_bytes()),
        expected_card(&tenant())
    );
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

#[test]
fn e3a_15_profile_show_404_is_no_public_profile_and_suspension_keeps_it() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let stranger = key(OTHER_SECRET_HEX).public().to_string();
    let missing = run(&fx, &gate, &["profile", "show", &stranger]);
    assert_eq!(
        missing.code,
        i32::from(exit::NOT_FOUND),
        "{}",
        missing.stderr
    );
    assert!(
        missing
            .stdout
            .contains(&format!("no public profile for {stranger}")),
        "{}",
        missing.stdout
    );
    assert!(
        missing.stderr.contains("made it private"),
        "{}",
        missing.stderr
    );
    let json = run(&fx, &gate, &["--json", "profile", "show", &stranger]);
    assert_eq!(json.code, i32::from(exit::NOT_FOUND));
    assert_eq!(json.json()["profile"], serde_json::Value::Null);

    // A suspended member's existing profile stays readable; a suspended
    // member who never wrote one has none.
    gate.add_member(tenant(), MemberState::Active);
    assert_eq!(run(&fx, &gate, &["profile", "init"]).code, 0);
    gate.with(|st| {
        if let Some(m) = st.members.get_mut(&tenant()) {
            m.state = MemberState::Suspended;
        }
    });
    let shown = run(&fx, &gate, &["profile", "show", &tenant().to_string()]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    let other = key(OTHER_SECRET_HEX).public();
    gate.add_member(other, MemberState::Suspended);
    let none = run(&fx, &gate, &["profile", "show", &other.to_string()]);
    assert_eq!(none.code, i32::from(exit::NOT_FOUND));
}

#[test]
fn e3a_11_profile_show_escapes_control_characters() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    assert_eq!(run(&fx, &gate, &["profile", "init"]).code, 0);
    gate.put(
        &card_path(&tenant()),
        "application/ld+json",
        b"{\"foaf:name\": \"\x1b[2Jowned\"}",
    );
    let shown = run(&fx, &gate, &["profile", "show", &tenant().to_string()]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    assert!(!shown.stdout.contains('\u{1b}'), "{:?}", shown.stdout);
    assert!(
        shown.stdout.contains("\\u{1b}[2Jowned"),
        "{:?}",
        shown.stdout
    );
    assert!(
        shown.stdout.contains("names owner: no"),
        "{:?}",
        shown.stdout
    );
}

#[test]
fn e3a_3_a_suspended_tenant_gets_a_clear_refusal_on_pod_and_export() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Suspended);
    let out = fx.path("pod.tar.zst");
    let out = out.to_str().expect("utf8");
    for args in [
        vec!["pod", "get", "notes.txt"],
        vec!["pod", "ls"],
        vec!["profile", "init"],
        vec!["export", "-o", out],
    ] {
        let run = run(&fx, &gate, &args);
        assert_eq!(
            run.code,
            i32::from(exit::SUSPENDED),
            "{args:?}: {}",
            run.stderr
        );
        assert!(
            run.stderr.contains("error: suspended:")
                && run
                    .stderr
                    .contains("hint: the node's administrator has suspended"),
            "{args:?}: {}",
            run.stderr
        );
    }
    assert!(
        !fx.path("pod.tar.zst").exists(),
        "no archive is left behind"
    );

    // A member reading the suspended member's pod gets the same refusal.
    let fx_other = Fixture::new();
    let reader = key(OPERATOR_SECRET_HEX).public();
    let gate = StandInGate::start(node());
    let owner = key(OTHER_SECRET_HEX).public();
    gate.add_member(reader, MemberState::Active);
    gate.add_member(owner, MemberState::Suspended);
    let path = format!("/pods/{}/shared.txt", owner.to_hex());
    let run = run(&fx_other, &gate, &["pod", "get", &path]);
    assert_eq!(run.code, i32::from(exit::SUSPENDED), "{}", run.stderr);
}

#[test]
fn e3a_3_a_suspension_during_an_export_ends_it() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    gate.put(
        &format!("/pods/{}/notes.txt", tenant().to_hex()),
        "text/plain",
        b"hello",
    );
    gate.with(|st| st.suspend_after_head = Some(tenant()));
    let run = run(
        &fx,
        &gate,
        &[
            "export",
            "-o",
            fx.path("pod.tar.zst").to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, i32::from(exit::SUSPENDED), "{}", run.stderr);
    assert!(!fx.path("pod.tar.zst").exists(), "no archive");
    assert!(
        !fx.path("pod.tar.zst.manifest.json").exists(),
        "no manifest"
    );
}

#[test]
fn e3a_3_join_by_a_suspended_member_stops_before_the_notice() {
    // The controller lets a suspended key read its own operation (contract:
    // "The key may still read `operation`"): 200 with `state: suspended`.
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Suspended);
    let run = join(&fx, &gate);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        run.stderr.contains("has suspended this membership"),
        "{}",
        run.stderr
    );
    assert!(
        !run.stderr.contains("admission notice from"),
        "{}",
        run.stderr
    );
    let requests = gate.take();
    assert!(
        !requests
            .iter()
            .any(|r| r.path() == "/api/v1/admission/redeem"),
        "nothing redeemed"
    );

    // Should the route refuse instead, with 403 `suspended`, join reports
    // that refusal rather than taking the caller for a stranger.
    gate.force(
        "GET",
        "/api/v1/admission/operation",
        403,
        r#"{"error":{"code":"suspended","message":"suspended"}}"#,
    );
    let run = join(&fx, &gate);
    assert_eq!(run.code, i32::from(exit::SUSPENDED), "{}", run.stderr);
    assert!(
        !run.stderr.contains("admission notice from"),
        "{}",
        run.stderr
    );
    assert!(
        !gate
            .take()
            .iter()
            .any(|r| r.path() == "/api/v1/admission/redeem"),
        "nothing redeemed"
    );
}

#[test]
fn e3a_21_over_quota_put_is_507_with_a_hint_and_profile_init_still_reads() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    assert_eq!(run(&fx, &gate, &["profile", "init"]).code, 0);
    gate.with(|st| {
        st.over_quota.insert(tenant());
    });
    let file = fx.path("note.txt");
    std::fs::write(&file, b"more").expect("write");
    let put = run(
        &fx,
        &gate,
        &["pod", "put", "note.txt", file.to_str().expect("utf8")],
    );
    assert_eq!(
        put.code,
        i32::from(exit::INSUFFICIENT_STORAGE),
        "{}",
        put.stderr
    );
    assert!(
        put.stderr.contains("hint:") && put.stderr.contains("storage quota"),
        "{}",
        put.stderr
    );
    // An over-quota owner whose profile is already right: nothing to write,
    // so nothing is refused.
    let again = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(again.code, 0, "{}", again.stderr);
    // Reading still works.
    let get = run(&fx, &gate, &["pod", "get", "profile/card.jsonld"]);
    assert_eq!(get.code, 0, "{}", get.stderr);
}

/// The path of the card an earlier release wrote.
fn legacy_path(owner: &DidNostr) -> String {
    format!("/pods/{}/profile/card", owner.to_hex())
}

#[test]
fn profile_init_notes_a_card_from_before_the_change_and_never_deletes_it() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let legacy = b"<#me> a <http://xmlns.com/foaf/0.1/Person> .\n";
    gate.put(&legacy_path(&tenant()), "text/turtle", legacy);

    let init = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(init.code, 0, "stderr: {}", init.stderr);
    assert!(
        init.stderr.contains("still at profile/card")
            && init.stderr.contains("stratum pod rm profile/card --yes")
            && init
                .stderr
                .contains("stratum pod rm profile/card.acl --yes"),
        "{}",
        init.stderr
    );
    let requests = gate.take();
    assert!(
        requests
            .iter()
            .any(|r| r.method == "GET" && r.path() == legacy_path(&tenant())),
        "one signed read of the older card"
    );
    assert!(
        !requests.iter().any(|r| r.method == "DELETE"),
        "nothing is deleted"
    );
    assert_eq!(
        stored(&gate, &legacy_path(&tenant())),
        Some(("text/turtle".to_owned(), legacy.to_vec())),
        "the older card is untouched"
    );

    let json = run(&fx, &gate, &["--json", "profile", "init"]);
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(json.json()["legacy_card"], true);
}

#[test]
fn profile_init_says_nothing_about_the_older_card_when_there_is_none() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let init = run(&fx, &gate, &["profile", "init"]);
    assert_eq!(init.code, 0, "stderr: {}", init.stderr);
    assert!(!init.stderr.contains("profile/card "), "{}", init.stderr);
    assert!(!init.stderr.contains("alpha.16"), "{}", init.stderr);
    assert!(gate
        .take()
        .iter()
        .any(|r| r.method == "GET" && r.path() == legacy_path(&tenant())));
}

#[test]
fn a_hand_edited_card_with_extra_names_is_uploaded_with_the_type_the_gate_serves() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let file = fx.path("card.jsonld");
    std::fs::write(&file, custom_card(&tenant())).expect("write");
    let put = run(
        &fx,
        &gate,
        &[
            "pod",
            "put",
            "profile/card.jsonld",
            file.to_str().expect("utf8"),
        ],
    );
    assert_eq!(put.code, 0, "{}", put.stderr);
    assert_eq!(
        stored(&gate, &card_path(&tenant())).map(|(t, _)| t),
        Some("application/ld+json".to_owned())
    );
}
