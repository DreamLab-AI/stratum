//! Step 3a for the client's administrator commands: `member suspend`,
//! `resume`, `archive`, `remove` and `show` against a fake loopback node
//! that binds operation IDs to action, member and body bytes, as the
//! contract requires (E3a.1, E3a.17, E3a.25), and the new error codes.

mod gate_support;
mod support;

use std::time::{Duration, Instant};

use gate_support::StandInGate;
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, CliError};
use stratum_node_core::{DidNostr, ErrorCode, ASK_THE_OPERATOR};
use support::{
    assert_signed_by_operator, key, lifecycle_member, FakeNode, Fixture, Recorded, Run,
    NODE_SECRET_HEX, OTHER_SECRET_HEX,
};

/// The member acted on.
fn member() -> DidNostr {
    key(OTHER_SECRET_HEX).public()
}

/// A bound node with `member()` in `state`.
fn node_with(state: &str) -> FakeNode {
    let node = FakeNode::start_bound();
    node.with(|st| st.members.push(lifecycle_member(member(), state)));
    node
}

/// The member's state as the fake node now holds it.
fn state_of(node: &FakeNode) -> Json {
    node.with(|st| {
        st.members
            .iter()
            .find(|m| m["did"] == json!(member()))
            .map_or(Json::Null, |m| m["state"].clone())
    })
}

/// The POSTs to member routes, in order.
fn posts(requests: &[Recorded]) -> Vec<&Recorded> {
    requests
        .iter()
        .filter(|r| r.method == "POST" && r.path.starts_with("/api/v1/members/"))
        .collect()
}

fn member_path(action: &str) -> String {
    format!("/api/v1/members/{}/{action}", member().to_hex())
}

fn run(fx: &Fixture, node: &FakeNode, args: &[&str]) -> Run {
    fx.run(&node.url(), args)
}

#[test]
fn e3a_1_suspend_sends_the_core_body_signed_and_reports_enforcement() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    let run = run(
        &fx,
        &node,
        &[
            "member",
            "suspend",
            &did,
            "--yes",
            "--operation-id",
            "sus-1",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains(&format!("{did}: suspended (suspension 1)")),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("enforcement: enforcing"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("directory revision: 41"),
        "{}",
        run.stdout
    );
    assert_eq!(state_of(&node), json!("suspended"));

    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, member_path("suspend"));
    assert_signed_by_operator(sent[0]);
    assert_eq!(
        String::from_utf8(sent[0].body.clone()).expect("utf8"),
        format!(
            r#"{{"node":"{}","operation_id":"sus-1"}}"#,
            key(NODE_SECRET_HEX).public()
        ),
        "exactly core's MemberActionRequest"
    );

    // From a state that cannot be suspended, the node's 409 is shown.
    let run = fx.run(&node.url(), &["member", "suspend", &did, "--yes"]);
    assert_eq!(run.code, i32::from(exit::CONFLICT), "{}", run.stderr);
}

#[test]
fn e3a_1_suspend_without_yes_and_no_terminal_sends_nothing() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    for action in ["suspend", "resume", "archive", "remove"] {
        let run = run(&fx, &node, &["member", action, &did]);
        assert_eq!(
            run.code,
            i32::from(exit::NOT_CONFIRMED),
            "{action}: {}",
            run.stderr
        );
        assert!(
            run.stderr.contains("pass --yes"),
            "{action}: {}",
            run.stderr
        );
    }
    assert!(posts(&node.take()).is_empty(), "nothing was sent");
    assert_eq!(state_of(&node), json!("active"));
}

#[test]
fn e3a_2_suspend_wait_reads_the_member_until_enforced() {
    let fx = Fixture::new();
    let node = node_with("provisioned");
    node.with(|st| st.enforce_after_reads = 2);
    let did = member().to_string();
    // `--wait` with no value, before the positional DID, must not swallow it.
    let run = run(&fx, &node, &["member", "suspend", "--wait", &did, "--yes"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("enforcement: enforced"),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains("waiting up to 330 s"),
        "default wait: {}",
        run.stderr
    );
    let requests = node.take();
    let reads: Vec<&Recorded> = requests
        .iter()
        .filter(|r| r.method == "GET" && r.path == format!("/api/v1/members/{}", member().to_hex()))
        .collect();
    assert_eq!(reads.len(), 3, "two enforcing reads, then enforced");
    for read in &reads {
        assert_signed_by_operator(read);
        assert!(read.body.is_empty(), "the read carries no operation id");
    }
}

#[test]
fn e3a_2_suspend_wait_json_and_timeout() {
    let fx = Fixture::new();
    let node = node_with("active");
    node.with(|st| st.enforce_after_reads = 1_000);
    let did = member().to_string();
    let run = run(
        &fx,
        &node,
        &["member", "suspend", &did, "--wait=1", "--yes"],
    );
    assert_eq!(run.code, i32::from(exit::TIMED_OUT), "{}", run.stderr);
    assert!(
        run.stderr.contains("still enforcing after 1 s"),
        "{}",
        run.stderr
    );

    let node = node_with("active");
    node.with(|st| st.enforce_after_reads = 0);
    let run = run_json(
        &fx,
        &node,
        &["member", "suspend", &did, "--wait=30", "--yes"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let report = run.json();
    assert_eq!(report["state"], "suspended");
    assert_eq!(report["enforcement"], "enforced");
    assert_eq!(report["suspension"], 1);
    assert_eq!(report["did"], json!(member()));
    assert!(report["waited_secs"].is_u64(), "{report}");
}

#[test]
fn e3a_2_a_wait_stops_when_the_member_is_resumed_meanwhile() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    let mut view = lifecycle_member(member(), "active");
    for (name, value) in [
        ("provisioned_at", json!(1_700_000_010)),
        ("suspended_at", Json::Null),
        ("cancelled_at", Json::Null),
        ("removed_at", Json::Null),
        ("enforcement", Json::Null),
        ("over_quota", json!(false)),
        ("pod_bytes", Json::Null),
        ("measured_at", Json::Null),
        ("measurement_ms", Json::Null),
        ("purge_not_before", Json::Null),
        ("archive", Json::Null),
    ] {
        view[name] = value;
    }
    node.force(
        &format!("/api/v1/members/{}", member().to_hex()),
        200,
        &view.to_string(),
    );
    let run = run(
        &fx,
        &node,
        &["member", "suspend", &did, "--wait=60", "--yes"],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(run.stderr.contains("is now active"), "{}", run.stderr);
}

/// R33: a resend of a suspension whose stored answer says `enforced`,
/// after the member was resumed, does not report enforcement: `--wait`
/// reads the member first, finds it active, and refuses.
#[test]
fn e3a_2_a_wait_after_a_stale_enforced_answer_reads_the_member_first() {
    let fx = Fixture::new();
    let node = node_with("active");
    node.with(|st| st.suspend_answer_enforcement = "enforced");
    let did = member().to_string();
    let first = run_json(
        &fx,
        &node,
        &["member", "suspend", &did, "--operation-id", "s-1", "--yes"],
    );
    assert_eq!(first.code, 0, "{}", first.stderr);
    assert_eq!(first.json()["enforcement"], "enforced");
    assert_eq!(
        run(&fx, &node, &["member", "resume", &did, "--yes"]).code,
        0
    );
    node.take();

    let resent = run_json(
        &fx,
        &node,
        &[
            "member",
            "suspend",
            &did,
            "--operation-id",
            "s-1",
            "--wait=30",
            "--yes",
        ],
    );
    assert_eq!(resent.code, i32::from(exit::REFUSED), "{}", resent.stderr);
    assert!(resent.stderr.contains("is now active"), "{}", resent.stderr);
    assert!(
        !resent.stdout.contains("enforced"),
        "no enforcement is reported: {}",
        resent.stdout
    );
    let requests = node.take();
    assert!(
        requests.iter().any(
            |r| r.method == "GET" && r.path == format!("/api/v1/members/{}", member().to_hex())
        ),
        "the member was read after the stored answer"
    );
}

/// R34: each read inside `--wait` is bounded by the time left, so a node
/// that holds the read does not stretch a one-second wait; the wait ends
/// with exit 8, not exit 2 after the 30 s request timeout.
#[test]
fn e3a_2_a_held_read_does_not_outlast_the_wait() {
    let fx = Fixture::new();
    let node = node_with("active");
    node.with(|st| {
        st.enforce_after_reads = 1_000;
        st.stall_member_reads = Some(Duration::from_secs(8));
    });
    let did = member().to_string();
    let started = Instant::now();
    let run = run(
        &fx,
        &node,
        &["member", "suspend", &did, "--wait=1", "--yes"],
    );
    let elapsed = started.elapsed();
    assert_eq!(run.code, i32::from(exit::TIMED_OUT), "{}", run.stderr);
    assert!(
        run.stderr.contains("still enforcing after 1 s"),
        "{}",
        run.stderr
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the held read was cut off with the wait: {elapsed:?}"
    );
}

#[test]
fn e3a_7_resume_returns_the_remembered_state() {
    let fx = Fixture::new();
    for remembered in ["provisioned", "active"] {
        let node = node_with(remembered);
        let did = member().to_string();
        assert_eq!(
            run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
            0
        );
        let run = run(&fx, &node, &["member", "resume", &did, "--yes"]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(
            run.stdout
                .contains(&format!("{did}: resumed, now {remembered}")),
            "{}",
            run.stdout
        );
        assert_eq!(state_of(&node), json!(remembered));
        let requests = node.take();
        let sent = posts(&requests);
        assert_eq!(sent[1].path, member_path("resume"));
        let body: Json = serde_json::from_slice(&sent[1].body).expect("json");
        assert_eq!(
            body.as_object().map(serde_json::Map::len),
            Some(2),
            "node and operation_id only: {body}"
        );
    }
}

#[test]
fn e3a_16_archive_needs_an_enforced_suspension_and_prints_the_reference() {
    let fx = Fixture::new();
    let node = node_with("active");
    node.with(|st| st.enforce_after_reads = 1_000);
    let did = member().to_string();
    assert_eq!(
        run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
        0
    );
    let run1 = run(&fx, &node, &["member", "archive", &did, "--yes"]);
    assert_eq!(run1.code, i32::from(exit::CONFLICT), "{}", run1.stderr);

    node.with(|st| {
        st.enforce_after_reads = 0;
        st.members[0]["enforcement"] = json!("enforced");
    });
    let run2 = run(&fx, &node, &["member", "archive", &did, "--yes"]);
    assert_eq!(run2.code, 0, "{}", run2.stderr);
    let reference = "ab".repeat(32);
    assert!(
        run2.stdout
            .contains(&format!("archive reference: {reference}")),
        "{}",
        run2.stdout
    );
    assert!(run2.stdout.contains("entries: 4 (812 bytes unpacked)"));
}

#[test]
fn e3a_17_remove_requires_an_archive_unless_waived() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    assert_eq!(
        run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
        0
    );
    let refused = run(&fx, &node, &["member", "remove", &did, "--yes"]);
    assert_eq!(
        refused.code,
        i32::from(exit::ARCHIVE_REQUIRED),
        "{}",
        refused.stderr
    );
    assert!(
        refused.stderr.contains("hint:") && refused.stderr.contains("--no-archive"),
        "{}",
        refused.stderr
    );
    assert_eq!(state_of(&node), json!("suspended"));
    let requests = node.take();
    let body: Json = serde_json::from_slice(&posts(&requests)[1].body).expect("json");
    assert_eq!(
        body["require_archive"],
        json!(true),
        "always written: {body}"
    );

    // Without --yes the waiver is stated before anything is sent.
    let unconfirmed = run(&fx, &node, &["member", "remove", &did, "--no-archive"]);
    assert_eq!(unconfirmed.code, i32::from(exit::NOT_CONFIRMED));
    assert!(
        unconfirmed.stderr.contains("WITHOUT an archive"),
        "{}",
        unconfirmed.stderr
    );
    assert!(posts(&node.take()).is_empty());

    let waived = run(
        &fx,
        &node,
        &["member", "remove", &did, "--no-archive", "--yes"],
    );
    assert_eq!(waived.code, 0, "{}", waived.stderr);
    assert!(
        waived.stderr.contains("WITHOUT an archive") && waived.stderr.contains("records who"),
        "{}",
        waived.stderr
    );
    assert!(
        waived.stdout.contains("archive: waived"),
        "{}",
        waived.stdout
    );
    assert!(
        waived.stdout.contains("purge not before: 1702593000"),
        "{}",
        waived.stdout
    );
    assert!(
        waived
            .stdout
            .contains("ACLs that name this key are not changed")
            && waived.stdout.contains("regains whatever access"),
        "{}",
        waived.stdout
    );
    assert_eq!(state_of(&node), json!("removed"));
    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, member_path("remove"));
    let body: Json = serde_json::from_slice(&sent[0].body).expect("json");
    assert_eq!(body["require_archive"], json!(false));
    assert!(
        String::from_utf8_lossy(&sent[0].body).ends_with(r#""require_archive":false}"#),
        "core's field order"
    );
}

#[test]
fn e3a_17_remove_after_an_archive_cites_it_in_json() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    assert_eq!(
        run(
            &fx,
            &node,
            &["member", "suspend", &did, "--wait=30", "--yes"]
        )
        .code,
        0
    );
    assert_eq!(
        run(&fx, &node, &["member", "archive", &did, "--yes"]).code,
        0
    );
    let removed = run_json(&fx, &node, &["member", "remove", &did, "--yes"]);
    assert_eq!(removed.code, 0, "{}", removed.stderr);
    let report = removed.json();
    assert_eq!(report["state"], "removed");
    assert_eq!(report["archive"], json!("ab".repeat(32)));
    assert_eq!(report["archive_waived"], json!(false));
    assert!(report["grants_notice"]
        .as_str()
        .is_some_and(|text| text.contains("regains")));
}

/// R35: the answer must record what the request asked for: a waiver for
/// `--no-archive`, an archive otherwise. Either mismatch is refused.
#[test]
fn e3a_17_an_answer_that_contradicts_the_archive_request_is_refused() {
    let fx = Fixture::new();
    let did = member().to_string();
    for (flags, archive, says) in [
        (&[][..], json!("waived"), "required an archive"),
        (
            &["--no-archive"][..],
            json!("ab".repeat(32)),
            "waived the archive",
        ),
    ] {
        let node = node_with("active");
        assert_eq!(
            run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
            0
        );
        node.force(
            &member_path("remove"),
            200,
            &json!({"state": "removed", "purge_not_before": 1_702_593_000, "archive": archive})
                .to_string(),
        );
        let mut args = vec!["member", "remove", did.as_str(), "--yes"];
        args.extend_from_slice(flags);
        let run = run(&fx, &node, &args);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{flags:?}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(says), "{flags:?}: {}", run.stderr);
        assert!(!run.stdout.contains("removed"), "{flags:?}: {}", run.stdout);
    }
}

#[test]
fn e3a_25_a_resend_sends_identical_bytes_and_another_body_is_refused() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    assert_eq!(
        run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
        0
    );
    node.take();

    // The answer to the first removal is lost after it committed.
    node.with(|st| st.drop_next_lifecycle = Some("remove".to_owned()));
    let lost = run(
        &fx,
        &node,
        &[
            "member",
            "remove",
            &did,
            "--no-archive",
            "--yes",
            "--operation-id",
            "rm-1",
        ],
    );
    assert_eq!(lost.code, i32::from(exit::UNREACHABLE), "{}", lost.stderr);
    assert!(
        lost.stderr
            .contains("pass --operation-id rm-1 --no-archive"),
        "the retry note repeats the waiver: {}",
        lost.stderr
    );

    let resent = run(
        &fx,
        &node,
        &[
            "member",
            "remove",
            &did,
            "--no-archive",
            "--yes",
            "--operation-id",
            "rm-1",
        ],
    );
    assert_eq!(resent.code, 0, "the stored answer: {}", resent.stderr);
    assert!(resent.stdout.contains("archive: waived"));

    let requests = node.take();
    let sent = posts(&requests);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body, sent[1].body, "byte-identical bodies");
    assert_ne!(
        sent[0].header("authorization"),
        sent[1].header("authorization"),
        "each send is signed afresh"
    );

    // The same operation ID with another body (the archive now required)
    // is refused by the node, and the client shows the 409.
    let other = run(
        &fx,
        &node,
        &["member", "remove", &did, "--yes", "--operation-id", "rm-1"],
    );
    assert_eq!(other.code, i32::from(exit::CONFLICT), "{}", other.stderr);
    // So is the same operation ID for another action.
    let other_action = run(
        &fx,
        &node,
        &["member", "resume", &did, "--yes", "--operation-id", "rm-1"],
    );
    assert_eq!(other_action.code, i32::from(exit::CONFLICT));
}

#[test]
fn e3a_25_member_show_reads_the_current_view() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    node.with(|st| st.enforce_after_reads = 1);
    assert_eq!(
        run(&fx, &node, &["member", "suspend", &did, "--yes"]).code,
        0
    );
    let first = run(&fx, &node, &["member", "show", &did]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    for expected in [
        format!("member: {did}"),
        "state: suspended".to_owned(),
        "generation: 1".to_owned(),
        "suspension: 1".to_owned(),
        "enforcement: enforcing".to_owned(),
        "over quota: no".to_owned(),
        "pod size: 4096 bytes, measured at 1700000600 (unix time) in 12 ms".to_owned(),
        "suspended at: 1700000900".to_owned(),
        "purge not before: -".to_owned(),
        "archive: -".to_owned(),
    ] {
        assert!(
            first.stdout.contains(&expected),
            "{expected}: {}",
            first.stdout
        );
    }
    // Never stored: the next read is current.
    let second = run_json(&fx, &node, &["member", "show", &did]);
    assert_eq!(second.code, 0);
    assert_eq!(second.json()["enforcement"], "enforced");
    let requests = node.take();
    let shows: Vec<&Recorded> = requests
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with("/api/v1/members/"))
        .collect();
    assert_eq!(shows.len(), 2);
    for show in shows {
        assert_signed_by_operator(show);
    }

    let unknown = key(NODE_SECRET_HEX).public().to_string();
    let missing = run(&fx, &node, &["member", "show", &unknown]);
    assert_eq!(missing.code, i32::from(exit::NOT_FOUND));
}

#[test]
fn e3a_25_a_view_naming_another_member_is_refused() {
    let fx = Fixture::new();
    let node = node_with("active");
    let mut view = support::lifecycle_member(key(NODE_SECRET_HEX).public(), "active");
    for name in [
        "provisioned_at",
        "suspended_at",
        "cancelled_at",
        "removed_at",
        "enforcement",
        "pod_bytes",
        "measured_at",
        "measurement_ms",
        "purge_not_before",
        "archive",
    ] {
        view[name] = Json::Null;
    }
    view["over_quota"] = json!(false);
    node.force(
        &format!("/api/v1/members/{}", member().to_hex()),
        200,
        &view.to_string(),
    );
    let run = run(&fx, &node, &["member", "show", &member().to_string()]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
}

#[test]
fn e3a_5_suspension_contacts_only_the_loopback_api() {
    // D51: the client sends nothing towards the gate or the pod server, and
    // reads no member key: the fixture holds only the operator's.
    let fx = Fixture::new();
    let node = node_with("active");
    let gate = StandInGate::start(key(NODE_SECRET_HEX).public());
    let did = member().to_string();
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    for args in [
        vec!["member", "suspend", did.as_str(), "--wait=30", "--yes"],
        vec!["member", "show", did.as_str()],
        vec!["member", "resume", did.as_str(), "--yes"],
    ] {
        let run = fx.run_env(&node.url(), &args, &pairs);
        assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
    }
    assert!(gate.take().is_empty(), "the gate saw no request");
    for request in node.take() {
        assert!(
            request.path.starts_with("/api/v1/") || request.path == "/readyz",
            "{}",
            request.path
        );
    }
}

#[test]
fn the_new_error_codes_map_to_their_exit_codes_with_a_hint() {
    let fx = Fixture::new();
    let node = node_with("active");
    let did = member().to_string();
    for (code, status, expected) in [
        ("suspended", 403, exit::SUSPENDED),
        ("archive_required", 409, exit::ARCHIVE_REQUIRED),
        ("pod_data_present", 409, exit::POD_DATA_PRESENT),
        ("gate_unavailable", 503, exit::GATE_UNAVAILABLE),
        ("pod_unavailable", 503, exit::POD_UNAVAILABLE),
        ("runner_unavailable", 503, exit::RUNNER_UNAVAILABLE),
        ("signer_unavailable", 503, exit::SIGNER_UNAVAILABLE),
    ] {
        node.force(
            "/api/v1/invitations",
            status,
            &json!({"error": {"code": code, "message": "m"}}).to_string(),
        );
        let run = fx.run(
            &node.url(),
            &["invite", "create", &did, "--expires-in", "1h"],
        );
        assert_eq!(run.code, i32::from(expected), "{code}: {}", run.stderr);
        assert!(
            run.stderr.contains(&format!("error: {code}: m\nhint: ")),
            "{code}: {}",
            run.stderr
        );
        let run = fx.run(
            &node.url(),
            &["--json", "invite", "create", &did, "--expires-in", "1h"],
        );
        let last = run.stderr.trim().lines().last().unwrap_or("");
        let value: Json = serde_json::from_str(last).expect("json error");
        assert_eq!(value["error"]["code"], code);
        let hint = value["error"]["hint"].as_str().expect("a hint");
        assert!(
            !hint.contains("  ") && !hint.contains('\n'),
            "{code}: the hint is one line with single spaces: {hint:?}"
        );
        assert_eq!(value["exit_code"], expected);
    }
    let run = fx.run(
        &node.url(),
        &[
            "--json",
            "member",
            "show",
            &key(NODE_SECRET_HEX).public().to_string(),
        ],
    );
    let value: Json = serde_json::from_str(run.stderr.trim()).expect("json error");
    assert_eq!(value["error"]["hint"], Json::Null, "no hint for not_found");
}

/// Every `ErrorCode` a person can meet has its own exit code and a hint.
/// The rest are exactly [`exit::JOB_ONLY_CODES`], the answers only a job (on
/// its lease socket) or the controller (from the runner) ever receives: they
/// have no exit code of their own and fall to 21, as plan 3.11 says.
#[test]
fn no_step_3a_error_code_is_unknown_to_the_client() {
    let job_only: std::collections::BTreeSet<&str> = exit::JOB_ONLY_CODES.into_iter().collect();
    assert_eq!(job_only.len(), exit::JOB_ONLY_CODES.len(), "no repeats");
    for code in &job_only {
        assert!(
            ErrorCode::from_code(code).is_some(),
            "{code} is listed as job-only but is not an ErrorCode"
        );
    }
    let mut person_facing = 0;
    for code in ErrorCode::ALL {
        let name = code.as_str();
        let err = CliError::Server {
            status: code.status(),
            code: name.to_owned(),
            message: String::new(),
            details: Vec::new(),
        };
        if job_only.contains(name) {
            assert_eq!(
                exit::for_server_code(name),
                exit::UNKNOWN_SERVER_ERROR,
                "{name} is job-only and falls to 21"
            );
            assert!(err.hint().is_none(), "{name} is job-only and has no hint");
        } else {
            person_facing += 1;
            assert_ne!(
                exit::for_server_code(name),
                exit::UNKNOWN_SERVER_ERROR,
                "{name} reaches a person and needs an exit code"
            );
            let hint = err.hint().unwrap_or_else(|| panic!("{name} has a hint"));
            assert!(
                !hint.contains("  ") && !hint.contains('\n'),
                "{name}: the hint is one line with single spaces: {hint:?}"
            );
        }
    }
    assert_eq!(
        person_facing + job_only.len(),
        ErrorCode::ALL.len(),
        "the two lists together cover every code"
    );
    assert_eq!(person_facing, 22, "suspended, archive_required, pod_data_present, app_forbidden, rate_limited, application_unavailable, image_has_volumes, image_absent, workspace_unavailable, runner_unavailable, signer_unavailable, workspace_present, workspace_in_use, workspace_mismatch, workspace_wipe_incomplete, schedule_too_frequent, schedule_fixed, member_limit, secret_undeclared, secret_invalid, secret_stale, terms_changed");
}

/// A session refused because a host directory the workspace needs is missing
/// (409 `workspace_unavailable`, "...ask the operator") is not about slots, so
/// the client must not tell the member there is no workspace slot; the slot
/// refusals keep their hint.
#[test]
fn a_missing_mount_source_refusal_does_not_get_the_no_slot_hint() {
    let refusal = |message: &str| CliError::Server {
        status: 409,
        code: "workspace_unavailable".to_owned(),
        message: message.to_owned(),
        details: Vec::new(),
    };
    // The controller's wording ends with the shared phrase; the client adds
    // " (retry after N)" on the admission route.
    for message in [
        format!("a host directory this workspace needs does not exist; {ASK_THE_OPERATOR}"),
        format!(
            "the node's shared memory has no directory for you; {ASK_THE_OPERATOR} (retry after 5)"
        ),
    ] {
        let hint = refusal(&message).hint().expect("the refusal has a hint");
        assert!(
            !hint.contains("slot"),
            "{message}: the hint is about slots: {hint}"
        );
    }
    let slot = refusal("no free workspace slot is available").hint();
    assert!(slot.is_some_and(|hint| hint.contains("no workspace slot")));
}

/// Runs with `--json`.
fn run_json(fx: &Fixture, node: &FakeNode, args: &[&str]) -> Run {
    let mut all = vec!["--json"];
    all.extend_from_slice(args);
    fx.run(&node.url(), &all)
}
