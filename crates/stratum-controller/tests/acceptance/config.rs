//! E1.3, E1.4, E1.6: preview, apply and comment preservation.

use std::sync::Barrier;

use serde_json::json;
use stratum_controller::ManualClock;
use stratum_node_config::schema;

use crate::common::{admin, apply, audit_len, bind, head_revision, listing, Server, T0};

fn file_bytes(server: &Server) -> Option<Vec<u8>> {
    std::fs::read(server.state.join("stratum.toml")).ok()
}

/// E1.3: preview returns the diff, change list, classes and errors, and
/// changes no revision, file bytes or audit length, before and after
/// binding.
#[test]
fn e1_3_preview_writes_nothing() {
    let (volume, server) = Server::fresh();
    let body = json!({"base_revision": 0, "changes": [
        {"path": "node.name", "value": "alpha"},
        {"path": "secrets.pod_admin_key_ref", "value": "vault:pod/admin"},
        {"path": "listen.address", "value": "127.0.0.1:7461"}
    ]})
    .to_string();
    let before = (
        head_revision(&server.state),
        file_bytes(&server),
        audit_len(&server.state),
    );
    let resp = server.post("/api/v1/config/preview", body.as_bytes());
    assert_eq!(resp.status, 200, "preview: {}", resp.text());
    let p = resp.json();
    assert_eq!(p["base_revision"], 0, "base revision echoed");
    assert!(
        p["diff"]
            .as_str()
            .is_some_and(|d| d.contains("+name = \"alpha\"")),
        "diff"
    );
    assert!(
        p["diff"]
            .as_str()
            .is_some_and(|d| d.contains("vault:pod/admin")),
        "diff is faithful and shows the reference"
    );
    let changes = p["changes"].as_array().expect("changes");
    let paths: Vec<&str> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
    assert_eq!(
        paths,
        ["node.name", "listen.address", "secrets.pod_admin_key_ref"],
        "schema order"
    );
    assert_eq!(
        changes[2]["new"], "<redacted>",
        "secret reference redacted in the change list"
    );
    assert_eq!(p["strictest_apply_class"], "restart", "strictest class");
    assert_eq!(p["errors"], json!([]), "no errors");
    assert!(
        p["text"]
            .as_str()
            .is_some_and(|t| t.contains("name = \"alpha\"")),
        "text"
    );
    let after = (
        head_revision(&server.state),
        file_bytes(&server),
        audit_len(&server.state),
    );
    assert_eq!(before, after, "nothing written before binding");

    let invalid =
        json!({"base_revision": 0, "changes": [{"path": "limits.max_body_bytes", "value": 1}]})
            .to_string();
    let resp = server.post("/api/v1/config/preview", invalid.as_bytes());
    assert_eq!(resp.status, 200, "invalid preview still previews");
    assert!(
        resp.json()["errors"]
            .as_array()
            .is_some_and(|e| !e.is_empty()),
        "errors listed"
    );

    bind(&server, &volume);
    let before = (
        head_revision(&server.state),
        file_bytes(&server),
        audit_len(&server.state),
    );
    let body = json!({"base_revision": 1, "changes": [{"path": "node.name", "value": "beta"}]})
        .to_string();
    let resp =
        server.send(&server.signed_post(&admin(), "/api/v1/config/preview", body.as_bytes()));
    assert_eq!(resp.status, 200, "administrator preview: {}", resp.text());
    let after = (
        head_revision(&server.state),
        file_bytes(&server),
        audit_len(&server.state),
    );
    assert_eq!(before, after, "nothing written after binding");
}

/// E1.4: a stale base gives 409, an invalid change 422, and the head is
/// unchanged in both.
#[test]
fn e1_4_stale_gives_409_and_invalid_gives_422() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let ok = apply(
        &server,
        &admin(),
        1,
        "a1",
        &json!([{"path": "node.name", "value": "two"}]),
    );
    assert_eq!(ok.status, 200, "apply: {}", ok.text());
    assert_eq!(ok.json()["revision"], 2, "revision 2");
    assert_eq!(ok.json()["strictest_apply_class"], "live", "class");
    assert_eq!(
        ok.json()["restart_required"],
        false,
        "live change needs no restart"
    );
    let len = audit_len(&server.state);

    let stale = apply(
        &server,
        &admin(),
        1,
        "a2",
        &json!([{"path": "node.name", "value": "three"}]),
    );
    assert_eq!(stale.status, 409, "stale: {}", stale.text());
    assert_eq!(stale.code(), "conflict", "stale code");
    let missing = apply(
        &server,
        &admin(),
        9,
        "a3",
        &json!([{"path": "node.name", "value": "x"}]),
    );
    assert_eq!(missing.status, 409, "unknown base");
    let invalid = apply(
        &server,
        &admin(),
        2,
        "a4",
        &json!([{"path": "limits.max_outstanding_challenges", "value": 0}]),
    );
    assert_eq!(invalid.status, 422, "invalid: {}", invalid.text());
    assert_eq!(invalid.code(), "invalid", "invalid code");
    assert!(
        invalid.json()["error"]["errors"][0]["path"] == "limits.max_outstanding_challenges",
        "error names the field: {}",
        invalid.text()
    );
    let unknown = apply(
        &server,
        &admin(),
        2,
        "a5",
        &json!([{"path": "nope.nope", "value": 1}]),
    );
    assert_eq!(unknown.status, 422, "unknown path");
    assert_eq!(head_revision(&server.state), 2, "head unchanged");
    assert_eq!(audit_len(&server.state), len, "audit unchanged");

    let restart = apply(
        &server,
        &admin(),
        2,
        "a6",
        &json!([{"path": "limits.max_body_bytes", "value": 65536}]),
    );
    assert_eq!(
        restart.json()["strictest_apply_class"],
        "restart",
        "restart class"
    );
    assert_eq!(restart.json()["restart_required"], true, "restart required");
    let ready = server.get("/readyz").json();
    assert_eq!(
        (
            ready["head_revision"].as_u64(),
            ready["active_revision"].as_u64()
        ),
        (Some(3), Some(2)),
        "restart change not active yet"
    );
    // A live change on top of a pending restart change does not activate it.
    let live = apply(
        &server,
        &admin(),
        3,
        "a7",
        &json!([{"path": "node.name", "value": "four"}]),
    );
    assert_eq!(
        live.json()["restart_required"],
        true,
        "pending restart still required"
    );
    let clock = server.clock.clone();
    let state_dir = server.state.clone();
    server.stop();
    let server = Server::start(&state_dir, volume.signer_admin(), &clock);
    let ready = server.get("/readyz").json();
    assert_eq!(ready["active_revision"], 4, "head active after restart");
}

/// E1.4: two applies racing on the same base produce exactly one revision.
#[test]
fn e1_4_racing_applies_produce_one_revision() {
    for round in 0..5 {
        let (volume, server) = Server::fresh();
        bind(&server, &volume);
        let ra = server.signed_post(
            &admin(),
            "/api/v1/config/apply",
            &crate::common::apply_body(
                &server,
                1,
                "race-a",
                &json!([{"path": "node.name", "value": "a"}]),
            ),
        );
        let rb = server.signed_post(
            &admin(),
            "/api/v1/config/apply",
            &crate::common::apply_body(
                &server,
                1,
                "race-b",
                &json!([{"path": "node.name", "value": "b"}]),
            ),
        );
        let barrier = Barrier::new(2);
        let (sa, sb) = std::thread::scope(|scope| {
            let ta = scope.spawn(|| {
                barrier.wait();
                server.send(&ra).status
            });
            let tb = scope.spawn(|| {
                barrier.wait();
                server.send(&rb).status
            });
            (ta.join().expect("a"), tb.join().expect("b"))
        });
        let mut statuses = [sa, sb];
        statuses.sort_unstable();
        assert_eq!(
            statuses,
            [200, 409],
            "round {round}: one wins, one is stale"
        );
        assert_eq!(
            head_revision(&server.state),
            2,
            "round {round}: one new revision"
        );
    }
}

/// E1.4 across processes, as Step 3a changes it: a second controller can
/// no longer run on one volume at all. `serve`, `restore` and `purge` share
/// one exclusive lock on the state directory (E3a.18), so the second start
/// is refused, creates nothing, and leaves the first serving. Racing
/// applies on one server are the test above; the store's serialisation
/// across handles is tested in `stratum-store`.
#[test]
fn e1_4_a_second_controller_on_one_volume_is_refused() {
    let (volume, first) = Server::fresh();
    bind(&first, &volume);
    let before = listing(&volume.state);
    let second = Server::try_start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    assert!(
        matches!(second, Err(stratum_controller::BootError::StateLocked(_))),
        "second controller refused: {:?}",
        second.as_ref().err()
    );
    assert_eq!(listing(&volume.state), before, "nothing created");
    let applied = first.signed_post(
        &admin(),
        "/api/v1/config/apply",
        &crate::common::apply_body(
            &first,
            1,
            "x-a",
            &json!([{"path": "node.name", "value": "a"}]),
        ),
    );
    let response = first.send(&applied);
    assert_eq!(response.status, 200, "the first still serves");
    assert_eq!(head_revision(&volume.state), 2, "one new revision");
}

/// E1.6: applying an edit to the commented seed preserves every comment and
/// the key order: the result is the seed with exactly one line changed.
#[test]
fn e1_6_commented_seed_survives_apply() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let config = server
        .send(&server.signed_get(&admin(), "/api/v1/config"))
        .json();
    let rev1 = config["text"].as_str().expect("text").to_owned();
    let seed = schema().seed_text();
    for line in seed.lines().filter(|l| l.starts_with('#')) {
        assert!(
            rev1.contains(line),
            "seed comment kept in revision 1: {line}"
        );
    }
    let resp = apply(
        &server,
        &admin(),
        1,
        "e16",
        &json!([{"path": "limits.max_outstanding_challenges", "value": 8}]),
    );
    assert_eq!(resp.status, 200, "apply: {}", resp.text());
    let config = server
        .send(&server.signed_get(&admin(), "/api/v1/config"))
        .json();
    let rev2 = config["text"].as_str().expect("text");
    let before: Vec<&str> = rev1.lines().collect();
    let after: Vec<&str> = rev2.lines().collect();
    assert_eq!(before.len(), after.len(), "same number of lines");
    let differing: Vec<(&&str, &&str)> =
        before.iter().zip(&after).filter(|(a, b)| a != b).collect();
    assert_eq!(
        differing,
        [(
            &"max_outstanding_challenges = 16",
            &"max_outstanding_challenges = 8"
        )],
        "only the edited line differs"
    );
    let on_disk = std::fs::read_to_string(server.state.join("stratum.toml")).expect("projection");
    assert_eq!(on_disk, rev2, "projection is the head text");
}

/// SJ175 (controller): a configuration change whose `egress.lan_cidrs`
/// covers an address the node host holds is refused at apply, naming the
/// entry, and writes no revision; a range clear of the host's addresses is
/// applied; and with no host address given the check is not made here (the
/// egress service itself fails closed).
#[test]
fn lan_cidrs_overlapping_host_address_refused_at_apply() {
    let volume = crate::common::Volume::new();
    let options = stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
        .with_listen(crate::common::loopback0())
        .with_host_addresses(vec![
            stratum_node_core::Cidr::parse("192.168.10.7/32").unwrap(),
            stratum_node_core::Cidr::parse("fd12:3456::7/128").unwrap(),
        ]);
    let server = Server::try_start_with(options, &ManualClock::new(T0)).expect("starts");
    bind(&server, &volume);
    let before = (head_revision(&server.state), audit_len(&server.state));
    for (round, (n, ranges)) in [
        // The second entry covers the host's IPv4 address.
        (2, json!(["10.0.0.0/8", "192.168.10.0/24"])),
        // A wide range that holds it.
        (1, json!(["192.168.0.0/16"])),
        // The IPv6 address, by a wider range.
        (1, json!(["fd12:3456::/48"])),
    ]
    .into_iter()
    .enumerate()
    {
        let refused = apply(
            &server,
            &admin(),
            1,
            &format!("host-{round}"),
            &json!([{"path": "egress.lan_cidrs", "value": ranges}]),
        );
        assert_eq!(refused.status, 422, "{ranges}: {}", refused.text());
        let text = refused.text();
        assert!(
            text.contains(&format!("entry {n} holds an address of the node's host")),
            "{text}"
        );
        assert!(text.contains("egress.lan_cidrs"), "{text}");
        assert!(
            !text.contains("192.168.10.7"),
            "the host address is not echoed"
        );
    }
    assert_eq!(
        before,
        (head_revision(&server.state), audit_len(&server.state)),
        "nothing was written"
    );
    let clear = apply(
        &server,
        &admin(),
        1,
        "host-clear",
        &json!([{"path": "egress.lan_cidrs", "value": ["192.168.20.0/24"]}]),
    );
    assert_eq!(clear.status, 200, "{}", clear.text());
    drop(server);

    // No host address given: the same range is applied.
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    let any = apply(
        &server,
        &admin(),
        1,
        "host-none",
        &json!([{"path": "egress.lan_cidrs", "value": ["192.168.10.0/24"]}]),
    );
    assert_eq!(any.status, 200, "{}", any.text());
}

/// SJ175 (controller): the first configuration, applied by the claim, is
/// held to the same rule as an applied one: a range that covers a host
/// address is refused, and the node stays unclaimed.
#[test]
fn a_claim_whose_lan_cidrs_cover_a_host_address_is_refused() {
    let volume = crate::common::Volume::new();
    let options = stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
        .with_listen(crate::common::loopback0())
        .with_host_addresses(vec![
            stratum_node_core::Cidr::parse("192.168.10.7/32").unwrap()
        ]);
    let server = Server::try_start_with(options, &ManualClock::new(T0)).expect("starts");
    let token = crate::common::read_token(&server.state);
    let key = admin();
    let mut changes = crate::common::initial_changes(&volume);
    changes
        .as_array_mut()
        .unwrap()
        .push(json!({"path": "egress.lan_cidrs", "value": ["192.168.10.0/24"]}));
    let issued = crate::common::challenge(&server, &key.public(), 0, &changes);
    assert_eq!(issued.status, 200, "challenge: {}", issued.text());
    let claimed = server.send(&crate::common::claim_request(
        &server,
        &key,
        &issued.json(),
        Some(&token),
    ));
    assert_eq!(claimed.status, 422, "claim: {}", claimed.text());
    assert!(
        claimed
            .text()
            .contains("entry 1 holds an address of the node's host"),
        "{}",
        claimed.text()
    );
    assert_eq!(head_revision(&server.state), 0, "nothing was claimed");
    // The refusal comes before anything is written: the bootstrap token is
    // still on disk and the challenge is not spent, so the same claim sent
    // again is refused for the same reason, not as a used challenge.
    assert_eq!(
        crate::common::read_token(&server.state),
        token,
        "the bootstrap token is untouched"
    );
    let again = server.send(&crate::common::claim_request(
        &server,
        &key,
        &issued.json(),
        Some(&token),
    ));
    assert_eq!(again.status, 422, "second claim: {}", again.text());
    assert!(
        again
            .text()
            .contains("entry 1 holds an address of the node's host"),
        "{}",
        again.text()
    );
    assert_eq!(head_revision(&server.state), 0, "still nothing claimed");
}

/// Issue #57: `POST /api/v1/config/preview` checks `egress.lan_cidrs` against
/// the host's own addresses, matching `apply` and `claim`.
#[test]
fn preview_reports_lan_cidrs_overlapping_a_host_address() {
    let volume = crate::common::Volume::new();
    let options = stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
        .with_listen(crate::common::loopback0())
        .with_host_addresses(vec![
            stratum_node_core::Cidr::parse("192.168.10.7/32").unwrap()
        ]);
    let server = Server::try_start_with(options, &ManualClock::new(T0)).expect("starts");
    let body = json!({
        "base_revision": 0,
        "changes": [{"path": "egress.lan_cidrs", "value": ["192.168.10.0/24"]}],
    })
    .to_string();
    let resp = server.post("/api/v1/config/preview", body.as_bytes());
    assert_eq!(resp.status, 200, "preview: {}", resp.text());
    let errors = resp.json()["errors"].as_array().unwrap().clone();
    assert_eq!(errors.len(), 1, "errors: {errors:?}");
    assert_eq!(errors[0]["kind"], "conflict");
    assert_eq!(errors[0]["path"], "egress.lan_cidrs");
    assert_eq!(
        errors[0]["message"],
        "entry 1 holds an address of the node's host"
    );
}
