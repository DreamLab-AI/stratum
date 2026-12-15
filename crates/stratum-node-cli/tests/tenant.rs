//! E2.27 for the client: `join` and `pod` against a stand-in gate that
//! checks the request grammar, `Host` and every signed URL.

mod gate_support;
mod support;

use std::collections::HashMap;
use std::fs;

use gate_support::{etag, StandInGate, AUTHORITY, ORIGIN};
use serde_json::json;
use stratum_node_cli::exit;
use stratum_node_core::{DidNostr, MemberState, Sha256Digest};
use support::{
    key, write_mode, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX,
};

/// The tenant: the fixture's key.
fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

/// The node the stand-in reports.
fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

/// Runs a tenant command against `gate` (origin and connect from the
/// environment).
fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

/// The join arguments for the stand-in's invitation.
fn join_args(invitation: &str) -> Vec<String> {
    vec![
        "join".to_owned(),
        "--invitation".to_owned(),
        invitation.to_owned(),
        "--node".to_owned(),
        node().to_string(),
        "--yes".to_owned(),
    ]
}

fn refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// Asserts that every request carried the canonical `Host`, and that the
/// stand-in saw no grammar or signature violation.
fn assert_clean(gate: &StandInGate) {
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());
}

#[test]
fn join_end_to_end() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let pod_url = format!("{ORIGIN}/pods/{}/", tenant().to_hex());
    assert!(
        run.stdout.contains(&format!("pod: {pod_url}")),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains("written, read back and deleted"),
        "{}",
        run.stderr
    );
    assert_clean(&gate);

    let requests = gate.take();
    let lines: Vec<String> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect();
    assert_eq!(lines[0], "GET /api/v1/admission/notice");
    assert!(
        requests[0].authorization.is_none(),
        "the notice is unsigned"
    );
    assert_eq!(
        lines[1], "GET /api/v1/admission/operation",
        "resume check first"
    );
    assert_eq!(lines[2], "POST /api/v1/admission/redeem");
    let probe_put = requests
        .iter()
        .position(|r| r.method == "PUT")
        .expect("probe written");
    let probe = requests[probe_put].path().to_owned();
    assert!(probe.starts_with(&format!("/pods/{}/stratum-join-probe-", tenant().to_hex())));
    assert_eq!(requests[probe_put].header("if-none-match"), Some("*"));
    assert_eq!(lines[probe_put + 1], format!("GET {probe}"));
    assert_eq!(lines[probe_put + 2], format!("DELETE {probe}"));
    assert_eq!(
        lines.last().map(String::as_str),
        Some("POST /api/v1/admission/confirm")
    );
    for request in &requests {
        assert_eq!(
            request.header("host"),
            Some(AUTHORITY),
            "{}",
            request.target
        );
        if request.path() != "/api/v1/admission/notice" {
            assert_eq!(
                request.signer,
                Some(tenant()),
                "{} signed by the tenant",
                request.target
            );
        }
    }
    let ids: Vec<&String> = requests
        .iter()
        .filter_map(|r| r.event_id.as_ref())
        .collect();
    let distinct: std::collections::BTreeSet<&&String> = ids.iter().collect();
    assert_eq!(
        ids.len(),
        distinct.len(),
        "every signed request uses a fresh event"
    );

    let redeem = &requests[2];
    let claim: serde_json::Value = serde_json::from_slice(&redeem.body).expect("claim json");
    assert_eq!(claim["purpose"], "stratum.admission.v1");
    assert_eq!(claim["node"], json!(node()));
    assert_eq!(claim["subject"], json!(tenant()));
    assert_eq!(claim["invitation"], json!(invitation));
    let confirm: serde_json::Value =
        serde_json::from_slice(&requests.last().expect("confirm").body).expect("confirm json");
    assert_eq!(confirm["node"], json!(node()));
    assert_eq!(
        confirm["operation_id"],
        format!("op-{}", &tenant().to_hex()[..16])
    );
    assert_eq!(
        gate.with(|st| st.members[&tenant()].state),
        MemberState::Active
    );
    assert!(
        gate.with(|st| !st.pods.contains_key(&probe)),
        "probe deleted"
    );
}

#[test]
fn join_json_report() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    let mut args = vec!["--json".to_owned()];
    args.extend(join_args(&invitation.to_hex()));
    let run = run(&fx, &gate, &refs(&args));
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    assert_eq!(value["joined"], true);
    assert_eq!(value["did"], json!(tenant()));
    assert_eq!(value["node"], json!(node()));
    assert_eq!(value["origin"], ORIGIN);
    assert_eq!(value["invitation"], json!(invitation));
    assert_eq!(value["state"], "active");
    assert_eq!(
        value["pod_url"],
        format!("{ORIGIN}/pods/{}/", tenant().to_hex())
    );
    assert_eq!(value["redeemed"], true);
    assert_eq!(value["resent"], false);
    assert!(value["probe"]["path"].as_str().is_some());
    assert!(value["probe"]["sha256"].as_str().is_some());
}

#[test]
fn a_lost_redemption_response_is_resent_identically_once() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.with(|st| st.drop_next_redeem = true);
    let mut args = vec!["--json".to_owned()];
    args.extend(join_args(&invitation.to_hex()));
    let run = run(&fx, &gate, &refs(&args));
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.json()["resent"], true);
    assert!(
        run.stderr
            .contains("resending the identical signed request once"),
        "{}",
        run.stderr
    );
    assert_clean(&gate);
    let requests = gate.take();
    let redeems: Vec<_> = requests
        .iter()
        .filter(|r| r.path() == "/api/v1/admission/redeem")
        .collect();
    assert_eq!(redeems.len(), 2);
    assert_eq!(
        redeems[0].authorization, redeems[1].authorization,
        "same event"
    );
    assert_eq!(redeems[0].body, redeems[1].body, "same body");
    let mut seen: HashMap<&String, usize> = HashMap::new();
    for id in requests.iter().filter_map(|r| r.event_id.as_ref()) {
        *seen.entry(id).or_default() += 1;
    }
    let repeated: Vec<usize> = seen.values().copied().filter(|n| *n > 1).collect();
    assert_eq!(
        repeated,
        vec![2],
        "exactly one event is used twice: the redeem"
    );
}

#[test]
fn a_notice_that_is_not_the_known_one_is_refused_before_signing() {
    let fx = Fixture::new();
    for case in ["altered text", "reported hash", "origin"] {
        let gate = StandInGate::start(node());
        let invitation = gate.invite(tenant());
        gate.with(|st| match case {
            "altered text" => st.notice_text = Some("You agree to everything.".to_owned()),
            "reported hash" => st.notice_hash = Some("ab".repeat(32)),
            _ => st.notice_origin = Some("https://elsewhere.example".to_owned()),
        });
        let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
        assert_eq!(run.code, i32::from(exit::REFUSED), "{case}: {}", run.stderr);
        let requests = gate.take();
        assert_eq!(requests.len(), 1, "{case}: only the notice was fetched");
        assert!(requests[0].authorization.is_none(), "{case}");
    }
}

#[test]
fn a_node_other_than_the_invitation_names_is_refused() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let args = [
        "join",
        "--invitation",
        &invitation.to_hex(),
        "--node",
        &other,
        "--yes",
    ];
    let run = run(&fx, &gate, &args);
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("not "), "{}", run.stderr);
    let requests = gate.take();
    assert_eq!(requests.len(), 1);
    assert!(
        requests.iter().all(|r| r.authorization.is_none()),
        "nothing signed"
    );
}

#[test]
fn join_resumes_after_a_partial_run() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    // First run: redeemed, provisioned and probed, then the confirmation
    // fails because the pod volume is low.
    let low_space =
        json!({"error": {"code": "insufficient_storage", "message": "pod volume low"}}).to_string();
    gate.force("POST", "/api/v1/admission/confirm", 507, &low_space);
    let first = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(
        first.code,
        i32::from(exit::INSUFFICIENT_STORAGE),
        "stderr: {}",
        first.stderr
    );
    assert_eq!(
        gate.with(|st| st.members[&tenant()].state),
        MemberState::Provisioned
    );
    gate.take();

    // Second run: the member exists, so nothing is redeemed again.
    gate.with(|st| st.forced.clear());
    let second = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    assert!(
        second.stderr.contains("already a member"),
        "{}",
        second.stderr
    );
    let requests = gate.take();
    assert!(
        requests
            .iter()
            .all(|r| r.path() != "/api/v1/admission/redeem"),
        "no second redemption"
    );
    assert_eq!(
        gate.with(|st| st.members[&tenant()].state),
        MemberState::Active
    );

    // A third run on an active member probes and confirms again, harmlessly.
    let third = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(third.code, 0, "stderr: {}", third.stderr);
    assert_clean(&gate);
}

#[test]
fn join_without_yes_needs_a_terminal_and_redeems_nothing() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    let mut args = join_args(&invitation.to_hex());
    args.retain(|a| a != "--yes");
    let run = run(&fx, &gate, &refs(&args));
    assert_eq!(
        run.code,
        i32::from(exit::NOT_CONFIRMED),
        "stderr: {}",
        run.stderr
    );
    assert!(run.stderr.contains("pass --yes"), "{}", run.stderr);
    assert!(
        run.stderr.contains("operator of this node can read"),
        "the notice is shown"
    );
    assert!(gate
        .take()
        .iter()
        .all(|r| r.path() != "/api/v1/admission/redeem"));
}

#[test]
fn join_waits_a_bounded_time_and_shows_the_last_error() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.with(|st| st.polls_to_provision = 1_000);
    let mut args = join_args(&invitation.to_hex());
    args.extend(["--wait-secs".to_owned(), "1".to_owned()]);
    // Set the error once the member exists.
    let handle = {
        let state = std::sync::Arc::clone(&gate.state);
        std::thread::spawn(move || {
            for _ in 0..100 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let mut st = state.lock().expect("lock");
                if let Some(member) = st.members.values_mut().next() {
                    member.last_error = Some("pod server unreachable".to_owned());
                    return;
                }
            }
        })
    };
    let run = run(&fx, &gate, &refs(&args));
    handle.join().expect("thread");
    assert_eq!(
        run.code,
        i32::from(exit::TIMED_OUT),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("pod server unreachable"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("rerun the same join command"),
        "{}",
        run.stderr
    );
}

/// The paths of the `POST`s the stand-in saw.
fn posts(gate: &StandInGate) -> Vec<String> {
    gate.take()
        .iter()
        .filter(|r| r.method == "POST")
        .map(|r| r.path().to_owned())
        .collect()
}

/// E3a.20: a removed key whose old pod data is gone holds a new invitation;
/// `join` reads `removed` from the operation route, takes it as "not a
/// member", redeems, and is admitted again with an empty pod.
#[test]
fn e3a_20_a_removed_key_with_a_new_invitation_redeems_and_joins() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Removed);
    let old = format!("/pods/{}/old.txt", tenant().to_hex());
    gate.put(&old, "text/plain", b"from the first membership");
    let invitation = gate.invite(tenant());
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(!run.stderr.contains("already a member"), "{}", run.stderr);
    let posts = posts(&gate);
    assert!(
        posts.iter().any(|p| p == "/api/v1/admission/redeem"),
        "the join redeemed the new invitation: {posts:?}"
    );
    assert!(posts.iter().any(|p| p == "/api/v1/admission/confirm"));
    assert_eq!(
        gate.with(|st| st.members[&tenant()].state),
        MemberState::Active
    );
    assert!(gate.with(|st| !st.pods.contains_key(&old)), "a new pod");
    assert_clean(&gate);
}

/// E3a.20: a cancelled key that never had pod data is admitted again in
/// the same way.
#[test]
fn e3a_20_a_cancelled_key_with_a_new_invitation_is_admitted_again() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Cancelled);
    let invitation = gate.invite(tenant());
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(posts(&gate).iter().any(|p| p == "/api/v1/admission/redeem"));
}

/// E3a.20: while the removed key's old pod data is on disk, the node
/// refuses the redemption with `pod_data_present`; the client exits 36
/// with the hint and confirms nothing.
#[test]
fn e3a_20_a_removed_key_with_pod_data_present_exits_36_with_the_hint() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Removed);
    gate.with(|st| st.pod_data_present.insert(tenant()));
    let invitation = gate.invite(tenant());
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(
        run.code,
        i32::from(exit::POD_DATA_PRESENT),
        "stderr: {}",
        run.stderr
    );
    assert!(run.stderr.contains("pod_data_present"), "{}", run.stderr);
    assert!(
        run.stderr.contains("hint: ") && run.stderr.contains("stratumd purge --member"),
        "{}",
        run.stderr
    );
    let posts = posts(&gate);
    assert_eq!(
        posts,
        ["/api/v1/admission/redeem"],
        "redeemed, nothing else"
    );
    assert_eq!(
        gate.with(|st| st.members[&tenant()].state),
        MemberState::Removed
    );
}

/// A redemption answered `cancelled` (the administrator cancelled the
/// membership it created) stops `join`.
#[test]
fn a_redemption_answered_cancelled_stops_join() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.force(
        "POST",
        "/api/v1/admission/redeem",
        200,
        &json!({
            "operation_id": "op-1",
            "did": tenant(),
            "state": "cancelled",
            "pod_url": format!("{ORIGIN}/pods/{}/", tenant().to_hex()),
        })
        .to_string(),
    );
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("cancelled"), "{}", run.stderr);
    assert!(!posts(&gate)
        .iter()
        .any(|p| p == "/api/v1/admission/confirm"));
}

/// A membership cancelled while `join` waits for provisioning stops it.
#[test]
fn a_membership_cancelled_during_the_wait_stops_join() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.with(|st| st.polls_to_provision = 1000);
    // Every read of the operation, before and after the redemption, says
    // `cancelled`: before it, the key is "not a member"; after it, the
    // membership was cancelled.
    gate.force(
        "GET",
        "/api/v1/admission/operation",
        200,
        &json!({
            "operation_id": "op-1",
            "did": tenant(),
            "state": "cancelled",
            "pod_url": format!("{ORIGIN}/pods/{}/", tenant().to_hex()),
        })
        .to_string(),
    );
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("cancelled"), "{}", run.stderr);
    let posts = posts(&gate);
    assert_eq!(posts, ["/api/v1/admission/redeem"], "{posts:?}");
}

/// The gate's `gate_unavailable` and `pod_unavailable` refusals exit 26 and
/// 38, each with its hint; `gate_unavailable`'s hint names the case of a
/// gate whose lease from the controller ran out (step-3a.md revision 5: an
/// expired lease is 503 `gate_unavailable` on the wire).
#[test]
fn gate_unavailable_and_pod_unavailable_have_their_own_exit_codes() {
    let fx = Fixture::new();
    for (code, expected) in [
        ("gate_unavailable", exit::GATE_UNAVAILABLE),
        ("pod_unavailable", exit::POD_UNAVAILABLE),
    ] {
        let gate = StandInGate::start(node());
        gate.add_member(tenant(), MemberState::Active);
        gate.force(
            "GET",
            &format!("/pods/{}/", tenant().to_hex()),
            503,
            &json!({"error": {"code": code, "message": format!("the {code} message")}}).to_string(),
        );
        let run = run(&fx, &gate, &["pod", "ls"]);
        assert_eq!(run.code, i32::from(expected), "{code}: {}", run.stderr);
        assert!(
            run.stderr
                .contains(&format!("{code}: the {code} message\nhint: ")),
            "{code}: {}",
            run.stderr
        );
        if code == "gate_unavailable" {
            assert!(
                run.stderr
                    .contains("has not heard from the node's controller in time")
                    && run.stderr.contains("nothing was forwarded")
                    && run.stderr.contains("Retry shortly"),
                "the hint covers an expired lease: {}",
                run.stderr
            );
        }
    }
}

/// `lease_expired` is the gate's log name for the decision, never a wire
/// code to the member's client: a server that sent it would be sending a
/// code this client does not know (exit 21, no hint). Exit 37 is
/// unassigned.
#[test]
fn lease_expired_is_not_a_client_code() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    gate.force(
        "GET",
        &format!("/pods/{}/", tenant().to_hex()),
        503,
        &json!({"error": {"code": "lease_expired", "message": "m"}}).to_string(),
    );
    let run = run(&fx, &gate, &["pod", "ls"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNKNOWN_SERVER_ERROR),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("hint: "), "no hint: {}", run.stderr);
    assert_eq!(
        exit::for_server_code("lease_expired"),
        exit::UNKNOWN_SERVER_ERROR
    );
}

#[test]
fn a_probe_that_reads_back_differently_is_refused_and_not_confirmed() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.with(|st| st.corrupt_probe = true);
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(gate
        .take()
        .iter()
        .all(|r| r.path() != "/api/v1/admission/confirm"));
}

#[test]
fn admission_errors_map_to_their_exit_codes() {
    let fx = Fixture::new();
    for (code, status, expected) in [
        ("capacity_exhausted", 409, exit::CAPACITY_EXHAUSTED),
        ("invitation_refused", 403, exit::INVITATION_REFUSED),
        ("invitations_disabled", 403, exit::INVITATIONS_DISABLED),
        ("too_many_requests", 429, exit::TOO_MANY_REQUESTS),
        ("misdirected_request", 421, exit::MISDIRECTED_REQUEST),
        ("gate_unavailable", 503, exit::GATE_UNAVAILABLE),
    ] {
        let gate = StandInGate::start(node());
        let invitation = gate.invite(tenant());
        gate.force(
            "POST",
            "/api/v1/admission/redeem",
            status,
            &json!({"error": {"code": code, "message": format!("the {code} message")}}).to_string(),
        );
        let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
        assert_eq!(run.code, i32::from(expected), "{code}: {}", run.stderr);
        assert!(
            run.stderr.contains(&format!("{code}: the {code} message")),
            "{}",
            run.stderr
        );
    }
}

/// An `https://` origin without `--connect` is reached over TLS now
/// (`tests/public_origin.rs`); what stays refused is plain HTTP to anything
/// but loopback.
#[test]
fn plain_http_needs_a_loopback_address() {
    let fx = Fixture::new();
    let run = fx.run_env(
        "http://127.0.0.1:9",
        &[
            "export",
            "-o",
            "x.tar.zst",
            "--origin",
            "http://stratum.test:7461",
        ],
        &[],
    );
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
    let run = fx.run_env(
        "http://127.0.0.1:9",
        &[
            "pod",
            "ls",
            "--origin",
            "https://stratum.test",
            "--connect",
            "192.0.2.1:7461",
        ],
        &[],
    );
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
}

#[test]
fn an_http_origin_on_loopback_is_reached_at_its_own_address() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let origin = format!("http://127.0.0.1:{}", gate.port);
    // The stand-in insists on its own canonical authority, so it answers
    // misdirected_request: what matters is that it was reached, signed for
    // the http origin.
    let run = fx.run_env(
        "http://127.0.0.1:9",
        &["pod", "ls", "--origin", &origin],
        &[],
    );
    assert_eq!(
        run.code,
        i32::from(exit::BAD_REQUEST),
        "stderr: {}",
        run.stderr
    );
    let requests = gate.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("host"),
        Some(format!("127.0.0.1:{}", gate.port).as_str())
    );
}

#[test]
fn pod_put_get_ls_rm_happy_path() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let file = fx.path("x.txt");
    fs::write(&file, b"hello pod\n").expect("write");
    let file = file.to_str().expect("utf8").to_owned();

    let put = run(&fx, &gate, &["pod", "put", "private/x.txt", &file]);
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    assert!(
        put.stdout
            .contains(&format!("created /pods/{pk}/private/x.txt")),
        "{}",
        put.stdout
    );
    let requests = gate.take();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert_eq!(req.target, format!("/pods/{pk}/private/x.txt"));
    assert_eq!(req.header("content-type"), Some("text/plain"));
    assert_eq!(req.header("content-length"), Some("10"));
    assert!(req.header("transfer-encoding").is_none());
    assert_eq!(req.signer, Some(tenant()));
    assert_eq!(
        gate.with(|st| st.pods[&req.target].bytes.clone()),
        b"hello pod\n"
    );

    let out = fx.path("copy.txt");
    let get = run(
        &fx,
        &gate,
        &[
            "--json",
            "pod",
            "get",
            "private/x.txt",
            "-o",
            out.to_str().expect("utf8"),
        ],
    );
    assert_eq!(get.code, 0, "stderr: {}", get.stderr);
    assert_eq!(fs::read(&out).expect("read"), b"hello pod\n");
    let value = get.json();
    assert_eq!(value["status"], 200);
    assert_eq!(value["size"], 10);
    assert_eq!(value["sha256"], Sha256Digest::of(b"hello pod\n").to_hex());
    assert_eq!(value["etag"], etag(b"hello pod\n"));
    assert_eq!(value["content_type"], "text/plain");
    assert_eq!(gate.take()[0].header("accept"), Some("*/*"));

    let stdout = run(&fx, &gate, &["pod", "get", "private/x.txt"]);
    assert_eq!(stdout.code, 0, "stderr: {}", stdout.stderr);
    assert_eq!(stdout.stdout, "hello pod\n", "bytes unchanged into a pipe");

    let again = run(
        &fx,
        &gate,
        &[
            "pod",
            "get",
            "private/x.txt",
            "-o",
            out.to_str().expect("utf8"),
        ],
    );
    assert_eq!(
        again.code,
        i32::from(exit::FAILURE),
        "an existing file is never overwritten"
    );

    let ls = run(&fx, &gate, &["pod", "ls"]);
    assert_eq!(ls.code, 0, "stderr: {}", ls.stderr);
    assert_eq!(ls.stdout, format!("/pods/{pk}/private/\n"));
    let ls = run(&fx, &gate, &["--json", "pod", "ls", "private"]);
    assert_eq!(ls.code, 0, "stderr: {}", ls.stderr);
    let value = ls.json();
    assert_eq!(value["path"], format!("/pods/{pk}/private/"));
    assert_eq!(
        value["children"][0]["path"],
        format!("/pods/{pk}/private/x.txt")
    );
    assert_eq!(value["children"][0]["container"], false);
    assert_eq!(value["refused"], json!([]));

    let rm = run(&fx, &gate, &["pod", "rm", "private/x.txt"]);
    assert_eq!(rm.code, i32::from(exit::NOT_CONFIRMED), "rm asks first");
    let rm = run(
        &fx,
        &gate,
        &["--json", "pod", "rm", "private/x.txt", "--yes"],
    );
    assert_eq!(rm.code, 0, "stderr: {}", rm.stderr);
    assert_eq!(rm.json()["deleted"], true);
    let missing = run(&fx, &gate, &["pod", "get", "private/x.txt"]);
    assert_eq!(
        missing.code,
        i32::from(exit::NOT_FOUND),
        "stderr: {}",
        missing.stderr
    );
    assert!(
        missing
            .stderr
            .contains("not_found: HTTP 404 from the pod server"),
        "{}",
        missing.stderr
    );
    assert_clean(&gate);
}

#[test]
fn conditional_writes() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    gate.put(&format!("/pods/{pk}/a.txt"), "text/plain", b"one");
    let file = fx.path("two.txt");
    fs::write(&file, b"two").expect("write");
    let file = file.to_str().expect("utf8");

    let create = run(&fx, &gate, &["pod", "put", "a.txt", file, "--create-only"]);
    assert_eq!(
        create.code,
        i32::from(exit::PRECONDITION_FAILED),
        "stderr: {}",
        create.stderr
    );
    let stale = run(
        &fx,
        &gate,
        &["pod", "put", "a.txt", file, "--if-match", &etag(b"zero")],
    );
    assert_eq!(
        stale.code,
        i32::from(exit::PRECONDITION_FAILED),
        "stderr: {}",
        stale.stderr
    );
    let fresh = run(
        &fx,
        &gate,
        &[
            "--json",
            "pod",
            "put",
            "a.txt",
            file,
            "--if-match",
            &etag(b"one"),
        ],
    );
    assert_eq!(fresh.code, 0, "stderr: {}", fresh.stderr);
    let value = fresh.json();
    assert_eq!(value["created"], false);
    assert_eq!(value["status"], 204);
    assert_eq!(value["etag"], etag(b"two"));
    let requests = gate.take();
    assert_eq!(requests[0].header("if-none-match"), Some("*"));
    assert_eq!(requests[1].header("if-match"), Some(etag(b"zero").as_str()));
    let both = run(
        &fx,
        &gate,
        &[
            "pod",
            "put",
            "a.txt",
            file,
            "--if-match",
            "x",
            "--create-only",
        ],
    );
    assert_eq!(both.code, i32::from(exit::USAGE));
}

#[test]
fn acl_commands_address_the_acl_beside_the_path() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let out = fx.path("root.acl");
    let get = run(
        &fx,
        &gate,
        &["pod", "acl", "get", "-o", out.to_str().expect("utf8")],
    );
    assert_eq!(get.code, 0, "stderr: {}", get.stderr);
    assert!(fs::read_to_string(&out)
        .expect("read")
        .contains("acl:Control"));
    assert_eq!(gate.take()[0].target, format!("/pods/{pk}.acl"));

    let acl = fx.path("grant.ttl");
    fs::write(&acl, b"# grant\n").expect("write");
    let put = run(
        &fx,
        &gate,
        &[
            "pod",
            "acl",
            "put",
            "docs/x.txt",
            acl.to_str().expect("utf8"),
        ],
    );
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    let requests = gate.take();
    assert_eq!(requests[0].target, format!("/pods/{pk}/docs/x.txt.acl"));
    assert_eq!(requests[0].header("content-type"), Some("text/turtle"));
    let put = run(
        &fx,
        &gate,
        &["pod", "acl", "put", "docs/", acl.to_str().expect("utf8")],
    );
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    assert_eq!(gate.take()[0].target, format!("/pods/{pk}/docs.acl"));

    let own_acl = run(&fx, &gate, &["pod", "acl", "get", "docs/x.txt.acl"]);
    assert_eq!(own_acl.code, i32::from(exit::USAGE), "an ACL has no ACL");
    let rm_root = run(
        &fx,
        &gate,
        &["pod", "rm", &format!("/pods/{pk}.acl"), "--yes"],
    );
    assert_eq!(
        rm_root.code,
        i32::from(exit::USAGE),
        "the root ACL is never deleted"
    );
    assert!(
        rm_root.stderr.contains("lock everyone out"),
        "{}",
        rm_root.stderr
    );
    assert!(gate.take().is_empty());
}

#[test]
fn refused_paths_send_nothing() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let file = fx.path("f.txt");
    fs::write(&file, b"x").expect("write");
    let file = file.to_str().expect("utf8");
    for (args, needle) in [
        (vec!["pod", "get", "my file.txt"], "Step 2 character rule"),
        (vec!["pod", "get", "a%20b.txt"], "no percent-encoding"),
        (vec!["pod", "get", "caf\u{e9}.txt"], "Step 2 character rule"),
        (vec!["pod", "put", "a/../b.txt", file], ". or .."),
        (vec!["pod", "rm", "a//b", "--yes"], "empty segment"),
        (vec!["pod", "get", "/etc/passwd"], "not a pod path"),
        (vec!["pod", "get", "/pods/ABC/x"], "not a pod path"),
        (vec!["pod", "put", "docs/", file], "is a container"),
        (vec!["pod", "acl", "get", "a?b"], "Step 2 character rule"),
    ] {
        let run = run(&fx, &gate, &args);
        assert_eq!(run.code, i32::from(exit::USAGE), "{args:?}: {}", run.stderr);
        assert!(run.stderr.contains(needle), "{args:?}: {}", run.stderr);
    }
    assert!(
        gate.take().is_empty(),
        "nothing was sent for a refused path"
    );
}

#[test]
fn another_members_pod_is_addressed_absolutely_and_refused_without_a_grant() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let other = key(OTHER_SECRET_HEX).public();
    gate.add_member(other, MemberState::Active);
    let path = format!("/pods/{}/private/x.txt", other.to_hex());
    let run = run(&fx, &gate, &["pod", "get", &path]);
    assert_eq!(
        run.code,
        i32::from(exit::FORBIDDEN),
        "stderr: {}",
        run.stderr
    );
    assert_eq!(gate.take()[0].target, path);
}

#[test]
fn pod_errors_map_to_their_exit_codes() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let path = format!("/pods/{pk}/x.txt");
    for (code, status, expected) in [
        ("method_not_allowed", 405, exit::METHOD_NOT_ALLOWED),
        ("insufficient_storage", 507, exit::INSUFFICIENT_STORAGE),
        ("misdirected_request", 421, exit::MISDIRECTED_REQUEST),
        ("gate_unavailable", 503, exit::GATE_UNAVAILABLE),
        ("too_many_requests", 429, exit::TOO_MANY_REQUESTS),
        ("capacity_exhausted", 409, exit::CAPACITY_EXHAUSTED),
        ("invitation_refused", 403, exit::INVITATION_REFUSED),
        ("invitations_disabled", 403, exit::INVITATIONS_DISABLED),
    ] {
        gate.force(
            "GET",
            &path,
            status,
            &json!({"error": {"code": code, "message": "m"}}).to_string(),
        );
        let run = run(&fx, &gate, &["pod", "get", "x.txt"]);
        assert_eq!(run.code, i32::from(expected), "{code}: {}", run.stderr);
        let out = fx.path(&format!("{code}.out"));
        let json_run = run_json(
            &fx,
            &gate,
            &[
                "--json",
                "pod",
                "get",
                "x.txt",
                "-o",
                out.to_str().expect("utf8"),
            ],
        );
        assert_eq!(json_run.code, i32::from(expected), "{code} (json)");
        assert!(!out.exists(), "{code}: no partial output file is left");
    }
    // Bare statuses from the pod server, without the envelope.
    for (status, expected) in [
        (401, exit::UNAUTHORIZED),
        (403, exit::FORBIDDEN),
        (404, exit::NOT_FOUND),
        (405, exit::METHOD_NOT_ALLOWED),
        (412, exit::PRECONDITION_FAILED),
        (413, exit::PAYLOAD_TOO_LARGE),
        (507, exit::INSUFFICIENT_STORAGE),
        (418, exit::UNKNOWN_SERVER_ERROR),
    ] {
        gate.force("GET", &path, status, "pod server says no");
        let run = run(&fx, &gate, &["pod", "get", "x.txt"]);
        assert_eq!(run.code, i32::from(expected), "{status}: {}", run.stderr);
        assert!(
            !run.stderr.contains("pod server says no"),
            "the body is not echoed"
        );
    }
}

/// Runs a command and, when it failed, checks the JSON error report shape.
fn run_json(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let run = run(fx, gate, args);
    if run.code != 0 {
        let value: serde_json::Value = serde_json::from_str(run.stderr.trim()).expect("json error");
        assert!(value["error"]["code"].is_string(), "{value}");
        assert_eq!(value["exit_code"], run.code, "{value}");
    }
    run
}

#[test]
fn no_authorization_value_reaches_the_output() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    gate.with(|st| st.echo_authorization = true);
    let file = fx.path("f.txt");
    fs::write(&file, b"x").expect("write");
    let file = file.to_str().expect("utf8");
    for json_flag in [false, true] {
        let out = fx.path("echo.out");
        let out = out.to_str().expect("utf8").to_owned();
        for args in [
            vec!["pod", "get", "x.txt", "-o", out.as_str()],
            vec!["pod", "ls"],
            vec!["pod", "put", "x.txt", file],
            vec!["pod", "rm", "x.txt", "--yes"],
            vec!["pod", "acl", "get", "-o", out.as_str()],
            vec!["export", "-o", "never.tar.zst"],
        ] {
            let mut all = Vec::new();
            if json_flag {
                all.push("--json");
            }
            all.extend(args.iter().copied());
            let run = run(&fx, &gate, &all);
            assert_eq!(
                run.code,
                i32::from(exit::FORBIDDEN),
                "{all:?}: {}",
                run.stderr
            );
            assert!(run.stderr.contains("<redacted>"), "{all:?}: {}", run.stderr);
            let sent: Vec<String> = gate
                .take()
                .into_iter()
                .filter_map(|r| r.authorization)
                .collect();
            assert!(!sent.is_empty(), "{all:?}");
            for auth in sent {
                let token = auth.strip_prefix("Nostr ").expect("scheme").to_owned();
                for text in [&run.stdout, &run.stderr] {
                    assert!(
                        !text.contains(&auth),
                        "{all:?} printed an Authorization value"
                    );
                    assert!(
                        !text.contains(&token),
                        "{all:?} printed an Authorization token"
                    );
                }
            }
        }
    }
    // Joining, where the redeem's value is kept for the resend.
    let gate = StandInGate::start(node());
    let invitation = gate.invite(tenant());
    gate.force(
        "POST",
        "/api/v1/admission/redeem",
        403,
        &json!({"error": {"code": "invitation_refused", "message": "echo {auth}"}}).to_string(),
    );
    gate.with(|st| st.echo_authorization = true);
    let run = run(&fx, &gate, &refs(&join_args(&invitation.to_hex())));
    assert_eq!(
        run.code,
        i32::from(exit::INVITATION_REFUSED),
        "stderr: {}",
        run.stderr
    );
    for auth in gate.take().into_iter().filter_map(|r| r.authorization) {
        assert!(!run.stderr.contains(&auth) && !run.stdout.contains(&auth));
    }
    assert!(
        !fs::exists(fx.path("never.tar.zst")).expect("exists"),
        "no archive on failure"
    );
}

#[test]
fn the_tenant_key_file_is_the_global_key_file() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    let other = key(OTHER_SECRET_HEX).public();
    gate.add_member(other, MemberState::Active);
    let other_key = fx.path("other.nsec");
    write_mode(
        &other_key,
        format!("{}\n", support::nsec(OTHER_SECRET_HEX)).as_bytes(),
        0o600,
    );
    let run = run(
        &fx,
        &gate,
        &["--key-file", other_key.to_str().expect("utf8"), "pod", "ls"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(gate.take()[0].signer, Some(other));
    let connect = gate.connect();
    let flags = fx.run_env(
        "http://127.0.0.1:9",
        &[
            "pod",
            "ls",
            "--origin",
            ORIGIN,
            "--connect",
            &connect,
            "--key-file",
            other_key.to_str().expect("utf8"),
        ],
        &[],
    );
    assert_eq!(
        flags.code, 0,
        "flags work as well as the environment: {}",
        flags.stderr
    );
}

/// A write sent in the first seconds after the gate started is refused 503
/// with `Retry-After`; the client signs a fresh event and sends it again,
/// bounded, and surfaces the error when the gate does not clear.
#[test]
fn a_write_to_a_gate_that_has_just_started_is_retried_with_fresh_signatures() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let file = fx.path("y.txt");
    fs::write(&file, b"hold me").expect("write");
    let file = file.to_str().expect("utf8");
    let put = run(&fx, &gate, &["pod", "put", "y.txt", file]);
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    gate.take();

    // `pod rm` has no busy retries of its own: the start-hold retry is what
    // carries it through two refusals.
    gate.with(|st| {
        st.busy_next = 2;
        st.busy_field = Some(("Stratum-Hold".to_owned(), "start".to_owned()));
    });
    let rm = run(&fx, &gate, &["pod", "rm", "y.txt", "--yes"]);
    assert_eq!(rm.code, 0, "stderr: {}", rm.stderr);
    let requests = gate.take();
    let deletes: Vec<_> = requests.iter().filter(|r| r.method == "DELETE").collect();
    assert_eq!(deletes.len(), 3, "the first try and two retries");
    let ids: std::collections::BTreeSet<_> =
        deletes.iter().filter_map(|r| r.event_id.clone()).collect();
    assert_eq!(ids.len(), 3, "never the same signed event twice");

    // A gate that does not clear: the error surfaces after the bound.
    gate.with(|st| st.busy_next = 50);
    let rm = run(&fx, &gate, &["pod", "rm", "y.txt", "--yes"]);
    assert_eq!(
        rm.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        rm.stderr
    );
    let sent = gate.take().iter().filter(|r| r.method == "DELETE").count();
    assert_eq!(sent, 6, "the first try and five retries");

    // A 503 with `Retry-After` but without the gate's marker (a pod server's,
    // relayed) is not retried by this path: one try, then the error.
    gate.with(|st| {
        st.busy_next = 50;
        st.busy_field = None;
    });
    let rm = run(&fx, &gate, &["pod", "rm", "y.txt", "--yes"]);
    assert_eq!(
        rm.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        rm.stderr
    );
    let sent = gate.take().iter().filter(|r| r.method == "DELETE").count();
    assert_eq!(sent, 1, "no retry without the marker");
}

#[test]
fn a_busy_gate_is_retried_three_times_with_fresh_signatures() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let file = fx.path("x.txt");
    fs::write(&file, b"retry me").expect("write");
    let file = file.to_str().expect("utf8");

    // A relayed 503 can follow a committed write. Retry-After alone
    // must never cause a second PUT, even if that retry would succeed.
    gate.with(|st| st.busy_next = 1);
    let put = run(&fx, &gate, &["pod", "put", "x.txt", file]);
    assert_eq!(
        put.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "{}",
        put.stderr
    );
    assert_eq!(gate.take().len(), 1, "an unmarked PUT is final");

    gate.with(|st| {
        st.busy_field = Some(("Stratum-Busy".to_owned(), "gate".to_owned()));
        st.busy_next = 3;
    });
    let put = run(&fx, &gate, &["pod", "put", "x.txt", file]);
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    assert_eq!(
        put.stderr.matches("the gate is busy (503)").count(),
        3,
        "{}",
        put.stderr
    );
    let requests = gate.take();
    assert_eq!(requests.len(), 4, "the first try and three retries");
    let ids: std::collections::BTreeSet<_> =
        requests.iter().filter_map(|r| r.event_id.clone()).collect();
    assert_eq!(ids.len(), 4, "every retry is signed afresh");
    assert!(requests.iter().all(|r| r.body == b"retry me"));
    assert_clean(&gate);

    gate.with(|st| {
        st.busy_field = Some(("Stratum-Hold".to_owned(), "start".to_owned()));
        st.busy_next = 4;
    });
    let put = run(&fx, &gate, &["pod", "put", "x.txt", file]);
    assert_eq!(
        put.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        put.stderr
    );
    assert_eq!(gate.take().len(), 4, "no more than three retries");

    // A 503 without Retry-After is final, and reads outside export are not
    // retried.
    let pk = tenant().to_hex();
    gate.force(
        "PUT",
        &format!("/pods/{pk}/x.txt"),
        503,
        &json!({"error": {"code": "gate_unavailable", "message": "no lease"}}).to_string(),
    );
    let put = run(&fx, &gate, &["pod", "put", "x.txt", file]);
    assert_eq!(
        put.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        put.stderr
    );
    assert_eq!(gate.take().len(), 1);
    gate.with(|st| {
        st.forced.clear();
        st.busy_next = 1;
    });
    let get = run(&fx, &gate, &["pod", "get", "x.txt"]);
    assert_eq!(
        get.code,
        i32::from(exit::GATE_UNAVAILABLE),
        "stderr: {}",
        get.stderr
    );
}

#[test]
fn gateway_errors_map_to_their_exit_codes() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let path = format!("/pods/{}/x.txt", tenant().to_hex());
    for (code, status, expected) in [
        ("bad_gateway", 502, exit::BAD_GATEWAY),
        ("gateway_timeout", 504, exit::GATEWAY_TIMEOUT),
    ] {
        gate.force(
            "GET",
            &path,
            status,
            &json!({"error": {"code": code, "message": "m"}}).to_string(),
        );
        let run_env = run(&fx, &gate, &["pod", "get", "x.txt"]);
        assert_eq!(
            run_env.code,
            i32::from(expected),
            "{code}: {}",
            run_env.stderr
        );
        gate.force("GET", &path, status, "upstream trouble");
        let bare = run(&fx, &gate, &["pod", "get", "x.txt"]);
        assert_eq!(
            bare.code,
            i32::from(expected),
            "bare {status}: {}",
            bare.stderr
        );
    }
}

/// E3b.11a: a member's client waits `Retry-After` on 429 `rate_limited` and
/// resends with a new signature (new nonce / distinct event ID), at most 5
/// times, then reports the refusal.
#[test]
fn e3b_11a_pod_429_retries_with_fresh_nonce_up_to_five_times() {
    let fx = Fixture::new();
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let file = fx.path("hello.txt");
    std::fs::write(&file, "hello").expect("write");
    let file_str = file.to_str().expect("utf8");

    // 2 refusals with Retry-After: 1 -> waits, sends 3 distinct signed requests
    // and succeeds on the 3rd.
    gate.with(|st| {
        st.rate_limited_next = 2;
        st.rate_limit_retry_after = 1;
    });
    let start = std::time::Instant::now();
    let put = run(&fx, &gate, &["pod", "put", "r.txt", file_str]);
    let elapsed = start.elapsed();
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    assert!(
        elapsed >= std::time::Duration::from_secs(2),
        "honoured Retry-After: 1 twice (elapsed {elapsed:?})"
    );
    let recorded = gate.take();
    assert_eq!(recorded.len(), 3, "1 initial + 2 retries");
    let nonces = nonce_tags(
        recorded
            .iter()
            .map(|r| r.authorization.as_deref().expect("signed")),
    );
    assert_eq!(nonces.len(), 3, "every retry carries a fresh nonce tag");

    // 6 refusals -> 1 initial + 5 retries = 6 attempts total, then reports 429.
    gate.with(|st| {
        st.rate_limited_next = 6;
        st.rate_limit_retry_after = 0;
    });
    let get = run(&fx, &gate, &["pod", "get", "r.txt"]);
    assert_eq!(
        get.code,
        i32::from(exit::TOO_MANY_REQUESTS),
        "stderr: {}",
        get.stderr
    );
    let recorded = gate.take();
    assert_eq!(recorded.len(), 6, "at most 5 retries (6 attempts total)");
    let nonces = nonce_tags(
        recorded
            .iter()
            .map(|r| r.authorization.as_deref().expect("signed")),
    );
    assert_eq!(nonces.len(), 6, "all 6 attempts carry distinct nonce tags");
}

/// Decodes each `Authorization: Nostr <base64 event>` value and returns the
/// set of its `nonce` tag values, asserting that every event carries exactly
/// one `["nonce", <32 lower-case hex>]`. Comparing whole header strings
/// would pass on a fixed nonce, since `created_at` alone differs between
/// signings a second apart.
fn nonce_tags<'a>(auths: impl Iterator<Item = &'a str>) -> std::collections::HashSet<String> {
    use base64::Engine as _;
    auths
        .map(|auth| {
            let token = auth.strip_prefix("Nostr ").expect("Nostr scheme");
            let raw = base64::engine::general_purpose::STANDARD
                .decode(token)
                .expect("base64 event");
            let event: serde_json::Value = serde_json::from_slice(&raw).expect("event json");
            let nonces: Vec<&str> = event["tags"]
                .as_array()
                .expect("tags")
                .iter()
                .filter_map(|tag| {
                    let tag = tag.as_array()?;
                    (tag.first()?.as_str()? == "nonce").then(|| tag.get(1)?.as_str())?
                })
                .collect();
            assert_eq!(nonces.len(), 1, "exactly one nonce tag: {event}");
            let nonce = nonces[0];
            assert!(
                nonce.len() == 32
                    && nonce
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "nonce is 32 lower-case hex: {nonce:?}"
            );
            nonce.to_owned()
        })
        .collect()
}
