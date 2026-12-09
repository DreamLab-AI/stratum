//! Forum tier, slice S2: the steward route at the gate
//! (`docs/expectations/forum-tier.md`, FT10's steward half, FT42, FT43,
//! FT46, FT75). The gate confines the route, forwards only a listed
//! steward's verified request to `tenant.sock`, which authenticates it
//! again, and counts each steward in its own window.

use std::time::Duration;

use base64::Engine as _;

use crate::common::{get_req, key, pk, send, sign, sign_nonce, Harness, HOST};
use crate::suspension::apply;

const STEWARD: &str = "/api/v1/steward/invitations";
const FORUM: &str = "https://forum.example";

/// The steward every harness here lists.
fn steward() -> stratum_node_core::NostrSecretKey {
    key(0x44)
}

/// A request to the steward route signed by [`steward`], a new event each
/// time.
fn signed(body: &[u8], extra: &str, at: u64) -> Vec<u8> {
    let auth = sign_nonce(&steward(), "POST", STEWARD, Some(body), at);
    post(STEWARD, Some(&auth), body, extra)
}

fn post(target: &str, auth: Option<&str>, body: &[u8], extra: &str) -> Vec<u8> {
    let mut r = format!(
        "POST {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}",
        body.len()
    );
    if let Some(auth) = auth {
        r.push_str("Authorization: ");
        r.push_str(auth);
        r.push_str("\r\n");
    }
    r.push_str("\r\n");
    let mut bytes = r.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

/// FT42: the route is forwarded with `Authorization`, `Content-Type` and
/// `Content-Length` only; served on the member listener only, to `POST`
/// only, refusing an application key, within a 64 KiB body.
#[tokio::test]
async fn ft42_the_steward_route_is_confined_and_forwarded_with_three_fields() {
    let app = key(7);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |d| {
            d.app_keys.push((pk(&app), pk(&key(1))));
            d.stewards = Some(vec![pk(&steward())]);
        },
    )
    .await;
    let body = br#"{"node":"x"}"#;
    let raw = signed(
        body,
        "Cookie: c=1\r\nX-Forwarded-For: 1.2.3.4\r\nAccept: */*\r\nx-pod-admin-key: k\r\n",
        h.now(),
    );
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 200, "forwarded");
    let got = h.controller.tenant_requests();
    assert_eq!(got.len(), 1, "one request");
    assert_eq!(got[0].uri, STEWARD, "target");
    assert_eq!(got[0].body, body, "body");
    let mut names: Vec<&str> = got[0].headers.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "authorization",
            "connection",
            "content-length",
            "content-type",
            "host"
        ],
        "three fields, plus the gate's Host and Connection"
    );
    let line: serde_json::Value =
        serde_json::from_str(h.log.text().lines().last().expect("a line")).expect("json");
    assert_eq!(line["route"], "steward", "route class");
    assert_eq!(
        line["requester"],
        pk(&steward()),
        "the verified steward is the requester"
    );

    // The proxy listener.
    let proxy = h.gate.as_ref().expect("gate").proxy_addr().expect("proxy");
    let r = send(proxy, &raw).await;
    assert_eq!(r.status, 403, "proxy listener");
    assert_eq!(r.error_code(), "app_forbidden", "code");
    // Only POST.
    for method in ["GET", "PUT", "DELETE", "HEAD", "PATCH"] {
        let raw = if method == "PUT" {
            format!("PUT {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        } else {
            format!("{method} {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
        };
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 405, "{method}");
        assert_eq!(r.header("allow"), Some("POST"), "{method}");
    }
    // An application key, by its claimed author.
    let auth = sign(&app, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 403, "application key");
    assert_eq!(r.error_code(), "app_forbidden", "code");
    // 64 KiB, and one byte more.
    let at_limit = vec![b' '; 64 * 1024];
    assert_eq!(
        send(h.addr, &signed(&at_limit, "", h.now())).await.status,
        200,
        "at the limit"
    );
    // Decided from `Content-Length`, after the signature and before any
    // byte of the body is read.
    let over = format!(
        "POST {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Type: application/json\r\nAuthorization: {}\r\nContent-Length: {}\r\n\r\n",
        sign(&steward(), "POST", STEWARD, None, h.now()),
        64 * 1024 + 1
    );
    assert_eq!(
        send(h.addr, over.as_bytes()).await.status,
        413,
        "over the limit"
    );
    assert_eq!(
        h.controller.tenant_requests().len(),
        2,
        "two forwarded in all"
    );
}

/// FT42: the route's window is its own, at the directory's
/// `admission_requests_per_minute`: exhausting it leaves `redeem`
/// unaffected (429 with `Retry-After` on the steward route only), and the
/// reverse.
#[tokio::test]
async fn ft42_the_steward_window_is_apart_from_redeems() {
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.admission_per_minute = 1;
            d.stewards = Some(vec![pk(&steward())]);
        },
    )
    .await;
    let redeem = post("/api/v1/admission/redeem", None, b"{}", "");
    let first = signed(b"{}", "", h.now());
    assert_eq!(send(h.addr, &first).await.status, 200, "steward 1");
    // A new event: the same one again would be a resend (FT75).
    let r = send(h.addr, &signed(b"{}", "", h.now())).await;
    assert_eq!(r.status, 429, "steward 2");
    assert_eq!(r.error_code(), "too_many_requests", "code");
    assert!(r.header("retry-after").is_some(), "Retry-After");
    assert_eq!(send(h.addr, &redeem).await.status, 200, "redeem unaffected");
    assert_eq!(
        send(h.addr, &redeem).await.status,
        429,
        "redeem's own window"
    );
}

/// FT42: the lease is tested: once it has run out the route is 503.
#[tokio::test]
async fn ft42_the_steward_route_needs_a_current_lease() {
    let h = Harness::start().await;
    h.controller.stop().await;
    h.clock.advance(300);
    let r = send(h.addr, &post(STEWARD, None, b"{}", "")).await;
    assert_eq!(r.status, 503, "lease run out");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
}

/// FT43: a trailing slash, a query or any other path under
/// `/api/v1/steward` is 404, and nothing is forwarded.
#[tokio::test]
async fn ft43_only_the_exact_target_is_the_steward_route() {
    let h = Harness::start().await;
    for target in [
        "/api/v1/steward/invitations/",
        "/api/v1/steward/invitations?x=1",
        "/api/v1/steward",
        "/api/v1/steward/",
        "/api/v1/steward/members",
        "/api/v1/steward/invitations/abc/revoke",
        "/api/v1/stewardinvitations",
    ] {
        let r = send(h.addr, &post(target, None, b"{}", "")).await;
        assert_eq!(r.status, 404, "{target}");
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
}

/// FT10 (steward half), with the CORS fields of S1: a listed origin's
/// preflight to the steward route lists `POST`; its forwarded answer and
/// its refusals carry the CORS fields.
#[tokio::test]
async fn ft10_a_steward_preflight_lists_post_and_answers_carry_cors_fields() {
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.browser_origins = Some(vec![FORUM.to_owned()]);
            d.stewards = Some(vec![pk(&steward())]);
        },
    )
    .await;
    let preflight = format!(
        "OPTIONS {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nOrigin: {FORUM}\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: authorization, content-type\r\n\r\n"
    );
    let r = send(h.addr, preflight.as_bytes()).await;
    assert_eq!(r.status, 204, "answered by the gate");
    assert_eq!(
        r.header("access-control-allow-methods"),
        Some("POST"),
        "POST only"
    );
    assert_eq!(
        r.header("access-control-allow-origin"),
        Some(FORUM),
        "origin"
    );
    let refused = preflight.replace("Method: POST", "Method: GET");
    let r = send(h.addr, refused.as_bytes()).await;
    assert_eq!(r.status, 403, "GET is not taken");
    assert_eq!(r.error_code(), "preflight_refused", "code");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );

    let origin = format!("Origin: {FORUM}\r\n");
    let r = send(h.addr, &signed(b"{}", &origin, h.now())).await;
    assert_eq!(r.status, 200, "forwarded");
    assert_eq!(
        r.header("access-control-allow-origin"),
        Some(FORUM),
        "allow-origin"
    );
    assert_eq!(r.header("vary"), Some("Origin"), "Vary");
    let get =
        format!("GET {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{origin}\r\n");
    let r = send(h.addr, get.as_bytes()).await;
    assert_eq!(r.status, 405, "a refusal");
    assert_eq!(
        r.header("access-control-allow-origin"),
        Some(FORUM),
        "refusal carries it"
    );
}

/// FT46: a steward who is not a member gains nothing at the gate, though
/// the directory lists it as a steward: its signed requests to a pod are
/// 403 at decision 6, to a tenant route 403, and the administrator's
/// routes are no route at all (404).
#[tokio::test]
async fn ft46_a_steward_who_is_no_member_gains_nothing_else() {
    let h = Harness::start_with(|o| o, |d| d.stewards = Some(vec![pk(&steward())])).await;
    let steward = steward();
    let pod = format!("/pods/{}/", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&steward, &pod)).await;
    assert_eq!(r.status, 403, "pod: decision 6");
    assert_eq!(r.error_code(), "forbidden", "code");
    let own = format!("/pods/{}/", pk(&steward));
    let r = send(h.addr, &h.signed_get(&steward, &own)).await;
    assert_eq!(r.status, 403, "a pod of its own key: not a member");
    let r = send(h.addr, &h.signed_get(&steward, "/api/v1/installations")).await;
    assert_eq!(r.status, 403, "tenant route");
    for target in [
        "/api/v1/invitations",
        "/api/v1/invitations/00000000000000000000000000000000/revoke",
        "/api/v1/members",
        "/api/v1/config",
        "/api/v1/config/apply",
        "/api/v1/backup",
        "/api/v1/audit/checkpoint",
    ] {
        let auth = sign(&steward, "POST", target, Some(b"{}"), h.now());
        let r = send(h.addr, &post(target, Some(&auth), b"{}", "")).await;
        assert_eq!(r.status, 404, "{target}");
        let r = send(h.addr, &get_req(target, None)).await;
        assert_eq!(r.status, 404, "{target} GET");
    }
    assert_eq!(h.upstream.count(), 0, "nothing reached the pod server");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached the controller"
    );
    // A later directory, still listing the steward, makes no member of it.
    apply(&h, |d| d.admission_per_minute = 31).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let r = send(h.addr, &h.signed_get(&steward, &pod)).await;
    assert_eq!(r.status, 403, "still not a member");
}

/// FT75: the steward window is spent only by a listed steward whose
/// signature verifies, each steward in its own window. Unsigned garbage
/// (401), a signed request by a key that is no steward (403 `forbidden`,
/// then 401 once the strangers' budget is spent) and a request that
/// claims a steward's key but does not verify (401) take nothing from it
/// and reach nothing; then the steward's own request is forwarded, its
/// next is 429, and another steward's is forwarded.
#[tokio::test]
async fn ft75_strangers_cannot_spend_a_stewards_window() {
    let (first, second, stranger) = (key(0x44), key(0x55), key(0x66));
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.admission_per_minute = 1;
            d.stewards = Some(vec![pk(&first), pk(&second)]);
        },
    )
    .await;
    let body = br#"{"node":"x"}"#;
    // A validly signed key that is no steward: 403, the controller's body
    // for a signer it does not list (FT33), byte for byte, so a key is
    // answered alike wherever it is refused.
    let auth = sign(&stranger, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 403, "no steward");
    assert_eq!(r.error_code(), "forbidden", "code");
    assert_eq!(
        r.body,
        br#"{"error":{"code":"forbidden","message":"signer is not a steward of this node"}}"#,
        "one body"
    );
    for _ in 0..3 {
        let r = send(h.addr, &post(STEWARD, None, body, "")).await;
        assert_eq!(r.status, 401, "unsigned");
        let r = send(h.addr, &post(STEWARD, Some("Nostr abc"), body, "")).await;
        assert_eq!(r.status, 401, "garbage");
        // Once the gate-wide budget for strangers' signature checks is
        // spent, a stranger gets the 401 of a request that does not verify.
        let auth = sign(&stranger, "POST", STEWARD, Some(body), h.now());
        let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
        assert_eq!(r.status, 401, "no steward, budget spent");
        // The steward's key, signed over another body: does not verify.
        let forged = sign(&first, "POST", STEWARD, Some(b"{}"), h.now());
        let r = send(h.addr, &post(STEWARD, Some(&forged), body, "")).await;
        assert_eq!(r.status, 401, "does not verify");
        let other_url = sign(
            &first,
            "POST",
            "/api/v1/admission/redeem",
            Some(body),
            h.now(),
        );
        let r = send(h.addr, &post(STEWARD, Some(&other_url), body, "")).await;
        assert_eq!(r.status, 401, "signed for another target");
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached the controller"
    );
    let auth = sign_nonce(&first, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 200, "the steward is forwarded");
    let auth = sign_nonce(&first, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 429, "its own window is spent");
    assert!(r.header("retry-after").is_some(), "Retry-After");
    let auth = sign_nonce(&second, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 200, "another steward has its own window");
    assert_eq!(h.controller.tenant_requests().len(), 2, "two forwarded");
}

/// FT75: the gate checks a steward's signature freshness aside. A request
/// signed by a listed steward and sent after the signing window is
/// forwarded, so the controller can answer a resend of a committed event
/// with its stored response (FT32) or refuse it as stale (FT34); a stale
/// request whose signature does not verify is still 401 at the gate.
#[tokio::test]
async fn ft75_a_stale_steward_request_that_verifies_reaches_the_controller() {
    let h = Harness::start_with(|o| o, |d| d.stewards = Some(vec![pk(&steward())])).await;
    let body = br#"{"node":"x"}"#;
    let stale = signed(body, "", h.now());
    let forged = {
        let auth = sign(&steward(), "POST", STEWARD, Some(b"{}"), h.now());
        post(STEWARD, Some(&auth), body, "")
    };
    h.clock.advance(120);
    let r = send(h.addr, &stale).await;
    assert_eq!(r.status, 200, "forwarded for the controller to decide");
    assert_eq!(h.controller.tenant_requests().len(), 1, "one forwarded");
    let r = send(h.addr, &forged).await;
    assert_eq!(r.status, 401, "stale and not matching its body");
    assert_eq!(h.controller.tenant_requests().len(), 1, "still one");
}

/// Re-encodes `authorization` with the event's signature changed.
fn with_broken_signature(authorization: &str) -> String {
    let b64 = authorization.strip_prefix("Nostr ").expect("scheme");
    let engine = base64::engine::general_purpose::STANDARD;
    let mut event: serde_json::Value =
        serde_json::from_slice(&engine.decode(b64).expect("base64")).expect("json");
    let sig = event["sig"].as_str().expect("sig").to_owned();
    let flipped = if sig.starts_with('0') { "1" } else { "0" };
    event["sig"] = serde_json::json!(format!("{flipped}{}", &sig[1..]));
    format!("Nostr {}", engine.encode(event.to_string()))
}

/// A reply's status, its fields less `Date`, and its body.
fn whole(r: &crate::common::Reply) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let fields = r
        .headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("date"))
        .cloned()
        .collect();
    (r.status, fields, r.body.clone())
}

/// FT75 (review FT-2, N3): the gate does not tell anyone whether a key is
/// a steward. A request that does not carry a valid signature gets one
/// 401, status, fields and body alike, whatever key it claims: a steward's
/// or a stranger's, with a broken signature, signed for another target, or
/// stale. Only a validly signed, fresh request by a key that is no steward
/// gets 403 `forbidden`. Nothing reaches the controller.
#[tokio::test]
async fn ft75_without_a_valid_signature_a_steward_key_is_answered_as_any_other() {
    let stranger = key(0x66);
    let h = Harness::start_with(|o| o, |d| d.stewards = Some(vec![pk(&steward())])).await;
    let body = br#"{"node":"x"}"#;
    let unverified = |signer: &stratum_node_core::NostrSecretKey, at: u64| {
        [
            with_broken_signature(&sign(signer, "POST", STEWARD, Some(body), at)),
            sign(signer, "POST", "/api/v1/admission/redeem", Some(body), at),
            sign(signer, "GET", STEWARD, None, at),
        ]
    };
    let now = h.now();
    for (steward_auth, stranger_auth) in unverified(&steward(), now)
        .into_iter()
        .zip(unverified(&stranger, now))
    {
        let a = send(h.addr, &post(STEWARD, Some(&steward_auth), body, "")).await;
        let b = send(h.addr, &post(STEWARD, Some(&stranger_auth), body, "")).await;
        assert_eq!(a.status, 401, "{}", String::from_utf8_lossy(&a.body));
        assert_eq!(whole(&a), whole(&b), "one answer for both keys");
    }
    // A stranger's stale request that verifies is 401 too, as the
    // controller answers it: the freshness aside is a steward's only.
    let stale = sign(&stranger, "POST", STEWARD, Some(body), now);
    h.clock.advance(120);
    let r = send(h.addr, &post(STEWARD, Some(&stale), body, "")).await;
    assert_eq!(r.status, 401, "a stranger's stale request");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached the controller"
    );
    // Validly signed and fresh: 403.
    let auth = sign(&stranger, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&auth), body, "")).await;
    assert_eq!(r.status, 403, "validly signed, no steward");
    assert_eq!(r.error_code(), "forbidden", "code");
}

/// FT75 (review FT-2, N2): a resend never spends a steward's window. The
/// window is charged once per event ID; the same event again, while it is
/// fresh or after it is stale, is counted in the gate-wide resend window
/// instead, at the same rate, so a party holding one captured request can
/// hold up resends (429) but never the steward's new requests, which are
/// new events.
#[tokio::test]
async fn ft75_a_resend_never_spends_the_stewards_window() {
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.admission_per_minute = 2;
            d.stewards = Some(vec![pk(&steward())]);
        },
    )
    .await;
    let body = br#"{"node":"x"}"#;
    let captured = signed(body, "", h.now());
    assert_eq!(send(h.addr, &captured).await.status, 200, "the request");
    for expected in [200, 200, 429] {
        let r = send(h.addr, &captured).await;
        assert_eq!(r.status, expected, "a fresh resend");
    }
    let r = send(h.addr, &signed(body, "", h.now())).await;
    assert_eq!(r.status, 200, "the steward's next request, its own window");
    assert_eq!(h.controller.tenant_requests().len(), 4, "four forwarded");

    // A minute on, the captured request is stale: it still goes to the
    // resend window only.
    h.clock.advance(120);
    for expected in [200, 200, 429] {
        let r = send(h.addr, &captured).await;
        assert_eq!(r.status, expected, "a stale resend");
    }
    for expected in [200, 200, 429] {
        let r = send(h.addr, &signed(body, "", h.now())).await;
        assert_eq!(r.status, expected, "the steward's own window, untouched");
    }
}

/// FT75 (review FT-3, F1): the strangers' budget is spent alike whatever
/// key a request claims, so its state, which anyone can read with a key of
/// their own (403 while it lasts, 401 once spent), says nothing about
/// whether a claimed key is a steward. A steward's validly signed request
/// is still checked and forwarded while the budget is spent.
#[tokio::test]
async fn ft75_the_strangers_budget_is_spent_alike_by_every_claimed_key() {
    let own = key(0x67);
    let other = key(0x68);
    let h = Harness::start_with(
        |o| o,
        |d| {
            d.admission_per_minute = 2;
            d.stewards = Some(vec![pk(&steward())]);
        },
    )
    .await;
    let body = br#"{"node":"x"}"#;
    for claimed in [steward(), other] {
        // Two requests that claim `claimed` and do not verify spend the
        // budget, steward or not.
        for _ in 0..2 {
            let junk =
                with_broken_signature(&sign_nonce(&claimed, "POST", STEWARD, Some(body), h.now()));
            let r = send(h.addr, &post(STEWARD, Some(&junk), body, "")).await;
            assert_eq!(r.status, 401, "junk");
        }
        let probe = sign_nonce(&own, "POST", STEWARD, Some(body), h.now());
        let r = send(h.addr, &post(STEWARD, Some(&probe), body, "")).await;
        assert_eq!(
            r.status, 401,
            "the budget reads spent after claims of either key"
        );
        // A steward is still checked and forwarded.
        let r = send(h.addr, &signed(body, "", h.now())).await;
        assert_eq!(r.status, 200, "the steward, budget spent");
        h.clock.advance(60);
    }
    // A fresh window: the probe sees budget left.
    let probe = sign_nonce(&own, "POST", STEWARD, Some(body), h.now());
    let r = send(h.addr, &post(STEWARD, Some(&probe), body, "")).await;
    assert_eq!(r.status, 403, "budget left");
}
