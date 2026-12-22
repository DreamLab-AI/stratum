//! The signer behind its two sockets: route inventory, application signing
//! and its refusals, node purposes, key revisions and windows, bounds, and
//! the export (E3b.1, E3b.1a, E3b.2, E3b.2a, E3b.4, E3b.30).

mod common;

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{code_of, event_of, lease, owner, pod_url, raw, send, Harness, ORIGIN, T0};
use stratum_node_core::{
    verify_request, DidNostr, ExpectedRequest, RequestPolicy, Revision, Sha256Digest, SignedEvent,
    UnixTime, HTTP_AUTH_KIND,
};
use stratum_signer::client::{decode_ciphertext, ClientError};
use stratum_signer::wire::{
    codes, ArchiveManifest, AuditCheckpoint, BackupManifest, ChallengeKey, CreateKeyRequest,
    KeyState, ManifestFile, NodeSignRequest, RestoreProofContent,
};
use stratum_signer::{
    import_keystore, set_recipients, verify_archive_manifest, verify_audit_checkpoint,
    verify_backup_manifest, verify_restore_proof, Custody, ImportError, KeysError,
    VerifyEventError,
};

fn refused_code(result: Result<String, ClientError>) -> String {
    match result {
        Ok(_) => panic!("signed, but a refusal was expected"),
        Err(err) => err.code().unwrap_or("not a refusal").to_owned(),
    }
}

/// Every route of the administration socket, with a body of the right
/// shape where it takes one.
fn admin_routes(pk: &DidNostr) -> Vec<(&'static str, String, Option<String>)> {
    let pk = pk.to_hex();
    let lease = lease(9).to_hex();
    vec![
        (
            "POST",
            "/v1/keys".to_owned(),
            Some(format!(
                r#"{{"installation":"inv","owner":"{}","generation":1,"origin":"{ORIGIN}"}}"#,
                owner(3).to_hex()
            )),
        ),
        ("GET", "/v1/keys".to_owned(), None),
        (
            "POST",
            format!("/v1/keys/{pk}/enable"),
            Some(r#"{"rev":50}"#.to_owned()),
        ),
        (
            "POST",
            format!("/v1/keys/{pk}/disable"),
            Some(r#"{"rev":51}"#.to_owned()),
        ),
        (
            "POST",
            format!("/v1/keys/{pk}/destroy"),
            Some(r#"{"rev":1}"#.to_owned()),
        ),
        (
            "POST",
            format!("/v1/keys/{pk}/window"),
            Some(format!(r#"{{"lease":"{lease}","until":{}}}"#, T0 + 60)),
        ),
        ("DELETE", format!("/v1/keys/{pk}/window/{lease}"), None),
        (
            "POST",
            "/v1/node/sign".to_owned(),
            Some(format!(
                r#"{{"purpose":"restore_proof","content":{{"challenge":"{}"}}}}"#,
                "ab".repeat(16)
            )),
        ),
        (
            "POST",
            "/v1/challenge".to_owned(),
            Some(format!(
                r#"{{"pk":"node","challenge":"{}"}}"#,
                "ab".repeat(16)
            )),
        ),
        ("POST", "/v1/export".to_owned(), Some("{}".to_owned())),
    ]
}

fn app_route(pk: &DidNostr, owner: &DidNostr) -> (&'static str, String, Option<String>) {
    (
        "POST",
        "/v1/nip98".to_owned(),
        Some(format!(
            r#"{{"pk":"{}","lease":"{}","method":"GET","url":"{}"}}"#,
            pk.to_hex(),
            lease(1).to_hex(),
            pod_url(owner, "reports/")
        )),
    )
}

/// What a route answers on its own socket in the inventory's sequence: a
/// status and, for a refusal, its code; for a success, a member the
/// answer must carry.
fn own_socket_answers() -> [(u16, &'static str); 10] {
    [
        (200, "pk"),                   // POST /v1/keys: a new key
        (200, "keys"),                 // GET /v1/keys
        (200, "state"),                // enable at 50
        (200, "state"),                // disable at 51
        (409, codes::STALE_REVISION),  // destroy at 1, below 51
        (409, codes::KEY_NOT_ENABLED), // window on the disabled key
        (200, "boot"),                 // close a window
        (200, "sig"),                  // node signature
        (200, "sig"),                  // challenge
        (409, codes::NO_RECIPIENTS),   // export with none configured
    ]
}

/// Asserts an answer is exactly `want`: the status, and the error code of a
/// refusal or a member of a success.
fn assert_answer(status: u16, answer: &str, want: (u16, &str), what: &str) {
    let body: serde_json::Value = serde_json::from_str(answer).expect("json answer");
    if want.0 == 200 {
        assert!(
            status == 200 && body.get("error").is_none() && body.get(want.1).is_some(),
            "{what}: a success carrying {:?}: {status} {answer}",
            want.1
        );
    } else {
        assert_eq!(
            (status, body["error"]["code"].as_str().unwrap_or_default()),
            want,
            "{what}: {answer}"
        );
    }
}

#[test]
fn e3b_1_route_inventory_each_route_is_404_on_the_other_socket() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    let routes = admin_routes(&pk);
    let wants = own_socket_answers();
    assert_eq!(routes.len(), wants.len(), "one expected answer per route");
    for ((method, target, body), want) in routes.into_iter().zip(wants) {
        let (status, answer) = send(&harness.app_path, method, &target, body.as_deref());
        assert_eq!(
            (status, code_of(&answer)),
            (404, codes::NOT_FOUND.to_owned()),
            "admin route {method} {target} on the app socket"
        );
        let (status, answer) = send(&harness.admin_path, method, &target, body.as_deref());
        assert_answer(
            status,
            &answer,
            want,
            &format!("{method} {target} on the admin socket"),
        );
    }
    let (method, target, body) = app_route(&pk, &alice);
    let (status, answer) = send(&harness.admin_path, method, &target, body.as_deref());
    assert_eq!(
        (status, code_of(&answer)),
        (404, codes::NOT_FOUND.to_owned()),
        "app route on the admin socket"
    );
    // The key was disabled at 51 above, so its own socket refuses it for
    // that reason, and signs nothing.
    let (status, answer) = send(&harness.app_path, method, &target, body.as_deref());
    assert_answer(
        status,
        &answer,
        (403, codes::KEY_DISABLED),
        "app route on the app socket",
    );
    assert_eq!(harness.custody.nip98_signatures(), 0, "nothing signed");
    // Enabled again with a window, the same route signs.
    harness.admin.enable(&pk, 52).expect("enable");
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    let (status, answer) = send(&harness.app_path, method, &target, body.as_deref());
    assert_answer(status, &answer, (200, "authorization"), "app route signs");
    assert_eq!(harness.custody.nip98_signatures(), 1, "one signature");
}

#[test]
fn e3b_1_unknown_routes_are_404_on_both_sockets() {
    let harness = Harness::start();
    let pk = harness.enabled_key("inst-a", &owner(1)).to_hex();
    let unknown = [
        ("GET", "/".to_owned(), None),
        ("GET", "/v1/health".to_owned(), None),
        ("GET", "/readyz".to_owned(), None),
        ("PUT", "/v1/keys".to_owned(), Some("{}")),
        ("GET", "/v1/nip98".to_owned(), None),
        ("POST", "/v1/nip98?x=1".to_owned(), Some("{}")),
        ("POST", "/v1/keys?x=1".to_owned(), Some("{}")),
        (
            "POST",
            format!("/v1/keys/{pk}/rotate"),
            Some(r#"{"rev":9}"#),
        ),
        ("POST", format!("/v1/keys/{pk}/export"), Some("{}")),
        ("GET", format!("/v1/keys/{pk}"), None),
        ("DELETE", format!("/v1/keys/{pk}/window/not-a-lease"), None),
        (
            "POST",
            "/v1/keys/NOTAKEY/enable".to_owned(),
            Some(r#"{"rev":9}"#),
        ),
        ("GET", "/v1/export".to_owned(), None),
        ("POST", "/v1/sign".to_owned(), Some("{}")),
        (
            "POST",
            "/v1/node/sign/backup_manifest".to_owned(),
            Some("{}"),
        ),
        ("POST", "/v1//keys".to_owned(), Some("{}")),
    ];
    for socket in [&harness.admin_path, &harness.app_path] {
        for (method, target, body) in &unknown {
            let (status, answer) = send(socket, method, target, *body);
            assert_eq!(
                (status, code_of(&answer)),
                (404, codes::NOT_FOUND.to_owned()),
                "{method} {target} on {}",
                socket.display()
            );
        }
    }
}

/// S14: a body on a `GET` or `DELETE` is judged only on a route of the
/// socket it arrived on; on the other socket, or on no route, it is 404.
#[test]
fn e3b_1_a_body_on_a_route_of_the_other_socket_is_404_not_400() {
    let harness = Harness::start();
    let pk = harness.enabled_key("inst-a", &owner(1)).to_hex();
    let lease = lease(9).to_hex();
    let window = format!("/v1/keys/{pk}/window/{lease}");
    for (method, target) in [("GET", "/v1/keys"), ("DELETE", window.as_str())] {
        let (status, answer) = send(&harness.app_path, method, target, Some("x"));
        assert_eq!(
            (status, code_of(&answer)),
            (404, codes::NOT_FOUND.to_owned()),
            "{method} {target} with a body on the app socket"
        );
        let (status, answer) = send(&harness.admin_path, method, target, Some("x"));
        assert_eq!(
            (status, code_of(&answer)),
            (400, codes::BAD_REQUEST.to_owned()),
            "{method} {target} with a body on its own socket"
        );
    }
    for (method, target) in [("GET", "/v1/health"), ("DELETE", "/v1/keys")] {
        for socket in [&harness.admin_path, &harness.app_path] {
            let (status, answer) = send(socket, method, target, Some("x"));
            assert_eq!(
                (status, code_of(&answer)),
                (404, codes::NOT_FOUND.to_owned()),
                "{method} {target} with a body, no such route"
            );
        }
    }
}

/// One row of the refusal table: what is asked and the code expected.
struct Case {
    name: &'static str,
    pk: DidNostr,
    lease: u8,
    method: &'static str,
    url: String,
    payload: bool,
    want: &'static str,
}

/// The refusal table's rows, every one of which must be refused.
#[expect(
    clippy::too_many_lines,
    reason = "a table of refusal cases, one row each"
)]
fn refusal_cases(
    pk: DidNostr,
    disabled: DidNostr,
    node: DidNostr,
    alice: &DidNostr,
    bob: &DidNostr,
) -> Vec<Case> {
    let good = pod_url(alice, "reports/x.json");
    let a = alice.to_hex();
    let row = |name, pk, method, url: String, payload, want| Case {
        name,
        pk,
        lease: 1,
        method,
        url,
        payload,
        want,
    };
    let mut cases = vec![
        row(
            "disabled key",
            disabled,
            "GET",
            good.clone(),
            false,
            codes::KEY_DISABLED,
        ),
        row(
            "node key",
            node,
            "GET",
            good.clone(),
            false,
            codes::KEY_DISABLED,
        ),
        row(
            "unknown key",
            owner(7),
            "GET",
            good.clone(),
            false,
            codes::KEY_DISABLED,
        ),
        row(
            "another owner's pod",
            pk,
            "GET",
            pod_url(bob, "reports/x.json"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "an acl resource",
            pk,
            "GET",
            pod_url(alice, "reports/x.json.acl"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "a container acl",
            pk,
            "GET",
            pod_url(alice, "reports.acl"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "the root acl",
            pk,
            "GET",
            format!("{ORIGIN}/pods/{a}.acl"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "dot-dot",
            pk,
            "GET",
            pod_url(alice, "reports/../x"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "dot-dot into another pod",
            pk,
            "GET",
            format!("{}/../{}/x", pod_url(alice, "a"), bob.to_hex()),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "percent-encoded dot",
            pk,
            "GET",
            pod_url(alice, "%2e%2e/x"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "a query",
            pk,
            "GET",
            format!("{good}?x=1"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "another origin",
            pk,
            "GET",
            format!("https://other.example/pods/{a}/x"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "an origin with the key's origin as prefix",
            pk,
            "GET",
            format!("{ORIGIN}.evil/pods/{a}/x"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "another port",
            pk,
            "GET",
            format!("{ORIGIN}:8443/pods/{a}/x"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "outside /pods/",
            pk,
            "GET",
            format!("{ORIGIN}/api/v1/status"),
            false,
            codes::OUTSIDE_POD,
        ),
        row(
            "a fifth method",
            pk,
            "POST",
            good.clone(),
            true,
            codes::BAD_METHOD,
        ),
        row(
            "a lower-case method",
            pk,
            "get",
            good.clone(),
            false,
            codes::BAD_METHOD,
        ),
        row(
            "payload on GET",
            pk,
            "GET",
            good.clone(),
            true,
            codes::PAYLOAD_RULE,
        ),
        row(
            "payload on HEAD",
            pk,
            "HEAD",
            good.clone(),
            true,
            codes::PAYLOAD_RULE,
        ),
        row(
            "payload on DELETE",
            pk,
            "DELETE",
            good.clone(),
            true,
            codes::PAYLOAD_RULE,
        ),
        row(
            "no payload on PUT",
            pk,
            "PUT",
            good.clone(),
            false,
            codes::PAYLOAD_RULE,
        ),
    ];
    cases.push(Case {
        lease: 3,
        ..row("no window", pk, "GET", good, false, codes::NO_WINDOW)
    });
    cases
}

#[test]
fn e3b_1_refusal_table_each_refused_and_nothing_signed() {
    let harness = Harness::start();
    let alice = owner(1);
    let bob = owner(2);
    let pk = harness.enabled_key("inst-a", &alice);
    let disabled = harness
        .admin
        .create_key(&CreateKeyRequest {
            installation: "inst-d".to_owned(),
            owner: alice,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create")
        .pk;
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    // A window that has ended by the time of signing.
    harness
        .admin
        .open_window(&pk, lease(2), T0 + 5)
        .expect("window");
    let good = pod_url(&alice, "reports/x.json");
    let body_hash = Sha256Digest::of(b"x");
    // The control: the same request with nothing wrong is signed.
    assert!(
        harness.app.sign(&pk, lease(1), "GET", &good, None).is_ok(),
        "control is signed"
    );
    // Counted at the signing step: every refusal below must leave it here,
    // so a signer that signed and then refused would be caught.
    let signed = harness.custody.nip98_signatures();
    assert_eq!(signed, 1, "the control is the one signature");
    let nothing_signed = |what: &str| {
        assert_eq!(
            harness.custody.nip98_signatures(),
            signed,
            "{what}: nothing was signed"
        );
    };
    let node = harness.custody.node_did();
    let cases = refusal_cases(pk, disabled, node, &alice, &bob);
    for case in &cases {
        let payload = case.payload.then_some(&body_hash);
        let result = harness
            .app
            .sign(&case.pk, lease(case.lease), case.method, &case.url, payload);
        assert_eq!(refused_code(result), case.want, "{}", case.name);
        nothing_signed(case.name);
    }

    // A malformed payload hash cannot be built through the typed client.
    for bad in ["AB".repeat(32), "ab".repeat(31), "zz".repeat(32)] {
        let body = format!(
            r#"{{"pk":"{}","lease":"{}","method":"PUT","url":"{good}","payload_sha256":"{bad}"}}"#,
            pk.to_hex(),
            lease(1).to_hex()
        );
        let (status, answer) = send(&harness.app_path, "POST", "/v1/nip98", Some(&body));
        assert_eq!(
            (status, code_of(&answer)),
            (400, codes::PAYLOAD_RULE.to_owned()),
            "malformed payload hash {bad}"
        );
        nothing_signed("malformed payload hash");
    }

    // S16: an explicit null is not an absent member, on any method.
    for method in ["GET", "HEAD", "DELETE", "PUT"] {
        let body = format!(
            r#"{{"pk":"{}","lease":"{}","method":"{method}","url":"{good}","payload_sha256":null}}"#,
            pk.to_hex(),
            lease(1).to_hex()
        );
        let (status, answer) = send(&harness.app_path, "POST", "/v1/nip98", Some(&body));
        assert_eq!(
            (status, code_of(&answer)),
            (400, codes::PAYLOAD_RULE.to_owned()),
            "payload_sha256 null on {method}"
        );
        nothing_signed("payload_sha256 null");
    }

    // The window ends: refused from the second it ends.
    harness.clock.set(UnixTime::from_secs(T0 + 5));
    assert_eq!(
        refused_code(harness.app.sign(&pk, lease(2), "GET", &good, None)),
        codes::NO_WINDOW,
        "window ended"
    );
    nothing_signed("window ended");
    // A disabled key is refused even with a window that was open.
    harness.admin.disable(&pk, 3).expect("disable");
    assert_eq!(
        refused_code(harness.app.sign(&pk, lease(1), "GET", &good, None)),
        codes::KEY_DISABLED,
        "disabled after its window opened"
    );
    nothing_signed("disabled after its window opened");
}

#[test]
fn e3b_1_event_shape_and_the_repository_verifier_accepts_it() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    let url = pod_url(&alice, "reports/x.json");
    let policy = RequestPolicy::new();
    let now = UnixTime::from_secs(T0);
    let body = b"{\"x\":1}";
    let cases: [(&str, Option<&[u8]>); 5] = [
        ("GET", None),
        ("HEAD", None),
        ("DELETE", None),
        ("PUT", Some(b"")),
        ("PUT", Some(body)),
    ];
    for (method, body) in cases {
        let digest = body.map(Sha256Digest::of);
        let header = harness
            .app
            .sign(&pk, lease(1), method, &url, digest.as_ref())
            .expect("signed");
        let event = event_of(&header);
        assert_eq!(event.kind(), HTTP_AUTH_KIND, "{method}: kind 27235");
        assert_eq!(
            event.created_at(),
            now,
            "{method}: created_at from the signer's clock"
        );
        assert_eq!(
            event.author(),
            pk,
            "{method}: signed by the application key"
        );
        assert!(event.content().is_empty(), "{method}: empty content");
        let names: Vec<&str> = event.tags().iter().map(|tag| tag[0].as_str()).collect();
        let want: Vec<&str> = if body.is_some() {
            vec!["u", "method", "payload", "nonce"]
        } else {
            vec!["u", "method", "nonce"]
        };
        assert_eq!(names, want, "{method}: exactly these tags, in order");
        for tag in event.tags() {
            assert_eq!(tag.len(), 2, "{method}: every tag has one value");
        }
        assert_eq!(event.tags()[0][1], url, "{method}: u");
        assert_eq!(event.tags()[1][1], method, "{method}: method");
        let nonce = &event.tags().last().expect("nonce")[1];
        assert!(
            nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{method}: nonce is 32 lower-case hex, got {nonce}"
        );
        if let Some(digest) = digest {
            assert_eq!(event.tags()[2][1], digest.to_hex(), "{method}: payload");
        }
        let verified = verify_request(
            &header,
            &ExpectedRequest::new(method, &url, body),
            now,
            &policy,
        )
        .unwrap_or_else(|err| panic!("{method}: the repository's verifier refused: {err}"));
        assert_eq!(verified.signer(), pk, "{method}: verified signer");
    }
}

#[test]
fn e3b_1_identical_requests_in_one_second_are_distinct_events() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    let url = pod_url(&alice, "reports/");
    let first = event_of(
        &harness
            .app
            .sign(&pk, lease(1), "HEAD", &url, None)
            .expect("signed"),
    );
    let second = event_of(
        &harness
            .app
            .sign(&pk, lease(1), "HEAD", &url, None)
            .expect("signed"),
    );
    assert_eq!(first.created_at(), second.created_at(), "same second");
    assert_ne!(first.id(), second.id(), "different event IDs");
}

#[test]
fn node_key_is_unreachable_through_application_key_routes() {
    let harness = Harness::start();
    let node = harness.custody.node_did();
    for result in [
        harness.admin.enable(&node, 99).map(drop),
        harness.admin.disable(&node, 99).map(drop),
        harness.admin.destroy(&node, 99).map(drop),
        harness
            .admin
            .open_window(&node, lease(1), T0 + 60)
            .map(drop),
        harness.admin.close_window(&node, lease(1)).map(drop),
    ] {
        assert_eq!(
            result
                .err()
                .and_then(|err| err.code().map(str::to_owned))
                .as_deref(),
            Some(codes::UNKNOWN_KEY),
            "node key refused on an application key route"
        );
    }
    assert!(
        harness.keys().join(node.to_hex()).exists(),
        "the node key file is untouched"
    );
    assert!(
        harness
            .admin
            .challenge(ChallengeKey::App(node), &[7; 16])
            .is_err(),
        "the node key is not an application key for challenges"
    );
}

#[test]
fn create_is_idempotent_by_installation_and_validates_its_fields() {
    let harness = Harness::start();
    let request = CreateKeyRequest {
        installation: "inst-a".to_owned(),
        owner: owner(1),
        generation: 1,
        origin: ORIGIN.to_owned(),
    };
    let first = harness.admin.create_key(&request).expect("create");
    assert_eq!(first.rev, 1, "a new key is at revision 1");
    let again = harness.admin.create_key(&request).expect("create again");
    assert_eq!(
        again.pk, first.pk,
        "the same installation gets the same key"
    );
    let listed = harness.admin.list_keys().expect("list");
    assert_eq!(listed.keys.len(), 1, "one key");
    assert_eq!(listed.keys[0].state, KeyState::Disabled, "starts disabled");
    let conflict = CreateKeyRequest {
        generation: 2,
        ..request.clone()
    };
    assert_eq!(
        harness
            .admin
            .create_key(&conflict)
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::INSTALLATION_CONFLICT),
        "same installation, other attributes"
    );
    for (installation, origin) in [
        ("inst-b", "https://node.example\nstate enabled"),
        ("inst-b", "https://node.example/"),
        ("inst b", ORIGIN),
        ("inst-b\nstate enabled", ORIGIN),
    ] {
        let bad = CreateKeyRequest {
            installation: installation.to_owned(),
            origin: origin.to_owned(),
            ..request.clone()
        };
        assert_eq!(
            harness
                .admin
                .create_key(&bad)
                .err()
                .and_then(|e| e.code().map(str::to_owned))
                .as_deref(),
            Some(codes::BAD_REQUEST),
            "refused: {installation:?} {origin:?}"
        );
    }
}

#[test]
fn destroy_unlinks_the_record_and_is_idempotent() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    harness.admin.disable(&pk, 3).expect("disable");
    let answer = harness.admin.destroy(&pk, 4).expect("destroy");
    assert_eq!(
        (answer.state, answer.rev),
        (KeyState::Destroyed, 4),
        "destroyed"
    );
    assert!(
        !harness.keys().join(pk.to_hex()).exists(),
        "record unlinked"
    );
    let again = harness.admin.destroy(&pk, 4).expect("destroy again");
    assert_eq!(again.state, KeyState::Destroyed, "idempotent");
    assert_eq!(
        harness
            .admin
            .enable(&pk, 5)
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::UNKNOWN_KEY),
        "a destroyed key cannot be enabled"
    );
    assert_eq!(
        refused_code(
            harness
                .app
                .sign(&pk, lease(1), "GET", &pod_url(&alice, "x"), None)
        ),
        codes::KEY_DISABLED,
        "a destroyed key signs nothing"
    );
    assert!(
        harness.admin.list_keys().expect("list").keys.is_empty(),
        "not listed"
    );
}

fn backup_manifest(node: DidNostr) -> BackupManifest {
    BackupManifest {
        format: "stratum-backup".to_owned(),
        format_version: 1,
        node_did: node,
        created_at: UnixTime::from_secs(T0),
        config_revision: Revision::new(3),
        audit_checkpoint: "7:00ff".to_owned(),
        files: vec![ManifestFile {
            name: "store.sqlite".to_owned(),
            sha256: Sha256Digest::of(b"store"),
            size: 5,
        }],
        pod_archive: None,
        keystore_recipients: Vec::new(),
    }
}

fn archive_manifest(node: DidNostr) -> ArchiveManifest {
    ArchiveManifest {
        format: "stratum-member-archive".to_owned(),
        format_version: 1,
        node_did: node,
        member: owner(1),
        generation: 1,
        suspension: 1,
        created_at: UnixTime::from_secs(T0),
        entries: 3,
        bytes: 10,
        archive: ManifestFile {
            name: "pod.tar.zst.age".to_owned(),
            sha256: Sha256Digest::of(b"pod"),
            size: 9,
        },
    }
}

#[test]
fn e3b_1a_purpose_separation_holds_for_the_three_node_purposes() {
    let harness = Harness::start();
    let node = harness.custody.node_did();
    let backup = harness
        .admin
        .sign_node(&NodeSignRequest::BackupManifest(backup_manifest(node)))
        .expect("backup manifest signed");
    let archive = harness
        .admin
        .sign_node(&NodeSignRequest::ArchiveManifest(archive_manifest(node)))
        .expect("archive manifest signed");
    let challenge = [5u8; 16];
    let proof = harness
        .admin
        .sign_node(&NodeSignRequest::RestoreProof(RestoreProofContent {
            challenge: hex::encode(challenge),
        }))
        .expect("restore proof signed");

    assert!(
        verify_backup_manifest(&backup, &node).is_ok(),
        "backup verifies as backup"
    );
    assert!(
        verify_archive_manifest(&archive, &node).is_ok(),
        "archive verifies as archive"
    );
    assert!(
        verify_restore_proof(&proof, &node, &challenge).is_ok(),
        "proof verifies"
    );

    assert_eq!(
        verify_backup_manifest(&archive, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "archive is not a backup"
    );
    assert_eq!(
        verify_restore_proof(&archive, &node, &challenge).err(),
        Some(VerifyEventError::WrongPurpose),
        "archive is not a proof"
    );
    assert_eq!(
        verify_archive_manifest(&backup, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "backup is not an archive"
    );
    assert_eq!(
        verify_archive_manifest(&proof, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "proof is not an archive"
    );
    assert_eq!(
        verify_restore_proof(&backup, &node, &challenge).err(),
        Some(VerifyEventError::WrongPurpose),
        "backup is not a proof"
    );
    assert_eq!(
        verify_backup_manifest(&proof, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "proof is not a backup"
    );

    // The signed content is the manifest exactly as the controller
    // serialises its own (same fields, same order).
    let sent = serde_json::to_string(&backup_manifest(node)).expect("json");
    assert_eq!(backup.content(), sent, "content is the canonical manifest");
    // The challenge route answers the same proof shape.
    let proof2 = harness
        .admin
        .challenge(ChallengeKey::Node, &challenge)
        .expect("challenge");
    assert!(
        verify_restore_proof(&proof2, &node, &challenge).is_ok(),
        "challenge proof verifies"
    );
}

/// Review S07: the backup manifest records the export recipients' public
/// values, under the manifest's signature; a manifest without them signs
/// the same content as before the field existed.
#[test]
fn s07_the_backup_manifest_signs_the_export_recipients() {
    let harness = Harness::start();
    let node = harness.custody.node_did();

    let plain = harness
        .admin
        .sign_node(&NodeSignRequest::BackupManifest(backup_manifest(node)))
        .expect("signed without recipients");
    assert!(
        !plain.content().contains("keystore_recipients"),
        "an empty list is not serialised: {}",
        plain.content()
    );
    assert!(
        plain.content().ends_with(r#""size":5}]}"#),
        "the content still ends with the file list: {}",
        plain.content()
    );

    let mut manifest = backup_manifest(node);
    manifest.format_version = 3;
    manifest.keystore_recipients = vec!["age1pq1first".to_owned(), "age1pq1second".to_owned()];
    let signed = harness
        .admin
        .sign_node(&NodeSignRequest::BackupManifest(manifest.clone()))
        .expect("signed with recipients");
    let content = verify_backup_manifest(&signed, &node).expect("verifies");
    let read: BackupManifest = serde_json::from_str(content).expect("parses");
    assert_eq!(read, manifest, "the recipients are in the signed content");
    assert!(
        content.ends_with(r#""keystore_recipients":["age1pq1first","age1pq1second"]}"#),
        "the field follows the file list: {content}"
    );

    let wire = signed.to_json();
    assert!(
        SignedEvent::from_json(wire.as_bytes()).is_ok(),
        "the untouched event parses"
    );
    let tampered = wire.replacen("age1pq1second", "age1pq1swapped", 1);
    assert_ne!(tampered, wire, "the recipient was in the event");
    assert!(
        SignedEvent::from_json(tampered.as_bytes()).is_err(),
        "a changed recipient breaks the signature"
    );
}

#[test]
fn an_audit_checkpoint_is_signed_for_its_own_purpose_and_node_only() {
    let harness = Harness::start();
    let node = harness.custody.node_did();
    let checkpoint = |node_did| {
        NodeSignRequest::AuditCheckpoint(AuditCheckpoint {
            format: "stratum-audit-checkpoint".to_owned(),
            format_version: 1,
            node_did,
            created_at: UnixTime::from_secs(T0),
            checkpoint: format!("1:{}", "ab".repeat(32)),
            number: 1,
            previous: None,
        })
    };
    let signed = harness
        .admin
        .sign_node(&checkpoint(node))
        .expect("checkpoint signed");
    let content = verify_audit_checkpoint(&signed, &node).expect("verifies");
    assert!(content.contains("\"checkpoint\":\"1:abab"), "{content}");
    assert_eq!(
        verify_backup_manifest(&signed, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "a checkpoint is not a backup"
    );
    let backup = harness
        .admin
        .sign_node(&NodeSignRequest::BackupManifest(backup_manifest(node)))
        .expect("backup manifest signed");
    assert_eq!(
        verify_audit_checkpoint(&backup, &node).err(),
        Some(VerifyEventError::WrongPurpose),
        "a backup is not a checkpoint"
    );
    assert!(
        harness.admin.sign_node(&checkpoint(owner(1))).is_err(),
        "another node's log is not this key's to vouch for"
    );
}

#[test]
fn e3b_1a_node_sign_refuses_content_outside_the_schema() {
    let harness = Harness::start();
    let node = harness.custody.node_did();
    let good = serde_json::to_value(backup_manifest(node)).expect("json");
    let mut extra = good.clone();
    extra["extra"] = serde_json::json!(1);
    let mut missing = good.clone();
    missing.as_object_mut().expect("object").remove("files");
    let mut wrong_type = good.clone();
    wrong_type["format_version"] = serde_json::json!("1");
    let archive_as_backup = serde_json::to_value(archive_manifest(node)).expect("json");
    let cases = [
        (
            "an extra member",
            serde_json::json!({"purpose":"backup_manifest","content":extra}),
            codes::BAD_REQUEST,
        ),
        (
            "a missing member",
            serde_json::json!({"purpose":"backup_manifest","content":missing}),
            codes::BAD_REQUEST,
        ),
        (
            "a wrong type",
            serde_json::json!({"purpose":"backup_manifest","content":wrong_type}),
            codes::BAD_REQUEST,
        ),
        (
            "an archive as a backup",
            serde_json::json!({"purpose":"backup_manifest","content":archive_as_backup}),
            codes::BAD_REQUEST,
        ),
        (
            "an unknown purpose",
            serde_json::json!({"purpose":"nip98","content":good}),
            codes::BAD_REQUEST,
        ),
        (
            "a caller kind",
            serde_json::json!({"purpose":"backup_manifest","content":good,"kind":27235}),
            codes::BAD_REQUEST,
        ),
        (
            "caller tags",
            serde_json::json!({"purpose":"backup_manifest","content":good,"tags":[["d","x"]]}),
            codes::BAD_REQUEST,
        ),
        (
            "a short challenge",
            serde_json::json!({"purpose":"restore_proof","content":{"challenge":"abcd"}}),
            codes::BAD_CHALLENGE,
        ),
        (
            "an upper-case challenge",
            serde_json::json!({"purpose":"restore_proof","content":{"challenge":"AB".repeat(16)}}),
            codes::BAD_CHALLENGE,
        ),
    ];
    for (name, body, want) in cases {
        let (status, answer) = send(
            &harness.admin_path,
            "POST",
            "/v1/node/sign",
            Some(&body.to_string()),
        );
        assert_eq!((status, code_of(&answer).as_str()), (400, want), "{name}");
    }
    let mut other_node = backup_manifest(node);
    other_node.node_did = owner(9);
    assert_eq!(
        harness
            .admin
            .sign_node(&NodeSignRequest::BackupManifest(other_node))
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::CONTENT_SCHEMA),
        "a manifest naming another node"
    );
}

fn record_text(harness: &Harness, pk: &DidNostr) -> String {
    std::fs::read_to_string(harness.keys().join(pk.to_hex())).expect("record")
}

#[test]
fn e3b_2_disable_is_on_disk_when_answered_and_survives_a_restart() {
    let harness = Harness::start();
    let pk = harness.enabled_key("inst-a", &owner(1));
    let answer = harness.admin.disable(&pk, 3).expect("disable");
    assert!(
        stratum_signer::client::confirms(&answer, KeyState::Disabled, 3),
        "confirmed at revision 3"
    );
    // Read straight after the answer: the record already says so.
    let text = record_text(&harness, &pk);
    assert!(
        text.ends_with("rev 3\nstate disabled\n"),
        "record on disk: {text}"
    );
    let harness = harness.restart();
    let listed = harness.admin.list_keys().expect("list");
    assert_eq!(
        (listed.keys[0].state, listed.keys[0].rev),
        (KeyState::Disabled, 3),
        "still disabled after restart"
    );
}

#[test]
fn e3b_2_a_stale_enable_after_a_newer_disable_is_refused_and_changes_nothing() {
    let harness = Harness::start();
    let pk = harness.enabled_key("inst-a", &owner(1)); // enabled at 2
    harness.admin.disable(&pk, 4).expect("disable at 4");
    let before = record_text(&harness, &pk);
    let delayed = harness
        .admin
        .enable(&pk, 3)
        .expect_err("delayed enable at 3");
    match delayed {
        ClientError::Refused {
            status,
            code,
            current,
            ..
        } => {
            assert_eq!(
                (status, code.as_str()),
                (409, codes::STALE_REVISION),
                "stale"
            );
            let current = current.expect("current revision and state");
            assert_eq!(
                (current.rev, current.state),
                (4, KeyState::Disabled),
                "current answered"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        record_text(&harness, &pk),
        before,
        "the record did not change"
    );
    // The same disable repeated at its revision is idempotent; another
    // change at that revision is stale.
    let again = harness.admin.disable(&pk, 4).expect("repeat");
    assert_eq!(
        (again.state, again.rev),
        (KeyState::Disabled, 4),
        "idempotent repeat"
    );
    assert_eq!(
        harness
            .admin
            .enable(&pk, 4)
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::STALE_REVISION),
        "an enable at the disable's revision"
    );
    // A newer enable is applied.
    let enabled = harness.admin.enable(&pk, 5).expect("enable at 5");
    assert_eq!(
        (enabled.state, enabled.rev),
        (KeyState::Enabled, 5),
        "applied"
    );
}

#[test]
fn e3b_2_windows_do_not_survive_a_restart_and_reopening_restores_signing() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    let url = pod_url(&alice, "reports/");
    let boot = harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    assert!(
        harness.app.sign(&pk, lease(1), "GET", &url, None).is_ok(),
        "signs"
    );
    let harness = harness.restart();
    let listed = harness.admin.list_keys().expect("list");
    assert_ne!(listed.boot, boot, "a new boot identifier");
    assert_eq!(listed.keys[0].windows, 0, "no window after restart");
    assert_eq!(
        refused_code(harness.app.sign(&pk, lease(1), "GET", &url, None)),
        codes::NO_WINDOW,
        "refused until reopened"
    );
    let reopened = harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("reopen");
    assert_eq!(
        reopened, listed.boot,
        "the window answer names the new boot"
    );
    assert!(
        harness.app.sign(&pk, lease(1), "GET", &url, None).is_ok(),
        "signs again"
    );
}

#[test]
fn e3b_2_disable_closes_every_window_and_a_disabled_key_opens_none() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window 1");
    harness
        .admin
        .open_window(&pk, lease(2), T0 + 60)
        .expect("window 2");
    harness.admin.disable(&pk, 3).expect("disable");
    assert_eq!(
        harness.admin.list_keys().expect("list").keys[0].windows,
        0,
        "closed"
    );
    assert_eq!(
        harness
            .admin
            .open_window(&pk, lease(1), T0 + 60)
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::KEY_NOT_ENABLED),
        "no window on a disabled key"
    );
    harness.admin.enable(&pk, 4).expect("enable");
    assert_eq!(
        refused_code(
            harness
                .app
                .sign(&pk, lease(1), "GET", &pod_url(&alice, "x"), None)
        ),
        codes::NO_WINDOW,
        "re-enabling does not bring a window back"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one load scenario: the flood, its accounting and the timed administration"
)]
fn e3b_2a_administration_answers_within_1s_while_signing_is_saturated() {
    let harness = Harness::start();
    let alice = owner(1);
    let busy_key = harness.enabled_key("inst-a", &alice);
    let other_key = harness.enabled_key("inst-b", &alice);
    harness
        .admin
        .open_window(&busy_key, lease(1), T0 + 600)
        .expect("window");
    harness
        .admin
        .open_window(&busy_key, lease(2), T0 + 600)
        .expect("window");
    let stop = Arc::new(AtomicBool::new(false));
    let signed = Arc::new(AtomicUsize::new(0));
    let busy = Arc::new(AtomicUsize::new(0));
    let unexpected = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    // Set before the flooded key's own disable: from then on `key_disabled`
    // is the right answer.
    let flooded_disabled = Arc::new(AtomicBool::new(false));
    let url = pod_url(&alice, "reports/x.json");
    let mut workers = Vec::new();
    for _ in 0..64 {
        let app = harness.app.clone();
        let (stop, signed, busy, unexpected, flooded_disabled, url) = (
            Arc::clone(&stop),
            Arc::clone(&signed),
            Arc::clone(&busy),
            Arc::clone(&unexpected),
            Arc::clone(&flooded_disabled),
            url.clone(),
        );
        workers.push(std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match app.sign(&busy_key, lease(1), "GET", &url, None) {
                    Ok(_) => {
                        signed.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(err) if err.code() == Some(codes::BUSY) => {
                        busy.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(err)
                        if err.code() == Some(codes::KEY_DISABLED)
                            && flooded_disabled.load(Ordering::SeqCst) => {}
                    Err(err) => unexpected
                        .lock()
                        .expect("unexpected list")
                        .push(err.to_string()),
                }
            }
        }));
    }
    // Let the load build until the app socket refuses connections.
    let started = Instant::now();
    while busy.load(Ordering::Relaxed) == 0 && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // What the socket had refused when the timing began: it must go on
    // refusing while administration is timed, or the load was not there.
    let busy_before = busy.load(Ordering::Relaxed);
    let mut timings = Vec::new();
    for round in 0..5u64 {
        let at = Instant::now();
        harness
            .admin
            .disable(&other_key, 3 + 2 * round)
            .expect("disable under load");
        timings.push(("disable", at.elapsed()));
        harness
            .admin
            .enable(&other_key, 4 + 2 * round)
            .expect("enable under load");
        let at = Instant::now();
        harness
            .admin
            .close_window(&busy_key, lease(2))
            .expect("close under load");
        timings.push(("window close", at.elapsed()));
        harness
            .admin
            .open_window(&busy_key, lease(2), T0 + 600)
            .expect("reopen");
    }
    // The flooded key itself: its disable goes ahead of every signing
    // request waiting on the key's lock, and waits only for the signature
    // being made under it (`keylock`'s own test shows that order).
    flooded_disabled.store(true, Ordering::SeqCst);
    let at = Instant::now();
    harness
        .admin
        .disable(&busy_key, 3)
        .expect("disable the flooded key under load");
    timings.push(("disable of the flooded key", at.elapsed()));
    let busy_during = busy.load(Ordering::Relaxed) - busy_before;
    stop.store(true, Ordering::Relaxed);
    for worker in workers {
        worker.join().expect("worker");
    }
    let (signed, busy) = (signed.load(Ordering::Relaxed), busy.load(Ordering::Relaxed));
    let unexpected = unexpected.lock().expect("unexpected list");
    assert!(
        unexpected.is_empty(),
        "every signing request was signed, refused busy, or refused key_disabled after its disable: {:?}",
        &unexpected[..unexpected.len().min(5)]
    );
    assert!(
        busy > 0,
        "the application socket was saturated (busy answers: {busy})"
    );
    assert!(signed > 0, "valid signing requests were served ({signed})");
    assert!(
        busy_before > 0 && busy_during > 0,
        "the application socket was at its limit before the timing began \
         ({busy_before} refused) and stayed there during it ({busy_during} more)"
    );
    for (what, elapsed) in timings {
        assert!(
            elapsed < Duration::from_secs(1),
            "{what} took {elapsed:?} under load (signed {signed}, busy {busy})"
        );
    }
}

/// Holds `MAX_CONNECTIONS` connections on `socket` and checks the limit:
/// every held connection was accepted, one more is 503 `busy`, the other
/// socket still answers at once, and releasing one frees its slot.
///
/// No sleep: a socket accepts in arrival order and refuses an excess
/// connection in its accept thread, so once the probe (sent after every
/// held connection) is answered, each held connection has been accepted or
/// refused, and a refused one already has its 503 waiting.
fn check_connection_limit(socket: &Path, other: &Path) {
    use std::os::unix::net::UnixStream;
    let probe = |path: &Path| send(path, "POST", "/v1/nip98", Some("{}"));
    let held: Vec<UnixStream> = (0..stratum_signer::server::MAX_CONNECTIONS)
        .map(|_| UnixStream::connect(socket).expect("connect"))
        .collect();
    let (status, answer) = probe(socket);
    assert_eq!(
        (status, code_of(&answer)),
        (503, codes::BUSY.to_owned()),
        "{}: one beyond the limit",
        socket.display()
    );
    for (at, stream) in held.iter().enumerate() {
        stream.set_nonblocking(true).expect("nonblocking");
        let mut byte = [0u8; 1];
        let read = (&*stream).read(&mut byte);
        assert!(
            matches!(&read, Err(err) if err.kind() == std::io::ErrorKind::WouldBlock),
            "{}: held connection {at} was accepted and is waiting, not refused: {read:?}",
            socket.display()
        );
    }
    let at = Instant::now();
    let (status, _) = probe(other);
    assert_ne!(
        status,
        503,
        "{}: the other socket is not busy",
        other.display()
    );
    assert!(
        at.elapsed() < Duration::from_secs(1),
        "the other socket answers at once"
    );
    let mut held = held;
    drop(held.pop());
    let at = Instant::now();
    loop {
        let (status, _) = probe(socket);
        if status != 503 {
            break;
        }
        assert!(
            at.elapsed() < Duration::from_secs(2),
            "{}: a released slot is reused",
            socket.display()
        );
    }
}

#[test]
fn e3b_2a_each_socket_has_its_own_connection_limit() {
    let harness = Harness::start();
    check_connection_limit(&harness.app_path, &harness.admin_path);
    let harness = Harness::start();
    check_connection_limit(&harness.admin_path, &harness.app_path);
}

/// A connection beyond the limit that has read its 503 `busy` can still
/// write its request: the signer keeps the refused connection open for a
/// moment and throws the request away, so a client that writes late does
/// not meet a broken pipe.
#[test]
fn e3b_2a_a_refused_connection_can_still_write_its_request() {
    use std::io::Write as _;
    use std::os::unix::net::UnixStream;
    let harness = Harness::start();
    let held: Vec<UnixStream> = (0..stratum_signer::server::MAX_CONNECTIONS)
        .map(|_| UnixStream::connect(&harness.app_path).expect("connect"))
        .collect();
    for round in 0..50 {
        let mut stream = UnixStream::connect(&harness.app_path).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        // The whole refusal first: head, then the body it announces.
        let mut answer = Vec::new();
        let mut chunk = [0u8; 1024];
        while !answer.windows(4).any(|w| w == b"\r\n\r\n") || !answer.ends_with(b"}") {
            let n = stream.read(&mut chunk).expect("read the refusal");
            assert!(
                n > 0,
                "round {round}: the refusal is complete before the close"
            );
            answer.extend_from_slice(&chunk[..n]);
        }
        assert!(
            answer.starts_with(b"HTTP/1.1 503 "),
            "round {round}: refused busy"
        );
        let written = stream.write_all(b"POST /v1/nip98 HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}");
        assert!(
            written.is_ok(),
            "round {round}: the late request is accepted and discarded: {written:?}"
        );
    }
    drop(held);
}

/// Sends a request whose head and body together are exactly `total` bytes.
fn sized(socket: &Path, total: usize) -> (u16, String) {
    let head = |length: usize| {
        format!("POST /v1/nip98 HTTP/1.1\r\nHost: x\r\nContent-Length: {length}\r\n\r\n")
    };
    // The head's length depends on the digits of the body's length.
    let mut body_len = total - head(0).len();
    while head(body_len).len() + body_len != total {
        body_len -= 1;
    }
    let mut request = head(body_len).into_bytes();
    request.resize(total, b'a');
    raw(socket, &request)
}

/// A request trickled one byte every 400 ms: refused 408 near the 5 s
/// deadline.
fn trickle(socket: &Path) -> (String, Duration) {
    let mut stream = std::os::unix::net::UnixStream::connect(socket).expect("connect");
    let at = Instant::now();
    let request = b"POST /v1/nip98 HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}";
    for byte in request {
        if stream.write_all(&[*byte]).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
        if at.elapsed() > Duration::from_secs(7) {
            break;
        }
    }
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    (String::from_utf8_lossy(&answer).into_owned(), at.elapsed())
}

#[test]
fn e3b_2a_oversize_and_slow_requests_are_refused_on_each_socket() {
    let harness = Harness::start();
    let limit = stratum_signer::MAX_REQUEST_BYTES;
    for socket in [&harness.admin_path, &harness.app_path] {
        let (status, answer) = sized(socket, limit + 1);
        assert_eq!(
            (status, code_of(&answer)),
            (413, codes::PAYLOAD_TOO_LARGE.to_owned()),
            "{}: one byte over 16 KiB",
            socket.display()
        );
        let (status, answer) = sized(socket, limit);
        assert_ne!(
            status,
            413,
            "{}: exactly 16 KiB is read: {answer}",
            socket.display()
        );
    }
    std::thread::scope(|scope| {
        let slow: Vec<_> = [&harness.admin_path, &harness.app_path]
            .into_iter()
            .map(|socket| scope.spawn(move || (trickle(socket), socket)))
            .collect();
        for worker in slow {
            let ((text, took), socket) = worker.join().expect("trickle");
            assert!(
                text.starts_with("HTTP/1.1 408"),
                "{}: total read deadline: {text}",
                socket.display()
            );
            assert!(
                took >= Duration::from_millis(4500) && took < Duration::from_secs(8),
                "{}: refused near 5 s, took {took:?}",
                socket.display()
            );
        }
    });
}

#[test]
fn e3b_4_export_takes_no_recipients_from_the_caller() {
    let harness = Harness::start();
    let identity = common::fresh_identity();
    let body = format!(r#"{{"recipients":["{}"]}}"#, identity.recipient());
    let (status, answer) = send(&harness.admin_path, "POST", "/v1/export", Some(&body));
    assert_eq!(
        (status, code_of(&answer)),
        (400, codes::BAD_REQUEST.to_owned()),
        "recipients member refused"
    );
    assert_eq!(
        harness
            .admin
            .export()
            .err()
            .and_then(|e| e.code().map(str::to_owned))
            .as_deref(),
        Some(codes::NO_RECIPIENTS),
        "nothing configured, nothing exported"
    );
}

#[test]
fn e3b_4_export_goes_only_to_the_configured_recipients_read_afresh() {
    let harness = Harness::start();
    let alice = owner(1);
    let a = harness.enabled_key("inst-a", &alice);
    let b = harness.enabled_key("inst-b", &owner(2));
    let first = common::fresh_identity();
    let second = common::fresh_identity();
    set_recipients(&harness.keys(), &[first.recipient()]).expect("set");
    let answer = harness.admin.export().expect("export");
    assert_eq!(
        answer.recipients,
        vec![first.recipient().to_string()],
        "names the recipients"
    );
    let ciphertext = decode_ciphertext(&answer).expect("base64");
    let staged = import_keystore(&ciphertext, &first).expect("decrypts");
    assert_eq!(
        staged.node_did(),
        harness.custody.node_did(),
        "node key in the export"
    );
    let mut want = vec![a, b];
    want.sort_by_key(DidNostr::to_hex);
    let got: Vec<DidNostr> = staged.keys().iter().map(|key| key.pk).collect();
    assert_eq!(got, want, "both application keys in the export");
    assert_eq!(
        import_keystore(&ciphertext, &second).err(),
        Some(ImportError::WrongIdentity),
        "not encrypted to anyone else"
    );
    // Changing the recipients takes effect at the next export, no restart.
    set_recipients(&harness.keys(), &[second.recipient()]).expect("replace");
    let answer = harness.admin.export().expect("export");
    let ciphertext = decode_ciphertext(&answer).expect("base64");
    assert!(
        import_keystore(&ciphertext, &second).is_ok(),
        "new recipient"
    );
    assert_eq!(
        import_keystore(&ciphertext, &first).err(),
        Some(ImportError::WrongIdentity),
        "old one gone"
    );
}

#[test]
fn e3b_4_e3b_30_no_answer_on_either_socket_holds_key_material() {
    let harness = Harness::start();
    let alice = owner(1);
    let pk = harness.enabled_key("inst-a", &alice);
    harness
        .admin
        .open_window(&pk, lease(1), T0 + 60)
        .expect("window");
    set_recipients(&harness.keys(), &[common::fresh_identity().recipient()]).expect("set");
    let mut answers = Vec::new();
    for (method, target, body) in admin_routes(&pk) {
        answers.push(send(&harness.admin_path, method, &target, body.as_deref()).1);
    }
    let (method, target, body) = app_route(&pk, &alice);
    answers.push(send(&harness.app_path, method, &target, body.as_deref()).1);
    answers.push(send(&harness.admin_path, "POST", "/v1/keys", Some("{bad")).1);
    answers.push(
        send(
            &harness.admin_path,
            "POST",
            "/v1/node/sign",
            Some(r#"{"purpose":"x"}"#),
        )
        .1,
    );
    answers.push(send(&harness.app_path, "POST", "/v1/nip98", Some("{}")).1);
    let secrets = common::secrets_in(&harness.keys());
    assert!(
        secrets.len() >= 3,
        "node key and two application keys on disk"
    );
    for secret in &secrets {
        let upper = secret.to_uppercase();
        let bytes = hex::decode(secret).expect("hex");
        let b64 = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        };
        for answer in &answers {
            assert!(
                !answer.contains(secret.as_str())
                    && !answer.contains(&upper)
                    && !answer.contains(&b64),
                "an answer holds key material"
            );
        }
    }
}

#[test]
fn e3b_4_a_restored_keystore_has_every_application_key_disabled_at_the_next_revision() {
    let harness = Harness::start();
    let a = harness.enabled_key("inst-a", &owner(1)); // enabled at 2
    let b = harness
        .admin
        .create_key(&CreateKeyRequest {
            installation: "inst-b".to_owned(),
            owner: owner(2),
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create")
        .pk; // disabled at 1
    let identity = common::fresh_identity();
    set_recipients(&harness.keys(), &[identity.recipient()]).expect("set");
    let ciphertext = decode_ciphertext(&harness.admin.export().expect("export")).expect("base64");

    let target = tempfile::tempdir().expect("tempdir");
    let staged = import_keystore(&ciphertext, &identity).expect("import");
    let installed = staged.install_into(target.path()).expect("install");
    for key in &installed {
        let want_rev = if key.pk == a { 3 } else { 2 };
        assert_eq!(
            (key.state, key.rev),
            (KeyState::Disabled, want_rev),
            "{} restored disabled",
            key.pk
        );
    }
    let restored = Custody::open(target.path()).expect("restored keystore serves");
    assert_eq!(
        restored.node_did(),
        harness.custody.node_did(),
        "same node key"
    );
    let listed = restored.list_keys();
    assert!(
        listed
            .keys
            .iter()
            .all(|key| key.state == KeyState::Disabled),
        "all disabled"
    );
    // verify-restore: every key, disabled ones included, answers a challenge.
    let challenge = [9u8; 32];
    let hex_challenge = hex::encode(challenge);
    let proof = restored
        .answer_challenge(ChallengeKey::Node, &hex_challenge)
        .expect("node proof");
    assert!(
        verify_restore_proof(&proof, &restored.node_did(), &challenge).is_ok(),
        "node proof verifies"
    );
    for pk in [a, b] {
        let proof = restored
            .answer_challenge(ChallengeKey::App(pk), &hex_challenge)
            .expect("app proof");
        assert!(
            verify_restore_proof(&proof, &pk, &challenge).is_ok(),
            "{pk} proof verifies"
        );
    }
    // A restore never installs over an existing keystore.
    let again = import_keystore(&ciphertext, &identity).expect("import");
    assert!(
        matches!(again.install_into(target.path()), Err(KeysError::NotEmpty)),
        "not over a keystore"
    );
}
