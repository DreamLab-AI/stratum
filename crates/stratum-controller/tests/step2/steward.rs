//! Forum tier, slice S2: the steward route on `tenant.sock`
//! (`docs/expectations/forum-tier.md`, FT30 to FT41, FT72 and FT73, and
//! FT44 at the controller). A steward, listed in `membership.stewards`, issues
//! invitations within the free capacity; anyone else is refused with one
//! body and nothing is written.

use base64::Engine as _;
use serde_json::{json, Value};
use stratum_node_core::{DidNostr, InvitationId, UnixTime};
use stratum_store::{action, Actor, InvitationState};

use crate::common::{
    active, admin, bind, claim, fresh, invite, key, op, redeem_req, sign, stranger, tenant_a,
    tenant_b, Node, PodStandIn, Req, Start, Volume, ORIGIN, REDEEM,
};

const STEWARD: &str = "/api/v1/steward/invitations";

fn steward() -> stratum_node_core::NostrSecretKey {
    key(0x44)
}

fn second_steward() -> stratum_node_core::NostrSecretKey {
    key(0x55)
}

/// Applies configuration changes as the administrator.
fn apply(node: &Node, changes: &Value) {
    apply_as(node, "apply", changes);
}

/// Applies configuration changes as the administrator under the operation
/// ID `operation`, and returns the answer.
fn apply_as(node: &Node, operation: &str, changes: &Value) -> Value {
    let resp = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        json!({
            "node": node.did.to_string(),
            "operation_id": op(operation),
            "base_revision": node.store().head_revision().expect("head").get(),
            "changes": changes,
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(resp.status, 200, "apply: {}", resp.text());
    resp.json()
}

/// A bound node whose steward is [`steward`].
fn with_steward(extra: &[Value]) -> (Volume, PodStandIn, Node) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    let mut changes = vec![json!({
        "path": "membership.stewards",
        "value": [steward().public().to_hex()],
    })];
    changes.extend_from_slice(extra);
    bind(&node, &volume, &changes);
    (volume, pod, node)
}

fn body(node: &Node, subject: &DidNostr, expires_in: Option<u64>) -> Vec<u8> {
    let mut body = json!({
        "node": node.did.to_string(),
        "operation_id": op("steward"),
        "subject": subject.to_string(),
    });
    if let Some(secs) = expires_in {
        body["expires_in"] = json!(secs);
    }
    body.to_string().into_bytes()
}

fn request(node: &Node, key: &stratum_node_core::NostrSecretKey, body: &[u8]) -> Req {
    node.tenant_req(key, "POST", STEWARD, Some(body))
}

/// Everything a refused steward request must leave alone.
#[derive(Debug, PartialEq, Eq)]
struct Written {
    audit_len: u64,
    invitations: usize,
    replay_rows: i64,
}

fn written(node: &Node) -> Written {
    let replay_rows = rusqlite::Connection::open(node.state.join("stratum.db"))
        .expect("raw")
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .expect("count");
    Written {
        audit_len: node.audit_len(),
        invitations: node.store().invitations().expect("invitations").len(),
        replay_rows,
    }
}

fn last_record(node: &Node) -> stratum_store::AuditEntry {
    let store = node.store();
    let tail = store.audit_checkpoint().expect("tail").sequence();
    store
        .audit_entries(tail, 1)
        .expect("entries")
        .pop()
        .expect("record")
}

/// FT30: with `membership.stewards` empty, every steward request that
/// reaches the controller is 403 `forbidden`, and nothing is written.
#[test]
fn ft30_with_no_stewards_listed_every_request_is_403() {
    let (_volume, _pod, node) = fresh();
    let before = written(&node);
    for signer in [steward(), admin(), stranger()] {
        let resp = node.tenant(&request(
            &node,
            &signer,
            &body(&node, &tenant_a().public(), None),
        ));
        assert_eq!(resp.status, 403, "{}", resp.text());
        assert_eq!(resp.code(), "forbidden", "code");
    }
    assert_eq!(written(&node), before, "nothing written");
}

/// FT31: a steward's request with free capacity is 201 with the
/// invitation, subject, expiry (now plus the steward lifetime), origin,
/// node and join link; the audit record names the steward, `via: steward`.
#[test]
fn ft31_a_steward_issues_an_invitation_with_a_join_link() {
    let (_volume, _pod, node) = with_steward(&[]);
    let subject = tenant_a().public();
    let resp = node.tenant(&request(&node, &steward(), &body(&node, &subject, None)));
    assert_eq!(resp.status, 201, "issued: {}", resp.text());
    let answer = resp.json();
    let invitation = answer["invitation"]
        .as_str()
        .expect("invitation")
        .to_owned();
    assert_eq!(invitation.len(), 32, "16 bytes of hex");
    assert_eq!(answer["subject"], subject.to_string(), "subject");
    assert_eq!(
        answer["expires_at"].as_u64(),
        Some(node.now() + 86_400),
        "a day"
    );
    assert_eq!(answer["origin"], ORIGIN, "origin");
    assert_eq!(answer["node"], node.did.to_string(), "node");
    assert_eq!(
        answer["join_url"],
        format!("{ORIGIN}/#/join/{invitation}"),
        "join link"
    );
    let record = last_record(&node);
    assert_eq!(
        record.record().action(),
        action::INVITATION_ISSUED,
        "action"
    );
    assert_eq!(
        record.record().actor(),
        Actor::Principal(steward().public()),
        "the steward is the actor"
    );
    let detail = record.record().detail();
    assert_eq!(
        detail.get("via").map(String::as_str),
        Some("steward"),
        "via"
    );
    assert_eq!(
        detail.get("target").map(String::as_str),
        Some(invitation.as_str()),
        "target"
    );
    let id: InvitationId = invitation.parse().expect("id");
    let stored = node
        .store()
        .invitations()
        .expect("invitations")
        .into_iter()
        .find(|i| i.id() == id)
        .expect("stored");
    assert_eq!(stored.issuer(), steward().public(), "issuer recorded");
}

/// FT32: the same request again returns the same answer and issues
/// nothing; a re-signed request with the same operation ID and body does
/// too; the same event ID returns the stored answer outside the window.
#[test]
fn ft32_the_same_request_again_returns_the_same_answer() {
    let (_volume, _pod, node) = with_steward(&[]);
    let body = body(&node, &tenant_a().public(), None);
    let req = request(&node, &steward(), &body);
    let first = node.tenant(&req);
    assert_eq!(first.status, 201, "issued: {}", first.text());
    let after = written(&node);
    let again = node.tenant(&req);
    assert_eq!(
        (again.status, again.text()),
        (201, first.text()),
        "same event"
    );
    let resigned = node.tenant(&request(&node, &steward(), &body));
    assert_eq!(
        (resigned.status, resigned.text()),
        (201, first.text()),
        "same operation, re-signed"
    );
    node.clock.advance(600);
    let late = node.tenant(&req);
    assert_eq!(
        (late.status, late.text()),
        (201, first.text()),
        "stored answer outside the signing window"
    );
    assert_eq!(
        written(&node).invitations,
        after.invitations,
        "nothing new issued"
    );
}

/// FT33: a signer not listed, the administrator and a member included, is
/// 403 with one body for all; nothing is written.
#[test]
fn ft33_anyone_not_listed_gets_one_403_body() {
    let (_volume, _pod, node) = with_steward(&[]);
    active(&node, &tenant_a());
    let before = written(&node);
    let mut bodies = Vec::new();
    for signer in [admin(), tenant_a(), stranger(), second_steward()] {
        let resp = node.tenant(&request(
            &node,
            &signer,
            &body(&node, &tenant_b().public(), None),
        ));
        assert_eq!(resp.status, 403, "{}", resp.text());
        bodies.push(resp.text());
    }
    assert!(
        bodies.windows(2).all(|w| w[0] == w[1]),
        "one body: {bodies:?}"
    );
    // The gate's own refusal of a key it does not list carries the same
    // bytes (FT75, `steward::ft75_strangers_cannot_spend_a_stewards_window`).
    assert_eq!(
        bodies[0],
        r#"{"error":{"code":"forbidden","message":"signer is not a steward of this node"}}"#,
        "the body the gate gives too"
    );
    assert_eq!(written(&node), before, "nothing written");
}

/// Re-encodes `authorization` with the event's signature changed.
fn with_broken_signature(authorization: &str) -> String {
    let b64 = authorization.strip_prefix("Nostr ").expect("scheme");
    let engine = base64::engine::general_purpose::STANDARD;
    let mut event: Value =
        serde_json::from_slice(&engine.decode(b64).expect("base64")).expect("json");
    let sig = event["sig"].as_str().expect("sig").to_owned();
    let flipped = if sig.starts_with('0') { "1" } else { "0" };
    event["sig"] = json!(format!("{flipped}{}", &sig[1..]));
    format!("Nostr {}", engine.encode(event.to_string()))
}

/// FT34: a bad signature, another URL, another method in the event, a
/// stale event or a `payload` tag that is not the body's SHA-256 is 401
/// (all signed by the steward, so the steward check does not answer
/// first); nothing is written.
#[test]
fn ft34_a_request_that_does_not_verify_is_401() {
    let (_volume, _pod, node) = with_steward(&[]);
    let before = written(&node);
    let body = body(&node, &tenant_a().public(), None);
    let url = format!("{ORIGIN}{STEWARD}");
    let now = node.now();
    let good = sign(&steward(), "POST", &url, Some(&body), now);
    let other_body = br#"{"other":true}"#;
    for (name, authorization) in [
        ("bad signature", with_broken_signature(&good)),
        (
            "another URL",
            sign(
                &steward(),
                "POST",
                &format!("{ORIGIN}/api/v1/steward/other"),
                Some(&body),
                now,
            ),
        ),
        (
            "the listed origin's URL",
            sign(
                &steward(),
                "POST",
                &format!("https://forum.example{STEWARD}"),
                Some(&body),
                now,
            ),
        ),
        (
            "another method",
            sign(&steward(), "PUT", &url, Some(&body), now),
        ),
        (
            "stale",
            sign(&steward(), "POST", &url, Some(&body), now - 120),
        ),
        (
            "payload mismatch",
            sign(&steward(), "POST", &url, Some(other_body), now),
        ),
    ] {
        let resp = node.tenant(&Req::post(STEWARD, &body).header("Authorization", &authorization));
        assert_eq!(resp.status, 401, "{name}: {}", resp.text());
    }
    let unsigned = node.tenant(&Req::post(STEWARD, &body));
    assert_eq!(unsigned.status, 401, "unsigned");
    assert_eq!(written(&node), before, "nothing written");
}

/// FT35: an unknown body member, a malformed key or another node is 400.
#[test]
fn ft35_a_malformed_body_is_400() {
    let (_volume, _pod, node) = with_steward(&[]);
    let before = written(&node);
    let subject = tenant_a().public().to_string();
    for (name, body) in [
        (
            "unknown member",
            json!({"node": node.did.to_string(), "operation_id": op("s"), "subject": subject, "role": "admin"}),
        ),
        (
            "malformed key",
            json!({"node": node.did.to_string(), "operation_id": op("s"), "subject": "did:nostr:zz"}),
        ),
        (
            "another node",
            json!({"node": tenant_b().public().to_string(), "operation_id": op("s"), "subject": subject}),
        ),
        ("not an object", json!(["x"])),
    ] {
        let resp = node.tenant(&request(&node, &steward(), body.to_string().as_bytes()));
        assert_eq!(resp.status, 400, "{name}: {}", resp.text());
        assert_eq!(resp.code(), "bad_request", "{name}");
    }
    assert_eq!(written(&node), before, "nothing written");
}

/// FT36: `expires_in` above `membership.steward_invitation_ttl_secs` (or
/// below a minute) is 400 and writes nothing; at or below it, honoured.
#[test]
fn ft36_the_lifetime_is_bounded_by_the_steward_ttl() {
    let (_volume, _pod, node) = with_steward(&[json!({
        "path": "membership.steward_invitation_ttl_secs",
        "value": 3600,
    })]);
    let before = written(&node);
    for secs in [3601, 59, 2_592_000] {
        let resp = node.tenant(&request(
            &node,
            &steward(),
            &body(&node, &tenant_a().public(), Some(secs)),
        ));
        assert_eq!(resp.status, 400, "{secs}: {}", resp.text());
    }
    assert_eq!(written(&node), before, "nothing written");
    for (subject, secs) in [(tenant_a(), 3600), (tenant_b(), 60)] {
        let resp = node.tenant(&request(
            &node,
            &steward(),
            &body(&node, &subject.public(), Some(secs)),
        ));
        assert_eq!(resp.status, 201, "{secs}: {}", resp.text());
        assert_eq!(
            resp.json()["expires_at"].as_u64(),
            Some(node.now() + secs),
            "{secs}"
        );
    }
    let resp = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), None),
    ));
    assert_eq!(
        resp.json()["expires_at"].as_u64(),
        Some(node.now() + 3600),
        "default"
    );
}

/// FT37: with invitations disabled, a steward's request is 403
/// `invitations_disabled` and nothing is written.
#[test]
fn ft37_with_invitations_disabled_a_steward_is_refused() {
    let (_volume, _pod, node) = with_steward(&[json!({
        "path": "membership.invitations_enabled",
        "value": false,
    })]);
    let before = written(&node);
    let resp = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(resp.status, 403, "{}", resp.text());
    assert_eq!(resp.code(), "invitations_disabled", "code");
    assert_eq!(written(&node), before, "nothing written");
}

/// FT38: with no free capacity (a member and an outstanding invitation
/// filling `max_tenants`), a steward's request is 409 `no_capacity` and
/// nothing is written; the administrator's own issue still succeeds.
#[test]
fn ft38_no_free_capacity_is_409_and_the_administrator_is_not_held_to_it() {
    let (_volume, _pod, node) =
        with_steward(&[json!({"path": "membership.max_tenants", "value": 2})]);
    active(&node, &tenant_a());
    let outstanding = invite(&node, &tenant_b().public(), None);
    assert_eq!(outstanding.status, 200, "administrator's invitation");
    let before = written(&node);
    let resp = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), None),
    ));
    assert_eq!(resp.status, 409, "{}", resp.text());
    assert_eq!(resp.code(), "no_capacity", "code");
    assert_eq!(written(&node), before, "nothing written");
    let by_admin = invite(&node, &stranger().public(), None);
    assert_eq!(
        by_admin.status,
        200,
        "the administrator is not held: {}",
        by_admin.text()
    );
}

/// FT40, FT72: a steward's invitation for a removed key is refused 409
/// `subject_removed`, decided before the pod data: a removed key whose pod
/// data is still present gets `subject_removed`, not `pod_data_present`.
/// Only the administrator admits the key again. Nothing is written. (The
/// store's `forum_tier::ft72_…` covers a removed key with no pod data and a
/// cancelled key.)
#[test]
fn ft72_a_removed_key_is_409_subject_removed() {
    let (_volume, _pod, node) = crate::e3a_purge::removed(0);
    apply(
        &node,
        &json!([{"path": "membership.stewards", "value": [steward().public().to_hex()]}]),
    );
    let before = written(&node);
    let resp = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(resp.status, 409, "{}", resp.text());
    assert_eq!(resp.code(), "subject_removed", "code");
    assert_eq!(written(&node), before, "nothing written");
}

/// FT73: a steward's invitation for its own key is 403 `self_invitation`,
/// whether or not the steward is a member; one for a key that is a member
/// already is 409 `subject_is_member`. Nothing is written.
#[test]
fn ft73_a_steward_cannot_invite_itself_or_a_member() {
    let (_volume, _pod, node) = with_steward(&[]);
    active(&node, &tenant_a());
    let before = written(&node);
    let own = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &steward().public(), None),
    ));
    assert_eq!(own.status, 403, "{}", own.text());
    assert_eq!(own.code(), "self_invitation", "code");
    let member = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(member.status, 409, "{}", member.text());
    assert_eq!(member.code(), "subject_is_member", "code");
    assert_eq!(written(&node), before, "nothing written");

    // A steward that is a member gets the same answer for its own key.
    active(&node, &steward());
    let own = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &steward().public(), None),
    ));
    assert_eq!(own.status, 403, "{}", own.text());
    assert_eq!(own.code(), "self_invitation", "code");
}

/// FT41: removing a key from `membership.stewards` refuses its next
/// request at once, writing nothing; the invitations it issued stay
/// issued.
#[test]
fn ft41_a_removed_steward_is_refused_and_its_invitations_stay() {
    let (_volume, _pod, node) = with_steward(&[]);
    let resp = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(resp.status, 201, "issued");
    let id: InvitationId = resp.json()["invitation"]
        .as_str()
        .expect("id")
        .parse()
        .expect("id");
    apply(
        &node,
        &json!([{"path": "membership.stewards", "value": []}]),
    );
    let before = written(&node);
    let refused = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_b().public(), None),
    ));
    assert_eq!(refused.status, 403, "{}", refused.text());
    assert_eq!(written(&node), before, "nothing written");
    let invitation = node
        .store()
        .invitations()
        .expect("invitations")
        .into_iter()
        .find(|i| i.id() == id)
        .expect("stored");
    assert_eq!(
        invitation.state(UnixTime::from_secs(node.now())),
        InvitationState::Issued,
        "still issued"
    );
    // And it is still redeemable.
    let redeemed = node.tenant(&redeem_req(&node, &tenant_a(), id));
    assert_eq!(redeemed.status, 200, "redeemed: {}", redeemed.text());
}

/// FT44 (at the controller): a steward's invitation is redeemed through the
/// admission routes as an administrator's is: once, by its subject only,
/// and under the capacity check at redemption.
#[test]
fn ft44_a_stewards_invitation_is_redeemed_as_any_other() {
    let (_volume, _pod, node) =
        with_steward(&[json!({"path": "membership.max_tenants", "value": 2})]);
    let issue = |subject: &DidNostr| -> InvitationId {
        let resp = node.tenant(&request(&node, &steward(), &body(&node, subject, None)));
        assert_eq!(resp.status, 201, "issued: {}", resp.text());
        resp.json()["invitation"]
            .as_str()
            .expect("id")
            .parse()
            .expect("id")
    };
    let for_a = issue(&tenant_a().public());
    let for_b = issue(&tenant_b().public());
    // Another key cannot use A's invitation: the uniform refusal.
    let wrong = node.tenant(&node.tenant_req(
        &stranger(),
        "POST",
        REDEEM,
        Some(&claim(&node.did, &stranger(), for_a)),
    ));
    assert_eq!(wrong.status, 403, "{}", wrong.text());
    assert_eq!(wrong.code(), "invitation_refused", "uniform refusal");
    let redeemed = node.tenant(&redeem_req(&node, &tenant_a(), for_a));
    assert_eq!(redeemed.status, 200, "A redeems: {}", redeemed.text());
    // Once used, it admits no one else.
    let used = node.tenant(&node.tenant_req(
        &stranger(),
        "POST",
        REDEEM,
        Some(&claim(&node.did, &stranger(), for_a)),
    ));
    assert_eq!(used.code(), "invitation_refused", "used: {}", used.text());
    // The node fills before B redeems: an administrator's invitation is
    // not held to free capacity, and its holder takes the last slot.
    let resp = invite(&node, &stranger().public(), None);
    assert_eq!(resp.status, 200, "administrator's invitation");
    let id: InvitationId = resp.json()["invitation"]
        .as_str()
        .expect("id")
        .parse()
        .expect("id");
    let taken = node.tenant(&redeem_req(&node, &stranger(), id));
    assert_eq!(taken.status, 200, "{}", taken.text());
    let full = node.tenant(&redeem_req(&node, &tenant_b(), for_b));
    assert_eq!(full.status, 409, "{}", full.text());
    assert_eq!(
        full.code(),
        "capacity_exhausted",
        "the redemption's own check"
    );
}

/// FT74 (stewards): removing a key from `membership.stewards` refuses its
/// next request at once even when the same apply carries a restart-class
/// change, so the revision is not activated until the restart. A key added
/// in such an apply is not a steward before the restart: until then the
/// stewards are those listed both in the running configuration and in the
/// latest applied revision.
#[test]
fn ft74_a_steward_removed_beside_a_restart_change_is_refused_at_once() {
    let (_volume, _pod, node) = with_steward(&[]);
    let mixed = apply_as(
        &node,
        "mixed-remove",
        &json!([
            {"path": "membership.stewards", "value": [second_steward().public().to_hex()]},
            {"path": "listen.address", "value": "127.0.0.1:7999"},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "not live: {mixed}");
    let refused = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(refused.status, 403, "removed at once: {}", refused.text());
    assert_eq!(refused.code(), "forbidden", "code");
    let added = node.tenant(&request(
        &node,
        &second_steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(
        added.status,
        403,
        "added only at the restart: {}",
        added.text()
    );

    // The latest applied revision decides, not every revision held so far:
    // listing the first steward again, still beside the restart-class
    // change, restores it at once, since the running configuration lists
    // it too; the second steward is dropped from the applied list and stays
    // refused.
    let again = apply_as(
        &node,
        "mixed-restore",
        &json!([{"path": "membership.stewards", "value": [steward().public().to_hex()]}]),
    );
    assert_eq!(again["restart_required"], true, "still not live: {again}");
    let restored = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_b().public(), None),
    ));
    assert_eq!(restored.status, 201, "listed in both: {}", restored.text());
}

/// FT74 (live membership settings, review FT-2 N1): an apply that also
/// carries a restart-class change still makes a stricter
/// `membership.invitations_enabled`, `membership.max_tenants`,
/// `membership.steward_invitation_ttl_secs` or
/// `membership.invitation_ttl_secs` count at once, for the steward route,
/// redemption and the administrator's issue alike: invitations are enabled
/// only while the running configuration and the latest applied revision
/// both enable them, and each limit is the smaller of the two. A refusal
/// writes nothing. A looser value waits for the restart.
#[test]
fn ft74_stricter_live_membership_settings_beside_a_restart_change_count_at_once() {
    let (_volume, _pod, node) =
        with_steward(&[json!({"path": "membership.max_tenants", "value": 3})]);
    active(&node, &tenant_b());
    let issued = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &tenant_a().public(), None),
    ));
    assert_eq!(issued.status, 201, "issued: {}", issued.text());
    let for_a: InvitationId = issued.json()["invitation"]
        .as_str()
        .expect("id")
        .parse()
        .expect("id");

    // Invitations off, beside a restart-class change.
    let mixed = apply_as(
        &node,
        "mixed-closed",
        &json!([
            {"path": "membership.invitations_enabled", "value": false},
            {"path": "listen.address", "value": "127.0.0.1:7999"},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "not live: {mixed}");
    let before = written(&node);
    let refused = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), None),
    ));
    assert_eq!(refused.status, 403, "steward: {}", refused.text());
    assert_eq!(refused.code(), "invitations_disabled", "steward code");
    let closed = node.tenant(&redeem_req(&node, &tenant_a(), for_a));
    assert_eq!(closed.status, 403, "redeem: {}", closed.text());
    assert_eq!(closed.code(), "invitations_disabled", "redeem code");
    assert_eq!(written(&node), before, "nothing written");
    let by_admin = invite(&node, &stranger().public(), None);
    assert_eq!(
        by_admin.code(),
        "invitations_disabled",
        "administrator: {}",
        by_admin.text()
    );

    // Back on, but capacity lowered to the one member: the steward has no
    // free capacity and the invitee no slot.
    let mixed = apply_as(
        &node,
        "mixed-full",
        &json!([
            {"path": "membership.invitations_enabled", "value": true},
            {"path": "membership.max_tenants", "value": 1},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "still held: {mixed}");
    let before = written(&node);
    let full = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), None),
    ));
    assert_eq!(full.status, 409, "steward: {}", full.text());
    assert_eq!(full.code(), "no_capacity", "steward code");
    let no_slot = node.tenant(&redeem_req(&node, &tenant_a(), for_a));
    assert_eq!(no_slot.status, 409, "redeem: {}", no_slot.text());
    assert_eq!(no_slot.code(), "capacity_exhausted", "redeem code");
    assert_eq!(written(&node), before, "nothing written");
    let listed = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(listed.json()["capacity"], 1, "{}", listed.text());

    // Capacity raised past the running value (that waits), lifetimes
    // shortened (that counts at once).
    let mixed = apply_as(
        &node,
        "mixed-short",
        &json!([
            {"path": "membership.max_tenants", "value": 10},
            {"path": "membership.steward_invitation_ttl_secs", "value": 600},
            {"path": "membership.invitation_ttl_secs", "value": 120},
        ]),
    );
    assert_eq!(mixed["restart_required"], true, "still held: {mixed}");
    let listed = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(
        listed.json()["capacity"],
        3,
        "the smaller: {}",
        listed.text()
    );
    let before = written(&node);
    let long = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), Some(601)),
    ));
    assert_eq!(long.status, 400, "steward lifetime: {}", long.text());
    assert_eq!(written(&node), before, "nothing written");
    let short = node.tenant(&request(
        &node,
        &steward(),
        &body(&node, &stranger().public(), None),
    ));
    assert_eq!(short.status, 201, "{}", short.text());
    assert_eq!(
        short.json()["expires_at"].as_u64(),
        Some(node.now() + 600),
        "the steward default is the smaller lifetime"
    );
    let by_admin = invite(&node, &key(0x66).public(), None);
    assert_eq!(by_admin.status, 200, "{}", by_admin.text());
    assert_eq!(
        by_admin.json()["expires_at"].as_u64(),
        Some(node.now() + 120),
        "the administrator's default is the smaller lifetime"
    );
}
