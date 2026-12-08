//! E2.10: refusals the gate makes without contacting the pod server, written
//! as raw bytes on a socket, with an upstream that records every request it
//! receives and must record none.

use crate::common::{pk, send, send_raw, sign, Harness, HOST, ORIGIN};

/// `(name, raw request, expected status, expected code)`.
#[expect(clippy::too_many_lines, reason = "the E2.10 table, one row per case")]
fn cases(h: &Harness) -> Vec<(String, Vec<u8>, u16, &'static str)> {
    let a = pk(&h.a);
    let b = pk(&h.b);
    let upper = a.to_uppercase();
    let short = &a[..63];
    let get = |target: &str| {
        format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").into_bytes()
    };
    let mut out: Vec<(String, Vec<u8>, u16, &'static str)> = Vec::new();
    let mut add = |name: &str, raw: Vec<u8>, status: u16, code: &'static str| {
        out.push((name.to_owned(), raw, status, code));
    };
    // Outside the allow-list: 404.
    for target in [
        format!("/_admin/provision/{a}"),
        "/.pods".to_owned(),
        "/api/accounts/new".to_owned(),
        "/pods/check/alice".to_owned(),
        "/login/password".to_owned(),
        "/pay/x".to_owned(),
        "/proxy".to_owned(),
        "/.well-known/solid".to_owned(),
        "/.notifications".to_owned(),
        // `/` itself is the front page (see `web.rs`); nothing beside it is.
        "/index.html".to_owned(),
        "/_stratum".to_owned(),
        "/_stratum/".to_owned(),
        "/pods/".to_owned(),
        format!("/pods/{upper}/"),
        format!("/pods/{short}/"),
        format!("/pods/{a}"),
        format!("/pods/{a}.acl/y"),
        format!("/pods/{a}.acl/"),
        "/api/v1/admission/".to_owned(),
        "/api/v1/admission/../x".to_owned(),
        "/internal/v1/directory".to_owned(),
    ] {
        add(
            &format!("allow-list {target}"),
            get(&target),
            404,
            "not_found",
        );
    }
    // The same with a POST to the admin route, signed and with the admin key.
    let admin = format!("/_admin/provision/{a}");
    add(
        "signed admin provision",
        format!(
            "POST {admin} HTTP/1.1\r\nHost: {HOST}\r\nx-pod-admin-key: k\r\nAuthorization: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            sign(&h.a, "POST", &admin, None, h.now())
        )
        .into_bytes(),
        404,
        "not_found",
    );
    // Path shape: 400.
    for target in [
        format!("/pods/{a}/a%20b"),
        format!("/pods/{a}/a b"),
        format!("/pods/{a}/x;p"),
        format!("/pods/{a}/x\\y"),
        format!("/pods/{a}/./x"),
        format!("/pods/{a}/../{b}/x"),
        format!("/pods/{a}//x"),
        format!("/pods/{a}/x#f"),
        format!("/pods/{a}/caf\u{e9}"),
    ] {
        let raw = format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
            .into_bytes();
        add(&format!("path shape {target:?}"), raw, 400, "bad_request");
    }
    // Grammar: 400.
    let p = format!("/pods/{a}/x");
    let grammar: Vec<(&str, String)> = vec![
        ("absolute form", format!("GET {ORIGIN}{p} HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("asterisk form", format!("OPTIONS * HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("authority form", format!("CONNECT {HOST}:443 HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("http/1.0", format!("GET {p} HTTP/1.0\r\nHost: {HOST}\r\n\r\n")),
        ("http/2 preface", "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned()),
        ("two hosts", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nHost: {HOST}\r\n\r\n")),
        ("two authorizations", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Nostr a\r\nAuthorization: Nostr b\r\n\r\n")),
        ("two content-lengths", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\nx")),
        ("two content-types", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Type: a/b\r\nContent-Type: a/b\r\nContent-Length: 0\r\n\r\n")),
        ("two origins", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\nOrigin: {ORIGIN}\r\n\r\n")),
        ("transfer-encoding", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n0\r\n\r\n")),
        ("te with cl", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\nx")),
        ("connection names a field", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nConnection: Authorization\r\n\r\n")),
        ("connection upgrade", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nConnection: keep-alive, Upgrade\r\n\r\n")),
        ("upgrade", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nUpgrade: websocket\r\n\r\n")),
        ("expect", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n")),
        ("put without length", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("negative length", format!("PUT {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: -1\r\n\r\n")),
        ("get with body", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 2\r\n\r\nab")),
        ("missing host", format!("GET {p} HTTP/1.1\r\n\r\n")),
        ("folded field", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nX-A: a\r\n b\r\n\r\n")),
        ("space before colon", format!("GET {p} HTTP/1.1\r\nHost : {HOST}\r\n\r\n")),
        ("bare lf", format!("GET {p} HTTP/1.1\nHost: {HOST}\n\n")),
        ("bare cr", format!("GET {p} HTTP/1.1\rHost: {HOST}\r\n\r\n")),
        ("control byte in value", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nX-A: a\x00b\r\n\r\n")),
        ("query character", format!("GET {p}?a=<b> HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("query quote", format!("GET {p}?a=\"b\" HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("leading blank line", format!("\r\nGET {p} HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("double space", format!("GET  {p} HTTP/1.1\r\nHost: {HOST}\r\n\r\n")),
        ("head over 16 KiB", format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nX-Pad: {}\r\n\r\n", "a".repeat(17 * 1024))),
    ];
    for (name, raw) in grammar {
        add(
            &format!("grammar {name}"),
            raw.into_bytes(),
            400,
            "bad_request",
        );
    }
    // Host and Origin.
    add(
        "wrong host",
        format!("GET {p} HTTP/1.1\r\nHost: 127.0.0.1:7461\r\nConnection: close\r\n\r\n")
            .into_bytes(),
        421,
        "misdirected_request",
    );
    add(
        "host with other port",
        format!("GET {p} HTTP/1.1\r\nHost: {HOST}:8443\r\nConnection: close\r\n\r\n").into_bytes(),
        421,
        "misdirected_request",
    );
    add(
        "wrong origin",
        format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://evil.test\r\nConnection: close\r\n\r\n").into_bytes(),
        403,
        "forbidden",
    );
    add(
        "origin over http",
        format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: http://{HOST}\r\nConnection: close\r\n\r\n").into_bytes(),
        403,
        "forbidden",
    );
    // Methods.
    for method in ["POST", "PATCH", "OPTIONS", "PROPFIND", "get", "TRACE"] {
        let raw = format!("{method} {p} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        add(
            &format!("method {method}"),
            raw.into_bytes(),
            405,
            "method_not_allowed",
        );
    }
    let root_acl = format!("/pods/{a}.acl");
    add(
        "delete root acl",
        format!(
            "DELETE {root_acl} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {}\r\nConnection: close\r\n\r\n",
            sign(&h.a, "DELETE", &root_acl, None, h.now())
        )
        .into_bytes(),
        405,
        "method_not_allowed",
    );
    out
}

#[tokio::test]
async fn refusals_never_reach_the_pod_server() {
    let h = Harness::start().await;
    let before = h.upstream.count();
    assert_eq!(
        before, 0,
        "nothing forwarded while waiting for the directory"
    );
    for (name, raw, status, code) in cases(&h) {
        let bytes = send_raw(h.addr, &raw).await;
        let reply =
            crate::common::parse_reply(&bytes).unwrap_or_else(|| panic!("{name}: no response"));
        assert_eq!(reply.status, status, "{name}: status");
        assert_eq!(reply.error_code(), code, "{name}: code");
        assert_eq!(
            reply.header("content-type"),
            Some("application/json"),
            "{name}: error body is json"
        );
        assert!(reply.header("set-cookie").is_none(), "{name}: no cookie");
    }
    assert_eq!(
        h.upstream.count(),
        0,
        "the recording upstream received nothing"
    );
}

#[tokio::test]
async fn method_refusal_names_the_allowed_methods() {
    let h = Harness::start().await;
    let a = pk(&h.a);
    let raw = format!("POST /pods/{a}/x HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 0\r\n\r\n");
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.header("allow"), Some("GET, HEAD, PUT, DELETE"), "allow");
    let raw = format!("DELETE /pods/{a}.acl HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.status, 405, "root acl delete");
    assert_eq!(
        r.header("allow"),
        Some("GET, HEAD, PUT"),
        "allow without delete"
    );
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

#[tokio::test]
async fn host_is_case_insensitive_and_origin_may_be_absent() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let auth = sign(&h.a, "GET", &target, None, h.now());
    let raw = format!(
        "GET {target} HTTP/1.1\r\nHost: STRATUM.test\r\nOrigin: {ORIGIN}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n"
    );
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.status, 201, "forwarded");
    assert_eq!(h.upstream.count(), 1, "one request upstream");
}
