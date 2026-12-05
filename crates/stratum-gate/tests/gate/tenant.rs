//! Tenant routes (Step 3b-2, E3b.6; contract "Gate decisions" step 1):
//! forwarded to `tenant.sock` for an `active` member only, on the listed
//! paths and methods only, with the 64 KiB body limit of admission routes
//! and three headers.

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
