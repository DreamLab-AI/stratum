//! Admission routes: forwarded to `tenant.sock` with three headers only.

use crate::common::{send, Harness, HOST, ORIGIN};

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
