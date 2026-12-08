//! The grant routes on `tenant.sock`: MG1 to MG7 and MG9.

use serde_json::{json, Value};
use stratum_node_core::{
    verify_request, ExpectedRequest, RequestPolicy, UnixTime, UnverifiedRequest,
    DEFAULT_FEDERATION_KIND, MAX_MEMORY_GRANTS_PER_MEMBER, MEMORY_REQUEST_KIND,
};

use crate::common::{active, admin, key, operation_body, stranger, tenant_a, tenant_b, ORIGIN};
use crate::support::{
    add_peer, create_grant, grant_body, granted, grantee, peer, revoke, tenant_get, trusted_peer,
    withdraw_peer, GrantNode, Grants, MEMORY_KINDS,
};

const GRANTS: &str = "/api/v1/memory/grants";

/// How many grants tenant A has made, live or revoked.
fn grant_count(node: &crate::common::Node) -> usize {
    node.store()
        .memory_grants(tenant_a().public(), 64)
        .expect("list")
        .len()
}

fn member_action(node: &crate::common::Node, did: &str, action: &str) -> crate::common::Resp {
    node.admin_post(
        &admin(),
        &format!("/api/v1/members/{did}/{action}"),
        &operation_body(node, action),
    )
}

/// MG1: an active member's signed grant naming a trusted peer creates one
/// grant whose identifier is the request's event ID; the stored header and
/// body verify again at the event's own time, and the grantor is the
/// signer.
#[test]
fn mg1_a_signed_grant_is_stored_under_its_event_id_and_verifies_again() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());
    let body = grant_body(
        node,
        peer(),
        grantee().public(),
        &["notes", "plans", "notes"],
    );
    let text = body.to_string();
    let req = node.tenant_req(&tenant_a(), "POST", GRANTS, Some(text.as_bytes()));
    let authorization = req
        .headers
        .iter()
        .find(|(name, _)| name == "Authorization")
        .map(|(_, value)| value.clone())
        .expect("signed");
    // The manual clock does not move: the event's own time is the node's.
    let signed_at = UnixTime::from_secs(node.now());
    let made = node.tenant(&req);
    assert_eq!(made.status, 200, "grant: {}", made.text());
    let view = made.json();

    let event = UnverifiedRequest::parse(&authorization, &RequestPolicy::new())
        .expect("header parses")
        .claimed_event_id();
    assert_eq!(
        view["grant_id"],
        event.to_hex(),
        "the identifier is the event ID"
    );
    assert_eq!(
        view["grantor"],
        tenant_a().public().to_string(),
        "the signer"
    );
    assert_eq!(
        view["namespaces"],
        json!(["notes", "plans"]),
        "sorted, each once"
    );
    assert_eq!(view["state"], "active");
    assert!(
        view.get("authorization").is_none(),
        "the view holds no header"
    );

    let stored = node
        .store()
        .memory_grant(event)
        .expect("read")
        .expect("one grant");
    assert_eq!(stored.request_body, text, "the exact body");
    let url = format!("{ORIGIN}{GRANTS}");
    let again = verify_request(
        &stored.authorization,
        &ExpectedRequest::new("POST", &url, Some(stored.request_body.as_bytes())),
        UnixTime::from_secs(node.now() + 3600),
        &RequestPolicy::new(),
    );
    assert!(again.is_err(), "positive control: stale an hour later");
    let verified = verify_request(
        &stored.authorization,
        &ExpectedRequest::new("POST", &url, Some(stored.request_body.as_bytes())),
        signed_at,
        &RequestPolicy::new(),
    )
    .expect("verifies at its own time");
    assert_eq!(verified.signer(), tenant_a().public());
    assert_eq!(
        node.store()
            .memory_grants(tenant_a().public(), 64)
            .expect("list")
            .len(),
        1,
        "one grant"
    );
}

/// MG2: the grantor is the signer, a body cannot name another member, and
/// a suspended or non-member signer is refused before any stored response
/// is looked up.
#[test]
fn mg2_the_grantor_is_the_signer_and_a_suspended_or_unknown_signer_is_refused() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());

    let mut named = grant_body(node, peer(), grantee().public(), &["notes"]);
    named["grantor"] = json!(tenant_b().public().to_string());
    let refused = create_grant(node, &tenant_a(), &named);
    assert_eq!(refused.status, 400, "a grantor member: {}", refused.text());

    let stranger_made = create_grant(
        node,
        &stranger(),
        &grant_body(node, peer(), grantee().public(), &["notes"]),
    );
    assert_eq!(stranger_made.status, 403, "{}", stranger_made.text());

    // A request that succeeded, sent again once the signer is suspended,
    // is refused, not answered from the replay table.
    let body = grant_body(node, peer(), grantee().public(), &["notes"]).to_string();
    let req = node.tenant_req(&tenant_a(), "POST", GRANTS, Some(body.as_bytes()));
    let first = node.tenant(&req);
    assert_eq!(first.status, 200, "positive control: {}", first.text());
    let resend = node.tenant(&req);
    assert_eq!(resend.status, 200, "an active member's resend is stored");
    assert_eq!(resend.json(), first.json());
    let suspended = member_action(node, &tenant_a().public().to_hex(), "suspend");
    assert_eq!(suspended.status, 200, "suspend: {}", suspended.text());
    let after = node.tenant(&req);
    assert_eq!(after.status, 403, "{}", after.text());
    assert_eq!(after.code(), "suspended");
    let fresh = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, peer(), grantee().public(), &["other"]),
    );
    assert_eq!(fresh.code(), "suspended");
    assert_eq!(
        node.store()
            .memory_grants(tenant_a().public(), 64)
            .expect("list")
            .len(),
        1,
        "only the first grant"
    );
}

/// MG3: a peer that is unknown, withdrawn, not `both`, or lacks either
/// memory kind is refused with one status and one message.
#[test]
fn mg3_an_ineligible_peer_is_refused_with_one_status_and_one_message() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    let unknown = key(0x60).public();
    let withdrawn = key(0x61).public();
    let inbound = key(0x62).public();
    let one_kind = key(0x63).public();
    let messages_only = key(0x64).public();
    trusted_peer(node, withdrawn);
    assert_eq!(withdraw_peer(node, withdrawn).status, 200);
    assert_eq!(
        add_peer(node, inbound, &MEMORY_KINDS, "inbound").status,
        200
    );
    assert_eq!(
        add_peer(node, one_kind, &[MEMORY_REQUEST_KIND], "both").status,
        200
    );
    assert_eq!(
        add_peer(node, messages_only, &[DEFAULT_FEDERATION_KIND], "both").status,
        200
    );
    let mut answers: Vec<(u16, Value)> = Vec::new();
    for target in [unknown, withdrawn, inbound, one_kind, messages_only] {
        let r = create_grant(
            node,
            &tenant_a(),
            &grant_body(node, target, grantee().public(), &["notes"]),
        );
        answers.push((r.status, r.json()));
    }
    assert!(answers.iter().all(|a| a.0 == 403), "{answers:?}");
    assert!(
        answers.windows(2).all(|pair| pair[0].1 == pair[1].1),
        "one body for every fault: {answers:?}"
    );
    assert_eq!(grant_count(node), 0, "no grant stored");

    let eligible = key(0x65).public();
    trusted_peer(node, eligible);
    let made = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, eligible, grantee().public(), &["notes"]),
    );
    assert_eq!(made.status, 200, "positive control: {}", made.text());
}

/// MG4, at the route: a bad namespace list, an access other than `read`
/// and an expiry out of the window are 400 and store nothing.
#[test]
fn mg4_a_grant_breaking_its_own_rules_is_refused_at_the_route() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());
    let base = grant_body(node, peer(), grantee().public(), &["notes"]);
    let edits: Vec<(&str, Value)> = vec![
        ("namespaces", json!([])),
        ("namespaces", json!(["*"])),
        ("namespaces", json!([""])),
        ("namespaces", json!(["x".repeat(129)])),
        ("namespaces", json!(["a\u{7}b"])),
        (
            "namespaces",
            json!((0..17).map(|i| format!("n{i}")).collect::<Vec<_>>()),
        ),
        ("access", json!("write")),
        ("expires_at", json!(node.now() - 1)),
        ("expires_at", json!(node.now() + 90 * 24 * 3600 + 1)),
        ("grantee", json!(tenant_a().public().to_string())),
        ("grantee", json!(peer().to_string())),
    ];
    for (field, value) in edits {
        let mut body = base.clone();
        body[field] = value.clone();
        body["operation_id"] = json!(crate::common::op("bad"));
        let r = create_grant(node, &tenant_a(), &body);
        assert_eq!(r.status, 400, "{field} = {value}: {}", r.text());
    }
    assert_eq!(grant_count(node), 0, "no grant stored");
    let mut longest = base;
    longest["expires_at"] = json!(node.now() + 90 * 24 * 3600);
    let made = create_grant(node, &tenant_a(), &longest);
    assert_eq!(made.status, 200, "positive control: {}", made.text());
}

/// MG5: a second grant for the same member, peer and grantee replaces the
/// first; exactly one is live. A 33rd live grant is refused.
#[test]
fn mg5_a_newer_grant_replaces_the_old_and_the_33rd_is_refused() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());
    let first = granted(node, &tenant_a(), &["notes"]);
    let second = granted(node, &tenant_a(), &["plans"]);
    let list = tenant_get(node, &tenant_a(), GRANTS);
    assert_eq!(list.status, 200, "{}", list.text());
    let grants = list.json()["grants"].as_array().expect("grants").clone();
    assert_eq!(grants.len(), 2);
    let find = |id: &str| {
        grants
            .iter()
            .find(|g| g["grant_id"] == id)
            .expect("listed")
            .clone()
    };
    assert_eq!(find(&second)["state"], "active");
    assert_eq!(find(&first)["state"], "revoked");
    assert_eq!(find(&first)["revoked_reason"], "replaced");

    for i in 1..MAX_MEMORY_GRANTS_PER_MEMBER {
        let other = key(0x80 + u8::try_from(i).expect("small")).public();
        let r = create_grant(node, &tenant_a(), &grant_body(node, peer(), other, &["n"]));
        assert_eq!(r.status, 200, "grant {i}: {}", r.text());
    }
    let over = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, peer(), key(0xf0).public(), &["n"]),
    );
    assert_eq!(over.status, 409, "the 33rd: {}", over.text());
    let replace = granted(node, &tenant_a(), &["again"]);
    assert_ne!(replace, second, "replacing one at the cap still works");
}

/// MG6: revocation by the grantor takes effect at once; a revoke signed by
/// anyone else is refused; a resend returns the stored response.
#[test]
fn mg6_only_the_grantor_revokes_and_a_resend_is_answered_the_same() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    active(node, &tenant_b());
    trusted_peer(node, peer());
    let grant = granted(node, &tenant_a(), &["notes"]);

    let by_b = revoke(node, &tenant_b(), &grant);
    assert_eq!(by_b.status, 404, "another member: {}", by_b.text());
    let by_stranger = revoke(node, &stranger(), &grant);
    assert_eq!(
        by_stranger.status,
        403,
        "a non-member: {}",
        by_stranger.text()
    );
    let by_admin = revoke(node, &admin(), &grant);
    assert_eq!(
        by_admin.status,
        403,
        "the administrator: {}",
        by_admin.text()
    );

    let path = format!("{GRANTS}/{grant}/revoke");
    let body = json!({"node": node.did.to_string(), "operation_id": "revoke-once"}).to_string();
    let req = node.tenant_req(&tenant_a(), "POST", &path, Some(body.as_bytes()));
    let first = node.tenant(&req);
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["state"], "revoked");
    assert_eq!(first.json()["revoked_reason"], "member");
    let resend = node.tenant(&req);
    assert_eq!(resend.status, 200);
    assert_eq!(resend.json(), first.json(), "the stored response");
    let again = revoke(node, &tenant_a(), &grant);
    assert_eq!(again.status, 409, "a second revoke: {}", again.text());
    assert!(node
        .store()
        .live_memory_grant(
            tenant_a().public(),
            peer(),
            grantee().public(),
            UnixTime::from_secs(node.now())
        )
        .expect("read")
        .is_none());

    // A suspended grantor may still revoke: it only removes access.
    let other = granted(node, &tenant_a(), &["plans"]);
    assert_eq!(
        member_action(node, &tenant_a().public().to_hex(), "suspend").status,
        200
    );
    let suspended_revoke = revoke(node, &tenant_a(), &other);
    assert_eq!(suspended_revoke.status, 200, "{}", suspended_revoke.text());
}

/// MG7, through the administrator's route: withdrawing a peer revokes its
/// grants, and adding it again restores none.
#[test]
fn mg7_withdrawing_the_peer_revokes_its_grants_for_good() {
    let g = GrantNode::start();
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());
    let other_peer = key(0x66).public();
    trusted_peer(node, other_peer);
    let grant = granted(node, &tenant_a(), &["notes"]);
    let kept = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, other_peer, grantee().public(), &["notes"]),
    );
    assert_eq!(kept.status, 200);
    assert_eq!(withdraw_peer(node, peer()).status, 200);
    trusted_peer(node, peer());
    let grants = tenant_get(node, &tenant_a(), GRANTS).json()["grants"].clone();
    let state = |id: &str| {
        grants
            .as_array()
            .expect("grants")
            .iter()
            .find(|g| g["grant_id"] == id)
            .map(|g| (g["state"].clone(), g["revoked_reason"].clone()))
            .expect("listed")
    };
    assert_eq!(state(&grant), (json!("revoked"), json!("peer_withdrawn")));
    let kept_id = kept.json()["grant_id"].as_str().expect("id").to_owned();
    assert_eq!(
        state(&kept_id).0,
        json!("active"),
        "another peer's grant stays"
    );
}

/// MG9: with no `--memory-grant-dir`, grant creation is refused and no row
/// or audit record is written.
#[test]
fn mg9_without_a_grant_directory_no_grant_is_made() {
    let g = GrantNode::start_with(Grants::Disabled);
    let node = &g.node;
    active(node, &tenant_a());
    trusted_peer(node, peer());
    let before = node.audit_len();
    let r = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, peer(), grantee().public(), &["notes"]),
    );
    assert_eq!(r.status, 403, "{}", r.text());
    assert_eq!(
        r.json()["error"]["message"],
        "memory grants are not enabled on this node"
    );
    assert_eq!(node.audit_len(), before, "nothing audited");
    assert_eq!(grant_count(node), 0, "no grant stored");
}

/// A grant socket directory too long for `<dir>/<64 hex>/memory-grant.sock`
/// to fit a Unix socket address is refused at start.
#[test]
fn a_grant_directory_too_long_for_a_socket_path_is_refused_at_start() {
    let volume = crate::common::Volume::new();
    let pod = crate::common::PodStandIn::start(volume.pods.clone());
    let long = format!("/{}", "d".repeat(stratum_controller::MAX_GRANT_DIR_BYTES));
    let refused = crate::common::Start::new(&volume, &pod)
        .tune(move |options| options.with_memory_grant_dir(long))
        .try_run();
    assert!(
        matches!(
            refused,
            Err(stratum_controller::BootError::MemoryGrantDirTooLong)
        ),
        "{:?}",
        refused.err()
    );
}
