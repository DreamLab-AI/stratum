//! Forum tier FT45: `stratum steward invite <subject> --origin <url>`
//! against the stand-in gate, which checks the grammar, `Host` and every
//! signed URL. On 201 it prints the invitation and the join link; on each
//! refusal it exits with the node's error code; it never prints the key.

mod gate_support;
mod support;

use gate_support::{StandInGate, ORIGIN};
use serde_json::json;
use stratum_node_cli::exit;
use stratum_node_core::DidNostr;
use support::{
    assert_no_secrets, key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX,
};

const STEWARD: &str = "/api/v1/steward/invitations";

/// The steward: the fixture's key.
fn steward() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

fn invitee() -> DidNostr {
    key(OTHER_SECRET_HEX).public()
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

fn listed_gate() -> StandInGate {
    let gate = StandInGate::start(node());
    gate.with(|st| {
        st.stewards.insert(steward());
    });
    gate
}

/// FT45: on 201 the invitation and join link are printed; the node DID
/// comes from the unsigned notice; the steward route is signed by the key.
#[test]
fn ft45_steward_invite_prints_the_invitation_and_the_join_link() {
    let fx = Fixture::new();
    let gate = listed_gate();
    let subject = invitee().to_string();
    let run = run(&fx, &gate, &["steward", "invite", &subject]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = gate.take();
    let lines: Vec<(String, String)> = requests
        .iter()
        .map(|r| (r.method.clone(), r.target.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            ("GET".to_owned(), "/api/v1/admission/notice".to_owned()),
            ("POST".to_owned(), STEWARD.to_owned()),
        ],
        "the notice, then one signed POST"
    );
    assert!(
        requests[0].authorization.is_none(),
        "the notice is unsigned"
    );
    assert_eq!(requests[1].signer, Some(steward()), "signed by the steward");
    assert_eq!(
        requests[1].header("content-type"),
        Some("application/json"),
        "JSON"
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).expect("json");
    assert_eq!(body["node"], json!(node()), "node from the notice");
    assert_eq!(body["subject"], subject, "subject");
    assert!(body.get("expires_in").is_none(), "the node's lifetime");
    assert!(
        body["operation_id"]
            .as_str()
            .expect("op")
            .starts_with("op-"),
        "op"
    );
    let invitation = format!("{:032x}", 0xabc1);
    assert!(
        run.stdout.contains(&format!("invitation: {invitation}")),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains(&format!("{ORIGIN}/#/join/{invitation}")),
        "join link: {}",
        run.stdout
    );
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
    assert_no_secrets(&run, OPERATOR_SECRET_HEX);
}

/// FT45: `--json`, `--expires-in` and `--expect-node`.
#[test]
fn ft45_steward_invite_json_and_lifetime() {
    let fx = Fixture::new();
    let gate = listed_gate();
    let subject = invitee().to_string();
    let run = run(
        &fx,
        &gate,
        &[
            "--json",
            "steward",
            "invite",
            &subject,
            "--expires-in",
            "2h",
            "--expect-node",
            &node().to_string(),
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let printed = run.json();
    assert_eq!(printed["subject"], subject, "subject");
    assert_eq!(printed["node"], json!(node()), "node");
    assert_eq!(printed["origin"], ORIGIN, "origin");
    assert!(
        printed["join_url"]
            .as_str()
            .expect("join_url")
            .starts_with(&format!("{ORIGIN}/#/join/")),
        "join link"
    );
    let requests = gate.take();
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).expect("json");
    assert_eq!(body["expires_in"], 7200, "two hours");
    assert_no_secrets(&run, OPERATOR_SECRET_HEX);
}

/// FT45: each refusal exits with the node's error code, prints the code,
/// and never prints the key.
#[test]
fn ft45_each_refusal_exits_with_the_nodes_code() {
    let fx = Fixture::new();
    let subject = invitee().to_string();
    // Not a steward: the stand-in lists nobody.
    let gate = StandInGate::start(node());
    let refused = run(&fx, &gate, &["steward", "invite", &subject]);
    assert_eq!(
        refused.code,
        i32::from(exit::FORBIDDEN),
        "{}",
        refused.stderr
    );
    assert!(refused.stderr.contains("forbidden"), "{}", refused.stderr);
    assert_no_secrets(&refused, OPERATOR_SECRET_HEX);
    for (status, code, want) in [
        (409, "no_capacity", exit::NO_CAPACITY),
        (403, "self_invitation", exit::SELF_INVITATION),
        (409, "subject_removed", exit::SUBJECT_REMOVED),
        (409, "subject_is_member", exit::SUBJECT_IS_MEMBER),
        (403, "invitations_disabled", exit::INVITATIONS_DISABLED),
        (409, "pod_data_present", exit::POD_DATA_PRESENT),
        (409, "workspace_present", exit::WORKSPACE_PRESENT),
        (400, "bad_request", exit::BAD_REQUEST),
        (401, "unauthorized", exit::UNAUTHORIZED),
        (429, "too_many_requests", exit::TOO_MANY_REQUESTS),
        (403, "preflight_refused", exit::UNKNOWN_SERVER_ERROR),
    ] {
        let gate = listed_gate();
        gate.force(
            "POST",
            STEWARD,
            status,
            &json!({"error": {"code": code, "message": "refused"}}).to_string(),
        );
        let run = run(&fx, &gate, &["steward", "invite", &subject]);
        assert_eq!(run.code, i32::from(want), "{code}: {}", run.stderr);
        assert!(run.stderr.contains(code), "{code}: {}", run.stderr);
        assert_no_secrets(&run, OPERATOR_SECRET_HEX);
    }
    assert_eq!(exit::NO_CAPACITY, 60, "a stable code");
    assert_eq!(
        (
            exit::SELF_INVITATION,
            exit::SUBJECT_REMOVED,
            exit::SUBJECT_IS_MEMBER
        ),
        (61, 62, 63),
        "stable codes"
    );
}

/// FT45: a lifetime over seven days is refused before anything is sent;
/// another node or origin in the notice is refused before anything is
/// signed.
#[test]
fn ft45_local_refusals_send_nothing_signed() {
    let fx = Fixture::new();
    let subject = invitee().to_string();
    let gate = listed_gate();
    let run_8d = run(
        &fx,
        &gate,
        &["steward", "invite", &subject, "--expires-in", "8d"],
    );
    assert_eq!(run_8d.code, i32::from(exit::USAGE), "{}", run_8d.stderr);
    assert!(gate.take().is_empty(), "nothing sent");
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let wrong = run(
        &fx,
        &gate,
        &["steward", "invite", &subject, "--expect-node", &other],
    );
    assert_eq!(wrong.code, i32::from(exit::REFUSED), "{}", wrong.stderr);
    let sent = gate.take();
    assert_eq!(sent.len(), 1, "only the unsigned notice");
    assert!(sent[0].authorization.is_none(), "nothing signed");
}
