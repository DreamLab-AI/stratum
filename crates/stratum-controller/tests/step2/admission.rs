//! Invitations and admission through the loopback API and `tenant.sock`
//! (E2.1 to E2.5, E2.8's controller half), and route confinement on both
//! sockets.

use serde_json::{json, Value};
use stratum_node_core::{
    admission_notice_v1_sha256, InvitationId, Sha256Digest, ADMISSION_NOTICE_V1,
};
use stratum_store::{action, InvitationState};

use crate::common::{
    admin, admit, bind, claim, claim_with, confirm, fresh, invitation, invite, op, operation_body,
    provisioned, redeem_req, send_unix, stranger, tenant_a, tenant_b, wait_for_state, PodStandIn,
    Req, Start, Volume, OPERATION, ORIGIN, REDEEM,
};

/// Snapshot of everything a refused redemption must leave alone.
#[derive(Debug, PartialEq, Eq)]
struct Effects {
    audit_len: u64,
    members: usize,
    issued: usize,
    slots: u64,
    replay_rows: i64,
}

fn effects(node: &crate::common::Node) -> Effects {
    let store = node.store();
    let replay_rows = rusqlite::Connection::open(node.state.join("stratum.db"))
        .expect("raw")
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .expect("count");
    Effects {
        audit_len: node.audit_len(),
        members: store.members().expect("members").len(),
        issued: store
            .invitations()
            .expect("invitations")
            .iter()
            .filter(|i| {
                i.state(stratum_node_core::UnixTime::from_secs(node.now()))
                    == InvitationState::Issued
            })
            .count(),
        slots: store.slots_used().expect("slots"),
        replay_rows,
    }
}

fn last_record(node: &crate::common::Node) -> stratum_store::AuditEntry {
    let store = node.store();
    let tail = store.audit_checkpoint().expect("tail").sequence();
    store
        .audit_entries(tail, 1)
        .expect("entries")
        .pop()
        .expect("record")
}

/// E2.1: issue (default 7 days, at most 30), list with state, revoke an
/// issued one; each audited with actor, target, operation ID and outcome;
/// disabled invitations refuse issuing and redeeming while members keep
/// working.
#[test]
fn e2_1_invitation_routes() {
    let (volume, _pod, node) = fresh();
    let subject = tenant_a().public();
    let issued = invite(&node, &subject, None);
    assert_eq!(issued.status, 200, "issued: {}", issued.text());
    let body = issued.json();
    assert_eq!(body["subject"], subject.to_string(), "subject");
    assert_eq!(body["origin"], ORIGIN, "origin");
    assert_eq!(body["node"], node.did.to_string(), "node");
    assert_eq!(
        body["expires_at"].as_u64(),
        Some(node.now() + 604_800),
        "default seven days"
    );
    assert_eq!(
        body["invitation"].as_str().map(str::len),
        Some(32),
        "16 bytes hex"
    );
    let record = last_record(&node);
    assert_eq!(
        record.record().action(),
        action::INVITATION_ISSUED,
        "audited"
    );
    assert_eq!(
        record.record().actor(),
        stratum_store::Actor::Principal(admin().public()),
        "actor"
    );
    let detail = record.record().detail();
    assert_eq!(
        detail.get("target").map(String::as_str),
        body["invitation"].as_str(),
        "target"
    );
    assert!(detail.contains_key("operation_id"), "operation id");
    assert_eq!(
        detail.get("outcome").map(String::as_str),
        Some("issued"),
        "outcome"
    );

    let too_long = invite(&node, &subject, Some(2_592_001));
    assert_eq!(too_long.status, 400, "over 30 days: {}", too_long.text());
    let longest = invite(&node, &tenant_b().public(), Some(2_592_000));
    assert_eq!(longest.status, 200, "30 days: {}", longest.text());

    let listed = node.admin_get(&admin(), "/api/v1/invitations");
    assert_eq!(listed.status, 200, "list: {}", listed.text());
    let list = listed.json();
    let entries = list["invitations"].as_array().expect("array");
    assert_eq!(entries.len(), 2, "two invitations");
    assert!(
        entries.iter().all(|e| e["state"] == "issued"),
        "issued: {list}"
    );

    let id = body["invitation"].as_str().expect("id");
    let path = format!("/api/v1/invitations/{id}/revoke");
    let revoked = node.admin_post(&admin(), &path, &operation_body(&node, "revoke"));
    assert_eq!(revoked.status, 200, "revoke: {}", revoked.text());
    assert_eq!(
        revoked.json(),
        json!({"invitation": id, "state": "revoked"}),
        "body"
    );
    let record = last_record(&node);
    assert_eq!(
        record.record().action(),
        action::INVITATION_REVOKED,
        "audited"
    );
    assert_eq!(
        record.record().detail().get("outcome").map(String::as_str),
        Some("revoked"),
        "outcome"
    );
    let again = node.admin_post(&admin(), &path, &operation_body(&node, "revoke"));
    assert_eq!(
        again.status,
        409,
        "only an issued invitation: {}",
        again.text()
    );
    let record = last_record(&node);
    assert_eq!(
        record.record().action(),
        "invitation.revoke_refused",
        "refusal audited"
    );
    assert_eq!(
        record.record().detail().get("outcome").map(String::as_str),
        Some("refused"),
        "outcome"
    );
    assert_eq!(
        record.record().detail().get("target").map(String::as_str),
        Some(id),
        "target"
    );
    assert!(
        record.record().detail().contains_key("operation_id"),
        "operation id"
    );
    let listed = node.admin_get(&admin(), "/api/v1/invitations").json();
    assert!(
        listed["invitations"]
            .as_array()
            .expect("array")
            .iter()
            .any(|e| e["state"] == "revoked"),
        "revoked listed: {listed}"
    );
    // A stranger cannot list or issue.
    assert_eq!(
        node.admin_get(&stranger(), "/api/v1/invitations").status,
        403,
        "list refused"
    );

    // Expired is reported as such.
    let short = invite(&node, &stranger().public(), Some(60));
    assert_eq!(short.status, 200, "short");
    node.clock.advance(61);
    let listed = node.admin_get(&admin(), "/api/v1/invitations").json();
    assert!(
        listed["invitations"]
            .as_array()
            .expect("array")
            .iter()
            .any(|e| e["state"] == "expired"),
        "expired listed: {listed}"
    );

    // Disabled: an active member keeps working; issuing and redeeming are refused.
    let b_invitation: InvitationId = longest.json()["invitation"]
        .as_str()
        .expect("id")
        .parse()
        .expect("parse");
    let apply = json!({
        "node": node.did.to_string(),
        "operation_id": op("apply"),
        "base_revision": 1,
        "changes": [{"path": "membership.invitations_enabled", "value": false}],
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        apply.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
    let refused = invite(&node, &stranger().public(), None);
    assert_eq!(
        (refused.status, refused.code()),
        (403, "invitations_disabled".to_owned()),
        "issue refused"
    );
    let record = last_record(&node);
    assert_eq!(
        record.record().action(),
        "invitation.refused",
        "refusal audited"
    );
    assert_eq!(
        record.record().actor(),
        stratum_store::Actor::Principal(admin().public()),
        "actor"
    );
    let detail = record.record().detail();
    assert_eq!(
        detail.get("target"),
        Some(&stranger().public().to_string()),
        "target"
    );
    assert_eq!(
        detail.get("outcome").map(String::as_str),
        Some("refused"),
        "outcome"
    );
    assert_eq!(
        detail.get("reason").map(String::as_str),
        Some("invitations_disabled"),
        "reason"
    );
    assert!(detail.contains_key("operation_id"), "operation id");
    let before = effects(&node);
    let redeem = node.tenant(&redeem_req(&node, &tenant_b(), b_invitation));
    assert_eq!(
        (redeem.status, redeem.code()),
        (403, "invitations_disabled".to_owned()),
        "redeem refused"
    );
    assert_eq!(effects(&node), before, "nothing changed");
    drop(volume);
}

/// E2.2: one redemption has six effects; a failed one has none. The
/// response carries the operation ID.
#[test]
fn e2_2_redemption_six_effects() {
    let (_volume, pod, node) = fresh();
    // Keep the member reserved: this test is about the redemption alone.
    pod.set(|b| b.fail_next = u32::MAX);
    let id = invitation(&node, &tenant_a().public());
    let before = effects(&node);
    let wrong = claim_with(
        &node.did,
        &tenant_a().public(),
        id,
        Sha256Digest::of(b"another notice"),
    );
    let failed = node.tenant(&node.tenant_req(&tenant_a(), "POST", REDEEM, Some(&wrong)));
    assert_eq!(failed.status, 403, "refused: {}", failed.text());
    assert_eq!(effects(&node), before, "a failed redemption has no effect");

    let redeemed = node.tenant(&redeem_req(&node, &tenant_a(), id));
    assert_eq!(redeemed.status, 200, "redeem: {}", redeemed.text());
    let body = redeemed.json();
    let operation = format!("admission-{id}");
    assert_eq!(body["operation_id"], operation, "operation id");
    assert_eq!(body["did"], tenant_a().public().to_string(), "did");
    assert_eq!(body["state"], "reserved", "state");
    assert_eq!(
        body["pod_url"],
        format!("{ORIGIN}/pods/{}/", tenant_a().public().to_hex()),
        "pod url"
    );
    let after = effects(&node);
    let store = node.store();
    assert_eq!(after.issued, before.issued - 1, "1. invitation consumed");
    assert_eq!(after.slots, before.slots + 1, "2. slot reserved");
    let member = store
        .member(tenant_a().public())
        .expect("read")
        .expect("member");
    assert_eq!(
        member.state().to_string(),
        "reserved",
        "3. membership reserved"
    );
    assert_eq!(
        member.operation_id().as_str(),
        operation,
        "4. operation recorded"
    );
    assert_eq!(
        after.replay_rows,
        before.replay_rows + 1,
        "5. response stored"
    );
    assert_eq!(after.audit_len, before.audit_len + 1, "6. audit record");
}

/// E2.3: each refusal changes nothing; to anyone but the invited identity
/// every invitation refusal is the same status and body; the invited
/// identity learns which of expired, revoked or used applies.
#[test]
fn e2_3_refusals_table() {
    let (_volume, pod, node) = fresh();
    // No provisioning in the background while effects are compared.
    pod.set(|b| b.fail_next = u32::MAX);
    let a = tenant_a();
    let main = invitation(&node, &a.public());
    let expired = invite(&node, &a.public(), Some(60)).json()["invitation"]
        .as_str()
        .expect("id")
        .parse::<InvitationId>()
        .expect("id");
    let revoked = invitation(&node, &a.public());
    let path = format!("/api/v1/invitations/{revoked}/revoke");
    assert_eq!(
        node.admin_post(&admin(), &path, &operation_body(&node, "r"))
            .status,
        200,
        "revoke"
    );
    let used_by_b = invitation(&node, &tenant_b().public());
    assert_eq!(
        node.tenant(&redeem_req(&node, &tenant_b(), used_by_b))
            .status,
        200,
        "b redeems"
    );
    node.clock.advance(61);
    let unknown = InvitationId::from_bytes([0xee; 16]);
    let node_did = node.did;
    let notice = admission_notice_v1_sha256();
    let other_node = stranger().public();

    let uniform = |resp: &crate::common::Resp| (resp.status, resp.text());
    let mut uniform_seen: Option<(u16, String)> = None;
    let signed = |key: &stratum_node_core::NostrSecretKey, body: &[u8]| {
        node.tenant(&node.tenant_req(key, "POST", REDEEM, Some(body)))
    };
    let before = effects(&node);
    // (name, response, expected status, Some(message) for specific / None for uniform)
    let cases: Vec<(&str, crate::common::Resp, u16, Option<&str>)> = vec![
        (
            "another key presents the invitation",
            signed(&stranger(), &claim(&node_did, &stranger(), main)),
            403,
            None,
        ),
        (
            "unknown invitation",
            signed(&stranger(), &claim(&node_did, &stranger(), unknown)),
            403,
            None,
        ),
        (
            "another key presents an expired one",
            signed(&stranger(), &claim(&node_did, &stranger(), expired)),
            403,
            None,
        ),
        (
            "another key presents a used one",
            signed(&stranger(), &claim(&node_did, &stranger(), used_by_b)),
            403,
            None,
        ),
        (
            "expired, to the invitee",
            signed(&a, &claim(&node_did, &a, expired)),
            403,
            Some("invitation has expired"),
        ),
        (
            "revoked, to the invitee",
            signed(&a, &claim(&node_did, &a, revoked)),
            403,
            Some("invitation was revoked"),
        ),
        (
            "claim naming another node",
            signed(&a, &claim_with(&other_node, &a.public(), main, notice)),
            403,
            Some("claim names another node"),
        ),
        (
            "notice hash not the node's",
            signed(
                &a,
                &claim_with(&node_did, &a.public(), main, Sha256Digest::of(b"x")),
            ),
            403,
            Some("claim does not acknowledge this node's notice"),
        ),
        (
            "claim subject is another identity",
            signed(
                &a,
                &claim_with(&node_did, &stranger().public(), main, notice),
            ),
            403,
            Some("claim subject is not the request signer"),
        ),
        (
            "claim with an unknown member",
            signed(
                &a,
                &with_member(&claim(&node_did, &a, main), "extra", json!(1)),
            ),
            400,
            Some("body is not an admission claim"),
        ),
        (
            "claim with a missing member",
            signed(
                &a,
                &without_member(&claim(&node_did, &a, main), "notice_sha256"),
            ),
            400,
            Some("body is not an admission claim"),
        ),
        (
            "URL signed for another origin",
            node.tenant(&{
                let body = claim(&node_did, &a, main);
                let auth = crate::common::sign(
                    &a,
                    "POST",
                    &format!("https://other.example{REDEEM}"),
                    Some(&body),
                    node.now(),
                );
                Req::post(REDEEM, &body).header("Authorization", &auth)
            }),
            401,
            None,
        ),
        (
            "request outside the window",
            node.tenant(&crate::common::tenant_req_at(
                &a,
                "POST",
                REDEEM,
                Some(&claim(&node_did, &a, main)),
                node.now() - 61,
            )),
            401,
            None,
        ),
    ];
    for (name, resp, status, message) in &cases {
        assert_eq!(resp.status, *status, "{name}: {}", resp.text());
        match (message, *status) {
            (Some(text), _) => assert_eq!(resp.json()["error"]["message"], *text, "{name}"),
            (None, 403) => {
                assert_eq!(resp.code(), "invitation_refused", "{name}");
                let seen = uniform(resp);
                if let Some(first) = &uniform_seen {
                    assert_eq!(&seen, first, "{name}: uniform status and body");
                } else {
                    uniform_seen = Some(seen);
                }
            }
            _ => {}
        }
        assert_eq!(effects(&node), before, "{name}: nothing changed");
    }
    // A used invitation, presented by its own invitee under a fresh request.
    let b_again = node.tenant(&redeem_req(&node, &tenant_b(), used_by_b));
    assert_eq!(
        b_again.status,
        200,
        "b is already a member: {}",
        b_again.text()
    );
    let c_invited = invitation(&node, &stranger().public());
    assert_eq!(
        node.tenant(&redeem_req(&node, &stranger(), c_invited))
            .status,
        200,
        "c redeems"
    );
    let cancel = format!("/api/v1/members/{}/cancel", stranger().public().to_hex());
    assert_eq!(
        node.admin_post(&admin(), &cancel, &operation_body(&node, "c"))
            .status,
        200,
        "cancel"
    );
    // A new second, so this is a new event rather than a resend of the first.
    node.clock.advance(1);
    // Step 3a supersedes Step 2 here: a cancelled key may be admitted again
    // under a new invitation, so presenting its used one is refused as used.
    let used = node.tenant(&redeem_req(&node, &stranger(), c_invited));
    assert_eq!(
        used.status,
        403,
        "a cancelled identity's used invitation is refused: {}",
        used.text()
    );
    assert_eq!(
        used.json()["error"]["code"],
        "invitation_refused",
        "refused"
    );
}

fn with_member(bytes: &[u8], name: &str, value: Value) -> Vec<u8> {
    let mut object: serde_json::Map<String, Value> = serde_json::from_slice(bytes).expect("claim");
    object.insert(name.to_owned(), value);
    serde_json::to_vec(&object).expect("encode")
}

fn without_member(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut object: serde_json::Map<String, Value> = serde_json::from_slice(bytes).expect("claim");
    object.remove(name);
    serde_json::to_vec(&object).expect("encode")
}

/// E2.5: a resend of the identical request returns the stored response,
/// even after the clock window; a different valid redemption by an identity
/// that already holds a membership returns that membership's operation and
/// consumes nothing. (This is also how the invited identity meets its own
/// used invitation through the socket: it holds the membership that used
/// it. The store test covers the typed `AlreadyRedeemed` refusal.)
#[test]
fn e2_5_resend_after_window_and_second_redemption() {
    let (_volume, pod, node) = fresh();
    // No provisioning in the background while the audit length is compared.
    pod.set(|b| b.fail_next = u32::MAX);
    let id = invitation(&node, &tenant_a().public());
    let request = redeem_req(&node, &tenant_a(), id);
    let first = node.tenant(&request);
    assert_eq!(first.status, 200, "first: {}", first.text());
    let audit = node.audit_len();
    node.clock.advance(120);
    let resend = node.tenant(&request);
    assert_eq!(
        resend.status,
        200,
        "resend after the window: {}",
        resend.text()
    );
    assert_eq!(resend.body, first.body, "same response");
    assert_eq!(node.audit_len(), audit, "nothing appended");

    let second_id = invitation(&node, &tenant_a().public());
    let before = effects(&node);
    let second = node.tenant(&redeem_req(&node, &tenant_a(), second_id));
    assert_eq!(second.status, 200, "second redemption: {}", second.text());
    assert_eq!(
        second.json()["operation_id"],
        first.json()["operation_id"],
        "same operation"
    );
    assert_eq!(effects(&node), before, "consumes nothing");
}

/// E2.4: two redemptions racing for the last slot through the socket yield
/// one membership; the loser gets 409 `capacity_exhausted` and its
/// invitation is still issued. Run many times.
#[test]
fn e2_4_capacity_race_through_the_socket() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({"path": "membership.max_tenants", "value": 10_000})],
    );
    for round in 0..15u8 {
        let x = crate::common::key(0x40 + round * 2);
        let y = crate::common::key(0x41 + round * 2);
        let used = node.store().slots_used().expect("slots");
        let apply = json!({
            "node": node.did.to_string(),
            "operation_id": op("cap"),
            "base_revision": node.store().head_revision().expect("head").get(),
            "changes": [{"path": "membership.max_tenants", "value": used + 1}],
        });
        let applied = node.admin_post(
            &admin(),
            "/api/v1/config/apply",
            apply.to_string().as_bytes(),
        );
        assert_eq!(applied.status, 200, "apply: {}", applied.text());
        let ix = invitation(&node, &x.public());
        let iy = invitation(&node, &y.public());
        let rx = redeem_req(&node, &x, ix);
        let ry = redeem_req(&node, &y, iy);
        let sock = node.tenant.clone();
        let sock2 = node.tenant.clone();
        let tx = std::thread::spawn(move || send_unix(&sock, &rx));
        let ty = std::thread::spawn(move || send_unix(&sock2, &ry));
        let results = [tx.join().expect("x"), ty.join().expect("y")];
        let won = results.iter().filter(|r| r.status == 200).count();
        let lost: Vec<_> = results.iter().filter(|r| r.status == 409).collect();
        assert_eq!(won, 1, "round {round}: one winner");
        assert_eq!(lost.len(), 1, "round {round}: one loser");
        assert_eq!(lost[0].code(), "capacity_exhausted", "round {round}: code");
        let store = node.store();
        let loser = if store.member(x.public()).expect("read").is_some() {
            iy
        } else {
            ix
        };
        assert_eq!(
            store
                .invitation(loser)
                .expect("read")
                .expect("present")
                .state(stratum_node_core::UnixTime::from_secs(node.now())),
            InvitationState::Issued,
            "round {round}: the loser's invitation is still issued"
        );
    }
}

/// E2.8 (controller half): confirming before `provisioned` is 409; after
/// provisioning it activates; confirming twice is harmless; a tenant reads
/// only their own operation.
#[test]
fn e2_8_confirm_and_operation() {
    let (_volume, pod, node) = fresh();
    pod.set(|b| b.fail_next = 1_000_000);
    let admitted = admit(&node, &tenant_a());
    let operation = admitted["operation_id"]
        .as_str()
        .expect("operation")
        .to_owned();
    let early = confirm(&node, &tenant_a(), &operation);
    assert_eq!(early.status, 409, "before provisioned: {}", early.text());
    pod.set(|b| b.fail_next = 0);
    wait_for_state(&node, &tenant_a().public(), "provisioned");

    let own = node.tenant(&node.tenant_req(&tenant_a(), "GET", OPERATION, None));
    assert_eq!(own.status, 200, "own operation: {}", own.text());
    assert_eq!(own.json()["operation_id"], operation.as_str(), "operation");
    assert_eq!(own.json()["state"], "provisioned", "state");
    let other = provisioned(&node, &tenant_b());
    let b_view = node.tenant(&node.tenant_req(&tenant_b(), "GET", OPERATION, None));
    assert_eq!(
        b_view.json()["operation_id"],
        other.as_str(),
        "b sees only its own"
    );
    let c_view = node.tenant(&node.tenant_req(&stranger(), "GET", OPERATION, None));
    assert_eq!(
        c_view.status,
        403,
        "a non-member reads nothing: {}",
        c_view.text()
    );
    let crossed = confirm(&node, &tenant_b(), &operation);
    assert_eq!(
        crossed.status,
        409,
        "b cannot confirm with a's operation: {}",
        crossed.text()
    );

    let audit = node.audit_len();
    let first = confirm(&node, &tenant_a(), &operation);
    assert_eq!(first.status, 200, "confirm: {}", first.text());
    assert_eq!(first.json()["state"], "active", "active");
    let second = confirm(&node, &tenant_a(), &operation);
    assert_eq!(second.status, 200, "harmless: {}", second.text());
    assert_eq!(second.json(), first.json(), "same body");
    assert_eq!(node.audit_len(), audit + 1, "one activation record");
}

/// The notice route is static and creates no state; each socket serves its
/// own routes only, and the loopback API serves none of them.
#[test]
fn sockets_serve_only_their_routes() {
    let (_volume, _pod, node) = fresh();
    let before = node.audit_len();
    let notice = node.tenant(&Req::get("/api/v1/admission/notice"));
    assert_eq!(notice.status, 200, "notice: {}", notice.text());
    let body = notice.json();
    assert_eq!(body["node"], node.did.to_string(), "node");
    assert_eq!(body["origin"], ORIGIN, "origin");
    assert_eq!(body["notice"], ADMISSION_NOTICE_V1, "notice");
    assert_eq!(
        body["notice_sha256"],
        admission_notice_v1_sha256().to_hex(),
        "digest"
    );
    assert_eq!(node.audit_len(), before, "no state");
    assert_eq!(
        notice.header("x-content-type-options"),
        Some("nosniff"),
        "security headers"
    );

    for path in [
        "/api/v1/invitations",
        "/api/v1/members",
        "/readyz",
        "/internal/v1/directory",
        "/api/v1/backup",
    ] {
        assert_eq!(
            node.tenant(&Req::get(path)).status,
            404,
            "tenant.sock {path}"
        );
    }
    for path in ["/api/v1/admission/notice", "/api/v1/members", "/readyz"] {
        assert_eq!(
            crate::common::send_unix(&node.gate, &Req::get(path)).status,
            404,
            "gate.sock {path}"
        );
    }
    for path in ["/api/v1/admission/notice", "/internal/v1/directory"] {
        assert_eq!(node.admin(Req::get(path)).status, 404, "loopback {path}");
    }
    assert_eq!(
        node.tenant(&Req::new("PUT", "/api/v1/admission/notice"))
            .status,
        404,
        "other methods"
    );
}
