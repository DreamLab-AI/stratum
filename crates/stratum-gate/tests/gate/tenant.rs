//! Tenant routes (Step 3b-2, E3b.6; contract "Gate decisions" step 1):
//! forwarded to `tenant.sock` for an `active` member only, on the listed
//! paths and methods only, with the 64 KiB body limit of admission routes
//! and three headers.

use base64::Engine as _;
use stratum_gate::PodRateLimits;
use stratum_node_core::NostrSecretKey;

use crate::common::{key, pk, send, sign, Dir, Harness, Reply, HOST, ORIGIN};

/// A provisioned key, a suspended key and a key unknown to the directory,
/// beside the harness's active A and B. (A removed member is not listed.)
const PROVISIONED: u8 = 4;
const SUSPENDED: u8 = 5;
const UNKNOWN: u8 = 7;
const APP: u8 = 62;

fn members(d: &mut Dir) {
    d.members.push((pk(&key(PROVISIONED)), "provisioned"));
    d.members.push((pk(&key(SUSPENDED)), "suspended"));
    d.app_keys.push((pk(&key(APP)), pk(&key(1))));
}

async fn harness() -> Harness {
    Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        members,
    )
    .await
}

/// A request by `key` (signed over `<ORIGIN><target>`) with extra header
/// lines, closing the connection.
fn request(
    h: &Harness,
    signer: Option<&NostrSecretKey>,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    extra: &str,
) -> Vec<u8> {
    let authorization = signer
        .map(|signer| {
            format!(
                "Authorization: {}\r\n",
                sign(signer, method, target, body, h.now())
            )
        })
        .unwrap_or_default();
    let framing = body
        .map(|body| {
            format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
        })
        .unwrap_or_default();
    let raw = format!(
        "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{authorization}{extra}{framing}\r\n"
    );
    let mut bytes = raw.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

async fn get(h: &Harness, signer: &NostrSecretKey, target: &str) -> Reply {
    send(h.addr, &request(h, Some(signer), "GET", target, None, "")).await
}

async fn post(h: &Harness, signer: &NostrSecretKey, target: &str, body: &[u8]) -> Reply {
    send(
        h.addr,
        &request(h, Some(signer), "POST", target, Some(body), ""),
    )
    .await
}

const INSTALLATION: &str = "/api/v1/installations/0123456789abcdef0123456789abcdef";

/// E3b.6: an `active` member's request on every listed path and method is
/// forwarded, target and body as sent, with `Authorization`,
/// `Content-Type` and `Content-Length` only; the controller's answer is
/// relayed without its cookie and CORS fields.
#[tokio::test]
async fn e3b_6_an_active_members_tenant_routes_are_forwarded_with_three_headers() {
    let h = harness().await;
    let body = br#"{"operation_id":"op-1"}"#;
    let gets = [
        "/api/v1/catalogue",
        "/api/v1/installations",
        INSTALLATION,
        &format!("{INSTALLATION}/jobs"),
    ];
    for target in gets {
        let r = get(&h, &h.a, target).await;
        assert_eq!(r.status, 200, "{target}: forwarded");
        assert_eq!(r.body, br#"{"ok":true}"#, "{target}: relayed");
        assert!(r.header("set-cookie").is_none(), "{target}: cookie dropped");
    }
    let posts = [
        "/api/v1/installations".to_owned(),
        format!("{INSTALLATION}/consent"),
        format!("{INSTALLATION}/run"),
        format!("{INSTALLATION}/withdraw"),
        format!("{INSTALLATION}/cleanup"),
        format!("{INSTALLATION}/resume"),
    ];
    for target in &posts {
        let raw = request(
            &h,
            Some(&h.a),
            "POST",
            target,
            Some(body),
            &format!(
                "Origin: {ORIGIN}\r\nCookie: c=1\r\nX-Forwarded-For: 1.2.3.4\r\nAccept: */*\r\n"
            ),
        );
        let r = send(h.addr, &raw).await;
        assert_eq!(r.status, 200, "{target}: forwarded");
    }
    let got = h.controller.tenant_requests();
    assert_eq!(
        got.len(),
        gets.len() + posts.len(),
        "every request reached tenant.sock"
    );
    for (req, target) in got
        .iter()
        .zip(gets.iter().map(|t| (*t).to_owned()).chain(posts.clone()))
    {
        assert_eq!(req.uri, target, "target as sent");
        let mut names: Vec<&str> = req
            .headers
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| *n != "host" && *n != "connection")
            .collect();
        names.sort_unstable();
        if req.method == "POST" {
            assert_eq!(req.body, body, "{target}: body as sent");
            assert_eq!(
                names,
                ["authorization", "content-length", "content-type"],
                "{target}: three headers only"
            );
        } else {
            assert_eq!(req.method, "GET");
            assert_eq!(names, ["authorization"], "{target}: the signature only");
        }
    }
    assert!(
        h.log.text().contains("\"decision\":\"forwarded\""),
        "logged as forwarded"
    );
}

/// SJ11 (Step 4f): the schedule route is forwarded under the tenant route
/// rule as it stands, target and body as sent, with no change to the gate:
/// `/api/v1/installations/<id>/schedule` is one more `<action>`. The rule
/// stays exact: a suspended member is refused before forwarding, and an
/// extra segment or a query is not a tenant route.
#[tokio::test]
async fn sj11_the_schedule_route_is_forwarded_under_the_existing_tenant_rule() {
    let h = harness().await;
    let target = format!("{INSTALLATION}/schedule");
    let body = br#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"s-1","action":"set","schedule":{"cron":"30 6 * * 1-5","tz":"UTC"},"missed":"skip"}"#;
    let r = post(&h, &h.a, &target, body).await;
    assert_eq!(r.status, 200, "forwarded");
    assert_eq!(
        r.body, br#"{"ok":true}"#,
        "the controller's answer is relayed"
    );
    let got = h.controller.tenant_requests();
    assert_eq!(got.len(), 1, "it reached tenant.sock once");
    assert_eq!(got[0].method, "POST", "method as sent");
    assert_eq!(got[0].uri, target, "target as sent");
    assert_eq!(got[0].body, body, "body as sent, byte for byte");
    let mut names: Vec<&str> = got[0]
        .headers
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| *n != "host" && *n != "connection")
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["authorization", "content-length", "content-type"],
        "three headers only"
    );

    // Not forwarded: a suspended member, an extra segment, a query.
    let r = post(&h, &key(SUSPENDED), &target, body).await;
    assert_eq!(r.status, 403, "a suspended member is refused at the gate");
    for not_a_route in [format!("{target}/pause"), format!("{target}?action=pause")] {
        let r = post(&h, &h.a, &not_a_route, body).await;
        assert_ne!(r.status, 200, "{not_a_route}: not a tenant route");
    }
    assert_eq!(
        h.controller.tenant_requests().len(),
        1,
        "nothing else reached tenant.sock"
    );
}

/// E3b.6: before forwarding, an application key is 403 `app_forbidden` on
/// either listener, a suspended member 403 `suspended`, and a provisioned
/// or unknown key, or a request with no well-formed signature, 403;
/// nothing reaches `tenant.sock`.
#[tokio::test]
async fn e3b_6_only_an_active_member_is_forwarded() {
    let h = harness().await;
    let proxy = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    for target in ["/api/v1/installations", INSTALLATION] {
        let r = get(&h, &key(APP), target).await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "app_forbidden"),
            "{target}: app key"
        );
        let r = send(
            proxy,
            &request(&h, Some(&key(APP)), "GET", target, None, ""),
        )
        .await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "app_forbidden"),
            "{target}: proxy listener"
        );
        let r = send(proxy, &request(&h, Some(&h.a), "GET", target, None, "")).await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "app_forbidden"),
            "{target}: member on the proxy listener"
        );
        let r = post(&h, &key(SUSPENDED), target, b"{}").await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "suspended"),
            "{target}: suspended"
        );
        for refused in [PROVISIONED, UNKNOWN] {
            let r = get(&h, &key(refused), target).await;
            assert_eq!(
                (r.status, r.error_code().as_str()),
                (403, "forbidden"),
                "{target}: key {refused}"
            );
        }
        let r = send(h.addr, &request(&h, None, "GET", target, None, "")).await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "forbidden"),
            "{target}: unsigned"
        );
        let r = send(
            h.addr,
            &request(
                &h,
                None,
                "GET",
                target,
                None,
                "Authorization: Nostr not-an-event\r\n",
            ),
        )
        .await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "forbidden"),
            "{target}: malformed"
        );
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
}

/// E3b.6: the gate forwards only the listed paths (never a lexical prefix,
/// a trailing `/`, an extra segment, an upper-case segment or a query) and
/// methods (`GET` on the catalogue; `GET` and `POST` on the installation
/// paths): anything else is 404 or 405 with `Allow`, and is not forwarded.
#[tokio::test]
async fn e3b_6_only_the_listed_paths_and_methods_are_forwarded() {
    let h = harness().await;
    for target in [
        "/api/v1/installationsX",
        "/api/v1/installations/",
        "/api/v1/installations/abc/consent/x",
        "/api/v1/installations/ABC",
        "/api/v1/installations?x=1",
        "/api/v1/catalogue?x=1",
        "/api/v1/catalogue/x",
        "/api/v1/applications",
    ] {
        let r = get(&h, &h.a, target).await;
        assert_eq!(r.status, 404, "{target}: not a tenant route");
    }
    let r = post(&h, &h.a, "/api/v1/catalogue", b"{}").await;
    assert_eq!(r.status, 405, "POST on the catalogue");
    assert_eq!(r.header("allow"), Some("GET"), "the catalogue's Allow");
    for (method, target) in [
        ("DELETE", INSTALLATION),
        ("HEAD", "/api/v1/installations"),
        ("PATCH", "/api/v1/installations"),
        ("HEAD", "/api/v1/catalogue"),
    ] {
        let r = send(h.addr, &request(&h, Some(&h.a), method, target, None, "")).await;
        assert_eq!(r.status, 405, "{method} {target}");
        let allow = if target == "/api/v1/catalogue" {
            "GET"
        } else {
            "GET, POST"
        };
        assert_eq!(r.header("allow"), Some(allow), "{method} {target}: Allow");
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
}

/// The 64 KiB limit of admission routes: a body of exactly 64 KiB is
/// forwarded, one byte more is 413 before it is read.
#[tokio::test]
async fn e3b_6_tenant_bodies_have_the_64_kib_limit() {
    let h = harness().await;
    let limit = 64 * 1024;
    let r = post(&h, &h.a, "/api/v1/installations", &vec![b' '; limit]).await;
    assert_eq!(r.status, 200, "64 KiB is forwarded");
    let r = post(&h, &h.a, "/api/v1/installations", &vec![b' '; limit + 1]).await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (413, "payload_too_large"),
        "one byte more"
    );
    assert_eq!(
        h.controller.tenant_requests().len(),
        1,
        "only the first was forwarded"
    );
}

/// The membership check rests on the directory: once its lease has run
/// out a tenant route is 503, as a pod route is, and nothing is
/// forwarded.
#[tokio::test]
async fn e3b_6_an_expired_directory_lease_forwards_nothing() {
    let h = harness().await;
    h.controller.stop().await;
    h.clock.advance(300);
    let r = get(&h, &h.a, "/api/v1/installations").await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (503, "gate_unavailable"),
        "lease over"
    );
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
}

/// A request with the given `Authorization` value, closing the connection.
fn with_authorization(
    method: &str,
    target: &str,
    authorization: &str,
    body: Option<&[u8]>,
) -> Vec<u8> {
    let framing = body
        .map(|body| {
            format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
        })
        .unwrap_or_default();
    let mut bytes = format!(
        "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nAuthorization: {authorization}\r\n{framing}\r\n"
    )
    .into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

/// `authorization` with its signature replaced by one that cannot verify:
/// a well-formed event that still names its author.
fn with_broken_signature(authorization: &str) -> String {
    let engine = base64::engine::general_purpose::STANDARD;
    let encoded = authorization.strip_prefix("Nostr ").expect("scheme");
    let mut event: serde_json::Value =
        serde_json::from_slice(&engine.decode(encoded).expect("base64")).expect("event");
    let sig = event["sig"].as_str().expect("sig").to_owned();
    let flipped = if sig.starts_with('0') { "1" } else { "0" };
    event["sig"] = serde_json::Value::from(format!("{flipped}{}", &sig[1..]));
    format!("Nostr {}", engine.encode(event.to_string()))
}

/// The log lines of tenant routes, parsed.
fn tenant_lines(h: &Harness) -> Vec<serde_json::Value> {
    h.log
        .text()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("a JSON line"))
        .filter(|line| line["route"] == "tenant")
        .collect()
}

/// The gate verifies the signature before it records a requester or
/// forwards anything. An event that names an active member but is signed
/// by no one, by another key's signature, for another target or method,
/// or outside the time window is 401 with `WWW-Authenticate: Nostr`;
/// nothing reaches `tenant.sock`, and no line logs the member as the
/// requester.
#[tokio::test]
async fn e3b_6_an_unverified_author_is_refused_401_and_logs_no_requester() {
    let h = harness().await;
    let target = "/api/v1/installations";
    let body: &[u8] = br#"{"operation_id":"op-1"}"#;
    let now = h.now();
    let forged = [
        (
            "a broken signature",
            "GET",
            with_broken_signature(&sign(&h.a, "GET", target, None, now)),
            None,
        ),
        (
            "a broken signature on a POST",
            "POST",
            with_broken_signature(&sign(&h.a, "POST", target, Some(body), now)),
            Some(body),
        ),
        (
            "a signature for another path",
            "GET",
            sign(&h.a, "GET", "/api/v1/catalogue", None, now),
            None,
        ),
        (
            "a signature for another method",
            "POST",
            sign(&h.a, "GET", target, None, now),
            Some(body),
        ),
        (
            "a signature from an hour ago",
            "GET",
            sign(&h.a, "GET", target, None, now - 3600),
            None,
        ),
    ];
    for (what, method, authorization, body) in &forged {
        let r = send(
            h.addr,
            &with_authorization(method, target, authorization, *body),
        )
        .await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (401, "unauthorized"),
            "{what}"
        );
        assert_eq!(r.header("www-authenticate"), Some("Nostr"), "{what}");
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
    let lines = tenant_lines(&h);
    assert_eq!(lines.len(), forged.len(), "one line each");
    for line in &lines {
        assert_eq!(line["decision"], "bad_signature", "{line}");
        assert!(line["requester"].is_null(), "no requester: {line}");
        assert!(
            !line.to_string().contains(&pk(&h.a)),
            "the member's key is nowhere in the line: {line}"
        );
    }

    // The same member's own request is forwarded and logged as theirs.
    let r = get(&h, &h.a, target).await;
    assert_eq!(r.status, 200, "the member's own request");
    let lines = tenant_lines(&h);
    let last = lines.last().expect("a line");
    assert_eq!(last["decision"], "forwarded");
    assert_eq!(last["requester"], pk(&h.a), "the verified signer");
}

/// The gate holds the whole body before it forwards, so an event that
/// commits to a body is held to it: a body that is not the one signed is
/// 401 and is not forwarded.
#[tokio::test]
async fn e3b_6_a_body_that_is_not_the_one_signed_is_refused() {
    let h = harness().await;
    let target = "/api/v1/installations";
    let signed: &[u8] = br#"{"operation_id":"op-1"}"#;
    let sent: &[u8] = br#"{"operation_id":"op-2"}"#;
    let authorization = sign(&h.a, "POST", target, Some(signed), h.now());
    let r = send(
        h.addr,
        &with_authorization("POST", target, &authorization, Some(sent)),
    )
    .await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (401, "unauthorized"),
        "another body"
    );
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
    let lines = tenant_lines(&h);
    assert_eq!(lines[0]["decision"], "payload_mismatch", "{}", lines[0]);

    // The signed body itself passes.
    let r = post(&h, &h.a, target, signed).await;
    assert_eq!(r.status, 200, "the body that was signed");
    assert_eq!(h.controller.tenant_requests()[0].body, signed);
}

/// Tenant routes are limited per verified member and for the whole node,
/// before anything is forwarded: over either is 429 `rate_limited` with
/// `Retry-After`. A request that only names a member, without their
/// signature, takes none of that member's tokens.
#[tokio::test]
async fn e3b_6_tenant_routes_are_rate_limited_per_member_and_for_the_node() {
    let h = Harness::start_with(
        |o| {
            o.with_tenant_rate_limits(Some(PodRateLimits {
                per_principal_rate: 1,
                per_principal_burst: 2,
                app_keys_rate: 1,
                app_keys_burst: 1,
                node_rate: 1,
                node_burst: 3,
            }))
        },
        members,
    )
    .await;
    let target = "/api/v1/installations";

    // Forged requests in A's name: each refused, none counted against A.
    for _ in 0..5 {
        let forged = with_broken_signature(&sign(&h.a, "GET", target, None, h.now()));
        let r = send(h.addr, &with_authorization("GET", target, &forged, None)).await;
        assert_eq!(r.status, 401, "forged");
    }
    for n in 0..2 {
        assert_eq!(get(&h, &h.a, target).await.status, 200, "A's request {n}");
    }
    let r = get(&h, &h.a, target).await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (429, "rate_limited"),
        "A's bucket is empty"
    );
    assert_eq!(r.header("retry-after"), Some("1"), "when a token returns");

    // B has their own bucket, and takes the node's third token.
    assert_eq!(get(&h, &h.b, target).await.status, 200, "B's first");
    let r = get(&h, &h.b, target).await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (429, "rate_limited"),
        "the node's bucket is empty although B has a token"
    );
    assert_eq!(
        h.controller.tenant_requests().len(),
        3,
        "only the admitted three were forwarded"
    );
    let limited = tenant_lines(&h)
        .iter()
        .filter(|line| line["decision"] == "tenant_rate_limited")
        .count();
    assert_eq!(limited, 2, "both refusals are logged as such");

    // A second later one token has returned to each bucket.
    h.clock.advance(1);
    assert_eq!(get(&h, &h.a, target).await.status, 200, "refilled");
    assert_eq!(h.controller.tenant_requests().len(), 4);
}

/// A grant's or request's identifier: 64 lower-case hexadecimal digits.
fn hex_id() -> String {
    "ab".repeat(32)
}

/// MG10: the four memory targets are forwarded to `tenant.sock` for an
/// active member with exactly the methods the controller serves; any
/// other method is 405 with that `Allow`.
#[tokio::test]
async fn mg10_the_memory_routes_are_forwarded_with_their_methods() {
    let h = harness().await;
    let id = hex_id();
    let revoke = format!("/api/v1/memory/grants/{id}/revoke");
    let status = format!("/api/v1/memory/remote/{id}");
    let forwarded = [
        ("GET", "/api/v1/memory/grants".to_owned()),
        ("POST", "/api/v1/memory/grants".to_owned()),
        ("POST", revoke.clone()),
        ("POST", "/api/v1/memory/remote".to_owned()),
        ("GET", status.clone()),
    ];
    for (method, target) in &forwarded {
        let r = if *method == "GET" {
            get(&h, &h.a, target).await
        } else {
            post(&h, &h.a, target, b"{}").await
        };
        assert_eq!(r.status, 200, "{method} {target}: forwarded");
    }
    let seen: Vec<(String, String)> = h
        .controller
        .tenant_requests()
        .into_iter()
        .map(|req| (req.method, req.uri))
        .collect();
    let expected: Vec<(String, String)> = forwarded
        .iter()
        .map(|(method, target)| ((*method).to_owned(), target.clone()))
        .collect();
    assert_eq!(seen, expected, "each reached tenant.sock once, as sent");

    for (method, target, allow) in [
        ("GET", revoke.as_str(), "POST"),
        ("GET", "/api/v1/memory/remote", "POST"),
        ("POST", status.as_str(), "GET"),
        ("DELETE", "/api/v1/memory/grants", "GET, POST"),
        ("HEAD", status.as_str(), "GET"),
    ] {
        let body = (method == "POST").then_some(b"{}".as_slice());
        let r = send(h.addr, &request(&h, Some(&h.a), method, target, body, "")).await;
        assert_eq!(r.status, 405, "{method} {target}");
        assert_eq!(r.header("allow"), Some(allow), "{method} {target}: Allow");
    }
    assert_eq!(
        h.controller.tenant_requests().len(),
        forwarded.len(),
        "no refused method was forwarded"
    );
}

/// MG10: `/api/v1/memory/federated`, the name a federated request is
/// signed for, is no route: 404 for any method. So is any shape near a
/// memory route: a prefix, a trailing `/`, an extra segment, an
/// identifier that is short, upper-case or not hexadecimal, a query.
/// Nothing is forwarded.
#[tokio::test]
async fn mg10_the_federated_name_and_near_shapes_are_not_routes() {
    let h = harness().await;
    let id = hex_id();
    let targets = [
        "/api/v1/memory/federated".to_owned(),
        "/api/v1/memory".to_owned(),
        "/api/v1/memory/".to_owned(),
        "/api/v1/memory/grantsX".to_owned(),
        "/api/v1/memory/grants/".to_owned(),
        "/api/v1/memory/grants?x=1".to_owned(),
        format!("/api/v1/memory/grants/{id}"),
        format!("/api/v1/memory/grants/{id}/revoke/x"),
        format!("/api/v1/memory/grants/{}/revoke", "AB".repeat(32)),
        format!("/api/v1/memory/grants/{}/revoke", "ab".repeat(31)),
        format!("/api/v1/memory/grants/{}/revoke", "zz".repeat(32)),
        "/api/v1/memory/remote/".to_owned(),
        format!("/api/v1/memory/remote/{id}/x"),
        format!("/api/v1/memory/remote/{}", "AB".repeat(32)),
        format!("/api/v1/memory/remote?x={id}"),
    ];
    for target in &targets {
        let r = get(&h, &h.a, target).await;
        assert_eq!(r.status, 404, "GET {target}");
        let r = post(&h, &h.a, target, b"{}").await;
        assert_eq!(r.status, 404, "POST {target}");
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
}

/// MG10: the memory routes take the other tenant routes' refusals before
/// forwarding: an application key is 403 `app_forbidden` on either
/// listener, a member on the proxy listener too, a suspended member 403
/// `suspended` (revoking included: the gate admits only `active`
/// members), and a provisioned or unknown key 403.
#[tokio::test]
async fn mg10_the_memory_routes_refuse_as_the_other_tenant_routes_do() {
    let h = harness().await;
    let proxy = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    let revoke = format!("/api/v1/memory/grants/{}/revoke", hex_id());
    for target in [
        "/api/v1/memory/grants",
        "/api/v1/memory/remote",
        revoke.as_str(),
    ] {
        let r = post(&h, &key(APP), target, b"{}").await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "app_forbidden"),
            "{target}: app key"
        );
        let r = send(
            proxy,
            &request(&h, Some(&h.a), "POST", target, Some(b"{}"), ""),
        )
        .await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "app_forbidden"),
            "{target}: proxy listener"
        );
        let r = post(&h, &key(SUSPENDED), target, b"{}").await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (403, "suspended"),
            "{target}: suspended"
        );
        for refused in [PROVISIONED, UNKNOWN] {
            let r = post(&h, &key(refused), target, b"{}").await;
            assert_eq!(
                (r.status, r.error_code().as_str()),
                (403, "forbidden"),
                "{target}: key {refused}"
            );
        }
    }
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing reached tenant.sock"
    );
    // Positive control: the active member is forwarded.
    let r = post(&h, &h.a, &revoke, b"{}").await;
    assert_eq!(r.status, 200);
    assert_eq!(h.controller.tenant_requests().len(), 1);
}

/// SJ68: the three secret routes of Step 4f, slice 2 are forwarded under
/// the existing tenant rule (an installation and one action segment of
/// lower-case letters, digits and `-`, so `secret-delete` passes), target
/// and body as sent, with no change to the gate's source. The body is the
/// member's signed request: the gate forwards it byte for byte and reads
/// no part of it.
#[tokio::test]
async fn sj68_the_secret_routes_are_forwarded_under_the_existing_tenant_rule() {
    let h = harness().await;
    let node = "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    let set = format!(
        r#"{{"node":"{node}","name":"api_token","value_age":"YWdlLWVuY3J5cHRpb24ub3JnL3YxCg==","operation_id":"k-1"}}"#
    );
    let delete = format!(r#"{{"node":"{node}","name":"api_token","operation_id":"k-2"}}"#);
    for (suffix, body) in [
        ("secret", set.as_bytes()),
        ("secret-delete", delete.as_bytes()),
    ] {
        let target = format!("{INSTALLATION}/{suffix}");
        let r = post(&h, &h.a, &target, body).await;
        assert_eq!(r.status, 200, "{suffix}: forwarded");
        let got = h.controller.tenant_requests();
        let last = got.last().expect("it reached tenant.sock");
        assert_eq!(last.method, "POST", "{suffix}: method as sent");
        assert_eq!(last.uri, target, "{suffix}: target as sent");
        assert_eq!(last.body, body, "{suffix}: body as sent, byte for byte");
    }
    let before = h.controller.tenant_requests().len();
    // The read route: a GET of the same shape.
    let target = format!("{INSTALLATION}/secrets");
    let r = get(&h, &h.a, &target).await;
    assert_eq!(r.status, 200, "secrets: forwarded");
    let got = h.controller.tenant_requests();
    assert_eq!(got.len(), before + 1);
    assert_eq!(got[before].method, "GET");
    assert_eq!(got[before].uri, target);

    // Not forwarded: a suspended member, a name segment, a query.
    let secret = format!("{INSTALLATION}/secret");
    let r = post(&h, &key(SUSPENDED), &secret, set.as_bytes()).await;
    assert_eq!(r.status, 403, "a suspended member is refused at the gate");
    for not_a_route in [
        format!("{secret}/api_token"),
        format!("{secret}?name=api_token"),
    ] {
        let r = post(&h, &h.a, &not_a_route, set.as_bytes()).await;
        assert_ne!(r.status, 200, "{not_a_route}: not a tenant route");
    }
    assert_eq!(
        h.controller.tenant_requests().len(),
        before + 1,
        "nothing else reached tenant.sock"
    );
}

/// SJ111: the member's egress route of Step 4f, slice 3 is forwarded under
/// the existing tenant rule, target as sent, and so is a consent that
/// carries the egress hash, byte for byte: the gate reads no part of the
/// member's signed body. The administrator's route is not a tenant route.
#[tokio::test]
async fn sj111_the_egress_route_and_a_consent_with_the_hash_are_forwarded_under_the_existing_rule()
{
    let h = harness().await;
    let target = format!("{INSTALLATION}/egress");
    let r = get(&h, &h.a, &target).await;
    assert_eq!(r.status, 200, "egress: forwarded");
    let got = h.controller.tenant_requests();
    let last = got.last().expect("it reached tenant.sock");
    assert_eq!(
        (last.method.as_str(), last.uri.as_str()),
        ("GET", target.as_str())
    );

    let consent = format!(
        r#"{{"operation_id":"c-1","grant_sha256":"{}","read_back":true,"egress_terms_sha256":"{}"}}"#,
        "ab".repeat(32),
        "cd".repeat(32)
    );
    let target = format!("{INSTALLATION}/consent");
    let r = post(&h, &h.a, &target, consent.as_bytes()).await;
    assert_eq!(r.status, 200, "consent: forwarded");
    let got = h.controller.tenant_requests();
    let last = got.last().expect("it reached tenant.sock");
    assert_eq!(last.body, consent.as_bytes(), "body as sent, byte for byte");

    let before = h.controller.tenant_requests().len();
    let admin = "/api/v1/applications/0123456789abcdef0123456789abcdef/egress";
    let r = post(&h, &h.a, admin, b"{}").await;
    assert_ne!(
        r.status, 200,
        "the administrator's route is not a tenant route"
    );
    assert_eq!(
        h.controller.tenant_requests().len(),
        before,
        "and was not forwarded"
    );
}
