//! Step 4f, slice 3, the client's half of approved egress: SJ90 (terms are
//! recomputed, never echoed), SJ107 and SJ110 (`app egress`, the exit
//! codes 67 and 68, and the administrator's two commands), against the
//! stand-in gate.

mod gate_support;
mod support;

use gate_support::{StandInGate, Tamper};
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, EGRESS_STATEMENT};
use stratum_node_core::{
    ApplicationId, DidNostr, EgressDestination, EgressTerms, InstallationId, MemberState,
};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

const APP_ID: &str = "0123456789abcdef0123456789abcdef";

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

/// The manifest: two declared destinations and two secret names.
fn manifest() -> Json {
    json!({
        "name": "report",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
        ],
        "workspace": "none",
        "max_body_bytes": 1_048_576,
        "secrets": [{"name": "api_token", "required": true}, {"name": "extra"}],
        "egress": {"external": [
            {"host": "api.example.org", "port": 443},
            {"host": "files.example.org", "port": 8443}
        ]}
    })
}

/// Whether the administrator approved the application's external list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Approval {
    Approved,
    NotApproved,
}

fn gate_with(manifest: &Json, approval: Approval) -> StandInGate {
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let root = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
         <#owner> a acl:Authorization; acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; \
         acl:default </pods/{pk}/>; acl:mode acl:Read, acl:Write, acl:Control.\n"
    );
    gate.put(&format!("/pods/{pk}.acl"), "text/turtle", root.as_bytes());
    gate.approve(APP_ID, manifest);
    gate.with(|st| st.apps.egress.approved = approval == Approval::Approved);
    gate
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

fn dest(host: &str, port: u16) -> EgressDestination {
    EgressDestination::new(host, port).expect("destination")
}

fn expected_terms(installation: &str) -> EgressTerms {
    EgressTerms::new(
        installation.parse::<InstallationId>().expect("id"),
        APP_ID.parse::<ApplicationId>().expect("id"),
        vec![
            dest("api.example.org", 443),
            dest("files.example.org", 8443),
        ],
        vec!["api_token".to_owned(), "extra".to_owned()],
    )
}

fn consents(gate: &StandInGate) -> Vec<Json> {
    gate.with(|st| st.apps.consents.clone())
}

/// SJ90: the client prints the destinations, the secret names and the
/// statement; sends its own hash, equal to the hash of the terms it
/// printed; and sends no destination in the consent.
#[test]
fn sj90_the_client_prints_the_terms_and_consents_to_the_hash_it_computed() {
    let gate = gate_with(&manifest(), Approval::Approved);
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let installation = out.json()["installation"].as_str().expect("id").to_owned();
    let terms = expected_terms(&installation);

    // The human preview, from a second install of the same application.
    let second_gate = gate_with(&manifest(), Approval::Approved);
    let second = run(
        &Fixture::new(),
        &second_gate,
        &["app", "install", APP_ID, "--yes"],
    );
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    let flat: String = format!("{} {}", second.stdout, second.stderr)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let terms_second = {
        let id = second_gate.with(|st| st.apps.installations.keys().next().cloned().expect("one"));
        expected_terms(&id)
    };
    for needle in [
        "api.example.org:443",
        "files.example.org:8443",
        "api_token, extra",
        &EGRESS_STATEMENT
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        &terms_second.sha256().to_string(),
    ] {
        assert!(flat.contains(needle), "{needle} is printed:\n{flat}");
    }
    assert_eq!(out.json()["egress"]["terms_sha256"], json!(terms.sha256()));

    let sent = consents(&gate);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["egress_terms_sha256"], json!(terms.sha256()));
    let members: Vec<&String> = sent[0].as_object().expect("object").keys().collect();
    assert_eq!(
        members,
        [
            "egress_terms_sha256",
            "grant_sha256",
            "operation_id",
            "read_back"
        ],
        "the hash and nothing else about egress: {members:?}"
    );
}

/// SJ90: without egress the consent is the body it always was.
#[test]
fn sj90_an_application_without_egress_consents_exactly_as_before() {
    let mut plain = manifest();
    plain.as_object_mut().expect("object").remove("egress");
    let gate = gate_with(&plain, Approval::Approved);
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.json()["egress"].is_null());
    let sent = consents(&gate);
    assert!(sent[0].get("egress_terms_sha256").is_none(), "{}", sent[0]);
}

/// SJ90: an application declares egress but the administrator has not
/// approved it: nothing is offered, and the consent says nothing of it.
#[test]
fn sj90_egress_not_approved_is_not_offered_and_not_consented() {
    let gate = gate_with(&manifest(), Approval::NotApproved);
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.json()["egress"].is_null());
    assert!(consents(&gate)[0].get("egress_terms_sha256").is_none());
}

/// SJ90: a node whose hash is not the hash of the terms it sent, one that
/// offers a destination the manifest does not declare, and one that offers
/// a secret name the manifest does not declare are each refused with exit
/// 67 before anything is written or consented.
#[test]
fn sj90_terms_the_client_cannot_verify_are_refused_before_anything_is_written() {
    for tamper in [Tamper::Hash, Tamper::ExtraDestination, Tamper::ExtraSecret] {
        let gate = gate_with(&manifest(), Approval::Approved);
        gate.with(|st| st.apps.egress.tamper = tamper);
        let fx = Fixture::new();
        let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
        assert_eq!(
            out.code,
            i32::from(exit::TERMS_CHANGED),
            "{tamper:?}: {}",
            out.stderr
        );
        assert!(
            consents(&gate).is_empty(),
            "{tamper:?}: nothing was consented"
        );
        let writes: Vec<_> = gate
            .take()
            .into_iter()
            .filter(|request| request.method == "PUT")
            .collect();
        assert_eq!(writes.len(), 0, "{tamper:?}: no ACL was written");
        assert_eq!(gate.violations(), Vec::<String>::new());
    }
}

/// SJ90: when the node says the terms moved, the client removes the ACLs it
/// wrote, exits 67 and says how to read the terms again.
#[test]
fn sj90_a_node_that_says_terms_changed_is_exit_67_and_the_acls_are_removed() {
    let gate = gate_with(&manifest(), Approval::Approved);
    gate.with(|st| st.apps.egress.terms_changed_next = true);
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::TERMS_CHANGED),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("stratum app egress"), "{}", out.stderr);
    let requests = gate.take();
    assert!(
        requests.iter().any(|r| r.method == "PUT"),
        "the ACLs were written"
    );
    // After the consent was refused, each ACL was taken back: a write or a
    // delete follows the consent request.
    let consent_at = requests
        .iter()
        .position(|r| r.method == "POST" && r.path().ends_with("/consent"))
        .expect("the consent was sent");
    assert!(
        requests[consent_at + 1..]
            .iter()
            .any(|r| r.method == "DELETE" || r.method == "PUT"),
        "and taken back"
    );
}

/// SJ107, SJ110: `app egress` shows what was consented to and what is in
/// force, and exits 68 when destinations were consented to and none is in
/// force now.
#[test]
fn sj107_app_egress_shows_the_consent_and_exits_68_when_nothing_is_in_force() {
    let gate = gate_with(&manifest(), Approval::Approved);
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let installation = out.json()["installation"].as_str().expect("id").to_owned();
    gate.take();

    gate.with(|st| st.apps.egress.bytes_today = 4096);
    let shown = run(&fx, &gate, &["--json", "app", "egress", &installation]);
    assert_eq!(shown.code, 0, "stderr: {}", shown.stderr);
    let body = shown.json();
    assert_eq!(
        body["egress"]["consented"].as_array().expect("list").len(),
        2
    );
    assert_eq!(
        body["egress"]["in_force"].as_array().expect("list").len(),
        2
    );
    assert_eq!(body["egress"]["bytes_today"], 4096);
    assert_eq!(body["disabled"], false);
    let human = run(&fx, &gate, &["app", "egress", &installation]);
    assert!(
        human.stdout.contains("api.example.org:443") && human.stdout.contains("4096"),
        "{}",
        human.stdout
    );

    // The administrator withdrew the approval since.
    gate.with(|st| st.apps.egress.in_force = Some(Vec::new()));
    let off = run(&fx, &gate, &["--json", "app", "egress", &installation]);
    assert_eq!(
        off.code,
        i32::from(exit::EGRESS_DISABLED),
        "stderr: {}",
        off.stderr
    );
    assert_eq!(off.json()["disabled"], true);
    let requests = gate.take();
    assert!(requests.iter().all(|r| r.method == "GET"), "a read only");
}

/// SJ107: a pending installation shows what the node would offer now, the
/// way to read the terms again after `terms_changed`.
#[test]
fn sj107_app_egress_for_a_pending_installation_shows_the_offer() {
    let gate = gate_with(&manifest(), Approval::Approved);
    let fx = Fixture::new();
    // Stop at the question: no `--yes`, no terminal: the install stays
    // pending and prints its preview.
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID]);
    assert_ne!(out.code, 0);
    let installation = out.json()["installation"].as_str().expect("id").to_owned();
    let shown = run(&fx, &gate, &["--json", "app", "egress", &installation]);
    assert_eq!(shown.code, 0, "stderr: {}", shown.stderr);
    let view = &shown.json()["egress"];
    assert_eq!(view["consented"], json!([]));
    assert_eq!(
        view["offered"]["destinations"]
            .as_array()
            .expect("list")
            .len(),
        2
    );
}

/// SJ110: the exit codes and the help.
#[test]
fn sj110_the_new_codes_are_in_the_table_and_the_help() {
    assert_eq!(exit::for_server_code("terms_changed"), exit::TERMS_CHANGED);
    assert_eq!((exit::TERMS_CHANGED, exit::EGRESS_DISABLED), (67, 68));
    let fx = Fixture::new();
    let help = fx.run("http://127.0.0.1:9", &["--help"]);
    assert!(help.stdout.contains("67  terms_changed"), "{}", help.stdout);
    assert!(help.stdout.contains("68  app egress"), "{}", help.stdout);
}
