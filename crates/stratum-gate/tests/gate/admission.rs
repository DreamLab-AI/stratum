//! Admission routes: forwarded to `tenant.sock` with three headers only.

use stratum_gate::ADMISSION_SIGNED_BURST;

use crate::common::{get_req, send, Harness, HOST, ORIGIN};

#[tokio::test]
async fn forwards_three_headers_to_the_tenant_socket() {
    let h = Harness::start().await;
    let body = br#"{"purpose":"stratum.admission.v1"}"#;
    let raw = format!(
        "POST /api/v1/admission/redeem?x=1 HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\nAuthorization: Nostr abc\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCookie: c=1\r\nX-Forwarded-For: 1.2.3.4\r\nx-pod-admin-key: k\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    let r = send(h.addr, &bytes).await;
    assert_eq!(r.status, 200, "forwarded");
    assert_eq!(r.body, br#"{"ok":true}"#, "body passed");
    assert!(r.header("set-cookie").is_none(), "cookie removed");
    assert!(
        r.header("access-control-allow-origin").is_none(),
        "cors removed"
    );
    let got = h.controller.tenant_requests();
    assert_eq!(got.len(), 1, "one request");
    let req = &got[0];
    assert_eq!(req.method, "POST", "method");
    assert_eq!(req.uri, "/api/v1/admission/redeem?x=1", "target");
    assert_eq!(req.body, body, "body");
    let mut names: Vec<&str> = req.headers.iter().map(|(n, _)| n.as_str()).collect();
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
        "forwarded fields"
    );
    let host = req
        .headers
        .iter()
        .find(|(n, _)| n == "host")
        .map(|(_, v)| v.as_str());
    assert_eq!(host, Some(HOST), "host set by the gate");
    assert_eq!(h.upstream.count(), 0, "nothing to the pod server");
}

#[tokio::test]
async fn admission_methods_and_names() {
    let h = Harness::start().await;
    let r = send(
        h.addr,
        format!("DELETE /api/v1/admission/redeem HTTP/1.1\r\nHost: {HOST}\r\n\r\n").as_bytes(),
    )
    .await;
    assert_eq!(r.status, 405, "method");
    let r = send(
        h.addr,
        format!("GET /api/v1/admission/notice/x HTTP/1.1\r\nHost: {HOST}\r\n\r\n").as_bytes(),
    )
    .await;
    assert_eq!(r.status, 404, "nested name");
    let r = send(
        h.addr,
        b"GET /api/v1/admission/notice HTTP/1.1\r\nHost: other.test\r\n\r\n",
    )
    .await;
    assert_eq!(r.status, 421, "host checked on admission routes");
    assert!(h.controller.tenant_requests().is_empty(), "none forwarded");
}

/// Only the admission routes the controller serves are forwarded: any
/// other name under `/api/v1/admission/`, however well formed, is 404 and
/// reaches nothing.
#[tokio::test]
async fn e2_15_only_the_served_admission_names_are_forwarded() {
    let h = Harness::start().await;
    for name in ["status", "redeem2", "x", "notice-2", "operations"] {
        for method in ["GET", "POST"] {
            let raw = format!(
                "{method} /api/v1/admission/{name} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n"
            );
            let r = send(h.addr, raw.as_bytes()).await;
            assert_eq!(
                (r.status, r.error_code().as_str()),
                (404, "not_found"),
                "{method} {name}"
            );
        }
    }
    assert!(h.controller.tenant_requests().is_empty(), "none forwarded");
    for name in ["notice", "operation"] {
        let r = send(h.addr, &get_req(&format!("/api/v1/admission/{name}"), None)).await;
        assert_eq!(r.status, 200, "{name} is served");
    }
    assert_eq!(h.controller.tenant_requests().len(), 2, "the served two");
}

/// Every admission route is limited for the whole gate: `notice` by
/// `admission_requests_per_minute` in its own window, as `redeem` is;
/// `operation` and `confirm` by the bucket they share. Over the limit is
/// 429 with `Retry-After`, and nothing is forwarded.
#[tokio::test]
async fn e2_15_every_admission_route_is_rate_limited() {
    let h = Harness::start_with(|o| o, |d| d.admission_per_minute = 2).await;
    let get = |name: &str| get_req(&format!("/api/v1/admission/{name}"), None);
    let confirm = format!(
        "POST /api/v1/admission/confirm HTTP/1.1\r\nHost: {HOST}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );

    for n in 0..2 {
        assert_eq!(send(h.addr, &get("notice")).await.status, 200, "notice {n}");
    }
    let r = send(h.addr, &get("notice")).await;
    assert_eq!(
        (r.status, r.error_code().as_str()),
        (429, "too_many_requests"),
        "notice over its limit"
    );
    assert_eq!(r.header("retry-after"), Some("60"), "the window's end");

    // `operation` and `confirm`: one bucket, whichever is asked.
    for n in 0..ADMISSION_SIGNED_BURST {
        let r = if n % 2 == 0 {
            send(h.addr, &get("operation")).await
        } else {
            send(h.addr, confirm.as_bytes()).await
        };
        assert_eq!(r.status, 200, "signed route {n}");
    }
    for (what, raw) in [
        ("operation", get("operation")),
        ("confirm", confirm.clone().into_bytes()),
    ] {
        let r = send(h.addr, &raw).await;
        assert_eq!(
            (r.status, r.error_code().as_str()),
            (429, "too_many_requests"),
            "{what} over the shared limit"
        );
        assert_eq!(
            r.header("retry-after"),
            Some("1"),
            "{what}: a token a tenth of a second"
        );
    }
    let forwarded = 2 + usize::try_from(ADMISSION_SIGNED_BURST).expect("small");
    assert_eq!(
        h.controller.tenant_requests().len(),
        forwarded,
        "nothing over a limit was forwarded"
    );

    // Time returns each allowance.
    h.clock.advance(60);
    assert_eq!(
        send(h.addr, &get("notice")).await.status,
        200,
        "next window"
    );
    assert_eq!(
        send(h.addr, &get("operation")).await.status,
        200,
        "refilled"
    );
}
