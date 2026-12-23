//! E2.27 for the administrator: `invite create|list|revoke` and
//! `member list|repair|cancel` against the fake node's loopback API.

mod support;

use serde_json::json;
use stratum_node_cli::exit;
use stratum_node_core::DidNostr;
use support::{assert_signed_by_operator, key, FakeNode, Fixture, Reflect, OTHER_SECRET_HEX};

fn invitee() -> DidNostr {
    key(OTHER_SECRET_HEX).public()
}

#[test]
fn invite_create_uses_the_configured_lifetime_and_prints_the_join_line() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    let run = fx.run(&node.url(), &["invite", "create", &did]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = node.take();
    let lines: Vec<String> = requests.iter().map(|r| r.request_line.clone()).collect();
    assert_eq!(
        lines,
        vec![
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/invitations HTTP/1.1",
        ]
    );
    assert_signed_by_operator(&requests[1]);
    assert_signed_by_operator(&requests[2]);
    let body: serde_json::Value = serde_json::from_slice(&requests[2].body).expect("json");
    assert_eq!(body["node"], json!(node.did()));
    assert_eq!(body["subject"], did);
    assert_eq!(
        body["expires_in"], 604_800,
        "membership.invitation_ttl_secs default"
    );
    assert!(body["operation_id"]
        .as_str()
        .expect("op")
        .starts_with("op-"));
    let expected = format!(
        "stratum join --invitation {:032x} --node {} --origin https://stratum.test --connect 127.0.0.1:7461",
        1,
        node.did()
    );
    assert!(run.stdout.contains(&expected), "{}", run.stdout);
    assert!(
        run.stdout.contains(&format!("subject: {did}")),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("origin: https://stratum.test"),
        "{}",
        run.stdout
    );
}

/// D22: the node cannot see its hub, so admitting a member prints the exact
/// host command that checks it, with the node's `membership.max_tenants`
/// when the CLI read it, on standard error (never in the JSON).
#[test]
fn invite_create_prints_the_d22_hub_check_command() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    let run = fx.run(&node.url(), &["invite", "create", &did]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stderr
            .contains("stratum-hub --check --config /etc/stratum/hub.toml --max-tenants 8"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("D22"), "{}", run.stderr);
    assert!(!run.stdout.contains("stratum-hub"), "{}", run.stdout);
    let run = fx.run(
        &node.url(),
        &["--json", "invite", "create", &did, "--expires-in", "2d"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains(
            "stratum-hub --check --config /etc/stratum/hub.toml --max-tenants <membership.max_tenants>"
        ),
        "{}",
        run.stderr
    );
    assert!(
        run.json().get("hub_check").is_none(),
        "the JSON is unchanged"
    );
}

#[test]
fn invite_create_json_and_explicit_lifetime() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    let run = fx.run(
        &node.url(),
        &[
            "--json",
            "invite",
            "create",
            &did,
            "--expires-in",
            "2d",
            "--connect",
            "127.0.0.1:9461",
            "--expect-node",
            &node.did().to_string(),
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    assert_eq!(value["subject"], did);
    assert_eq!(value["node"], json!(node.did()));
    assert_eq!(value["origin"], "https://stratum.test");
    assert_eq!(value["invitation"], format!("{:032x}", 1));
    assert!(value["expires_at"].as_u64().is_some());
    assert!(value["operation_id"].as_str().is_some());
    assert!(value["join_command"]
        .as_str()
        .expect("line")
        .ends_with("--connect 127.0.0.1:9461"));
    let requests = node.take();
    assert!(
        requests.iter().all(|r| r.path != "/api/v1/config"),
        "no config read"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&requests.last().expect("post").body).expect("json");
    assert_eq!(body["expires_in"], 172_800);
}

#[test]
fn invite_create_refuses_bad_lifetimes_and_wrong_nodes_locally() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    for lifetime in ["31d", "0", "1w"] {
        let run = fx.run(
            &node.url(),
            &["invite", "create", &did, "--expires-in", lifetime],
        );
        assert_eq!(
            run.code,
            i32::from(exit::USAGE),
            "{lifetime}: {}",
            run.stderr
        );
    }
    assert!(node.take().is_empty(), "nothing sent");
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let run = fx.run(
        &node.url(),
        &["invite", "create", &did, "--expect-node", &other],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert_eq!(node.take().len(), 1, "only /readyz");
}

#[test]
fn invite_list_and_revoke() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    assert_eq!(fx.run(&node.url(), &["invite", "create", &did]).code, 0);
    let list = fx.run(&node.url(), &["invite", "list"]);
    assert_eq!(list.code, 0, "stderr: {}", list.stderr);
    let id = format!("{:032x}", 1);
    assert!(
        list.stdout.contains(&id) && list.stdout.contains("issued"),
        "{}",
        list.stdout
    );
    let revoke = fx.run(&node.url(), &["--json", "invite", "revoke", &id]);
    assert_eq!(revoke.code, 0, "stderr: {}", revoke.stderr);
    let value = revoke.json();
    assert_eq!(value["invitation"], id);
    assert_eq!(value["state"], "revoked");
    let list = fx.run(&node.url(), &["--json", "invite", "list"]);
    assert_eq!(list.json()["invitations"][0]["state"], "revoked");
    let bad = fx.run(&node.url(), &["invite", "revoke", "not-hex"]);
    assert_eq!(bad.code, i32::from(exit::USAGE));
}

#[test]
fn member_list_repair_and_cancel() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee();
    node.with(|st| {
        st.members.push(json!({
            "did": did, "state": "reserved", "pod_url": "", "operation_id": "op-1",
            "reserved_at": 1_700_000_000, "activated_at": null, "last_error": "pod server unreachable",
        }));
    });
    let list = fx.run(&node.url(), &["member", "list"]);
    assert_eq!(list.code, 0, "stderr: {}", list.stderr);
    assert!(
        list.stdout.contains("capacity: 1 of 8 used"),
        "{}",
        list.stdout
    );
    assert!(
        list.stdout.contains("last error: pod server unreachable"),
        "{}",
        list.stdout
    );
    let json_list = fx.run(&node.url(), &["--json", "member", "list"]);
    assert_eq!(json_list.json()["members"][0]["state"], "reserved");

    let did_text = did.to_string();
    for action in ["repair", "cancel"] {
        let unconfirmed = fx.run(&node.url(), &["member", action, &did_text]);
        assert_eq!(
            unconfirmed.code,
            i32::from(exit::NOT_CONFIRMED),
            "{action} asks first"
        );
        let requests = node.take();
        assert!(
            requests.iter().all(|r| r.method != "POST"),
            "{action}: nothing sent"
        );
    }
    let repair = fx.run(&node.url(), &["member", "repair", &did_text, "--yes"]);
    assert_eq!(repair.code, 0, "stderr: {}", repair.stderr);
    let post = node.take().pop().expect("post");
    assert_eq!(
        post.path,
        format!("/api/v1/members/{}/repair", did.to_hex())
    );
    assert_signed_by_operator(&post);
    let cancel = fx.run(
        &node.url(),
        &["--json", "member", "cancel", &did_text, "-y"],
    );
    assert_eq!(cancel.code, 0, "stderr: {}", cancel.stderr);
    let value = cancel.json();
    assert_eq!(value["did"], did_text);
    assert_eq!(value["state"], "cancelled");
    assert!(value["operation_id"].as_str().is_some());
}

#[test]
fn membership_errors_map_to_their_exit_codes() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = invitee().to_string();
    for (code, status, expected) in [
        ("invitations_disabled", 403, exit::INVITATIONS_DISABLED),
        ("capacity_exhausted", 409, exit::CAPACITY_EXHAUSTED),
        ("gate_unavailable", 503, exit::GATE_UNAVAILABLE),
        ("conflict", 409, exit::CONFLICT),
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
    }
}

#[test]
fn no_authorization_value_reaches_the_output() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.reflect = Reflect::Authorization);
    let did = invitee().to_string();
    for json_flag in [false, true] {
        for args in [
            vec!["invite", "create", did.as_str(), "--expires-in", "1h"],
            vec!["invite", "list"],
            vec!["invite", "revoke", "00000000000000000000000000000001"],
            vec!["member", "list"],
            vec!["member", "repair", did.as_str(), "--yes"],
            vec!["member", "cancel", did.as_str(), "--yes"],
        ] {
            let mut all = Vec::new();
            if json_flag {
                all.push("--json");
            }
            all.extend(args.iter().copied());
            let run = fx.run(&node.url(), &all);
            assert_eq!(
                run.code,
                i32::from(exit::FORBIDDEN),
                "{all:?}: {}",
                run.stderr
            );
            assert!(run.stderr.contains("<redacted>"), "{all:?}: {}", run.stderr);
            let sent: Vec<String> = node
                .take()
                .iter()
                .filter_map(|r| r.header("authorization").map(str::to_owned))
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
}
