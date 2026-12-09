//! Forum tier, slice S2: the steward route at the gate
//! (`docs/expectations/forum-tier.md`, FT10's steward half, FT42, FT43,
//! FT46). The gate verifies no signature here; it confines the route and
//! forwards it to `tenant.sock`, which authenticates it.

use std::time::Duration;

use crate::common::{get_req, key, pk, send, sign, Harness, HOST};
use crate::suspension::apply;

const STEWARD: &str = "/api/v1/steward/invitations";
const FORUM: &str = "https://forum.example";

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
        |d| d.app_keys.push((pk(&app), pk(&key(1)))),
    )
    .await;
    let body = br#"{"node":"x"}"#;
    let raw = post(
        STEWARD,
        Some("Nostr abc"),
        body,
        "Cookie: c=1\r\nX-Forwarded-For: 1.2.3.4\r\nAccept: */*\r\nx-pod-admin-key: k\r\n",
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
    assert!(
        line["requester"].is_null(),
        "no requester: nothing verified"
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
        send(h.addr, &post(STEWARD, None, &at_limit, ""))
            .await
            .status,
        200,
        "at the limit"
    );
    let over = format!(
        "POST {STEWARD} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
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
    let h = Harness::start_with(|o| o, |d| d.admission_per_minute = 1).await;
    let redeem = post("/api/v1/admission/redeem", None, b"{}", "");
    let steward = post(STEWARD, None, b"{}", "");
    assert_eq!(send(h.addr, &steward).await.status, 200, "steward 1");
    let r = send(h.addr, &steward).await;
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
    let h = Harness::start_with(|o| o, |d| d.browser_origins = Some(vec![FORUM.to_owned()])).await;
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
    let r = send(h.addr, &post(STEWARD, None, b"{}", &origin)).await;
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

/// FT46: a steward who is not a member gains nothing at the gate: its
/// signed requests to a pod are 403 at decision 6, to a tenant route 403,
/// and the administrator's routes are no route at all (404).
#[tokio::test]
async fn ft46_a_steward_who_is_no_member_gains_nothing_else() {
    let h = Harness::start().await;
    let steward = key(0x44);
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
    // A directory change does not make a steward of anyone: the gate holds
    // no steward list.
    apply(&h, |d| d.admission_per_minute = 31).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let r = send(h.addr, &h.signed_get(&steward, &pod)).await;
    assert_eq!(r.status, 403, "still not a member");
}
