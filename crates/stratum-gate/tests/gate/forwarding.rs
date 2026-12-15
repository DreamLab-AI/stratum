//! E2.12: the upstream request is built from the parsed parts with a fixed
//! set of headers; the response loses cookies, CORS and hop-by-hop fields.

use crate::common::{pk, send, sign, Behaviour, Harness, HOST};

#[tokio::test]
async fn only_the_fixed_headers_go_upstream() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/private/x.txt?v=1", pk(&h.a));
    let body = b"hello world";
    let auth = sign(&h.a, "PUT", &target, Some(body), h.now());
    let raw = format!(
        "PUT {target} HTTP/1.1\r\n\
         host: STRATUM.TEST\r\n\
         Authorization:   {auth}  \r\n\
         x-pod-admin-key: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\r\n\
         x-invite-token: secret\r\n\
         Cookie: session=1\r\n\
         Forwarded: for=1.2.3.4;host=evil.test;proto=https\r\n\
         X-Forwarded-For: 1.2.3.4\r\n\
         X-Forwarded-Host: evil.test\r\n\
         X-Forwarded-Proto: http\r\n\
         User-Agent: test\r\n\
         content-type: text/plain\r\n\
         Content-Length: 0011\r\n\
         accept: text/plain\r\n\
         If-Match: \"a\"\r\n\
         If-None-Match: \"b\"\r\n\
         Range: bytes=0-1\r\n\
         Accept: */*\r\n\
         Connection: keep-alive, close\r\n\
         Keep-Alive: timeout=5\r\n\
         \r\n"
    );
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    let r = send(h.addr, &bytes).await;
    assert_eq!(r.status, 201, "forwarded");
    let rec = h.upstream.last();
    let expected = format!(
        "PUT {target} HTTP/1.1\r\n\
         Host: {HOST}\r\n\
         Authorization: {auth}\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: 11\r\n\
         Accept: text/plain\r\n\
         Accept: */*\r\n\
         If-Match: \"a\"\r\n\
         If-None-Match: \"b\"\r\n\
         Range: bytes=0-1\r\n\
         Connection: close\r\n\
         \r\n"
    );
    assert_eq!(rec.head, expected, "upstream head, byte for byte");
    assert_eq!(rec.body, body, "body");
    assert_eq!(h.upstream.count(), 1, "sent once");
}

#[tokio::test]
async fn response_loses_cookies_cors_and_hop_by_hop_fields() {
    let h = Harness::start().await;
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/turtle\r\nETag: \"e\"\r\nLink: <.acl>; rel=\"acl\"\r\nWWW-Authenticate: Nostr realm=\"Solid\"\r\nSet-Cookie: a=1\r\nset-cookie: b=2\r\nAccess-Control-Allow-Origin: *\r\naccess-control-allow-credentials: true\r\nAccess-Control-Expose-Headers: ETag\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\nProxy-Authenticate: Basic\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n4\r\ndefg\r\n0\r\nX-Trailer: t\r\n\r\n"
            .to_vec(),
    ));
    let r = send(
        h.addr,
        &h.signed_get(&h.a, &format!("/pods/{}/x", pk(&h.a))),
    )
    .await;
    assert_eq!(r.status, 200, "status passed");
    assert_eq!(r.body, b"abcdefg", "body re-framed");
    for gone in [
        "set-cookie",
        "access-control-allow-origin",
        "access-control-allow-credentials",
        "access-control-expose-headers",
        "keep-alive",
        "proxy-authenticate",
        "x-trailer",
    ] {
        assert!(r.header(gone).is_none(), "{gone} removed");
    }
    for (kept, value) in [
        ("content-type", "text/turtle"),
        ("etag", "\"e\""),
        ("link", "<.acl>; rel=\"acl\""),
        ("www-authenticate", "Nostr realm=\"Solid\""),
    ] {
        assert_eq!(r.header(kept), Some(value), "{kept} kept");
    }
    assert_eq!(
        r.header("connection"),
        Some("close"),
        "the gate's own connection field"
    );
}

#[tokio::test]
async fn head_and_close_delimited_responses() {
    let h = Harness::start().await;
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 42\r\n\r\n".to_vec(),
    ));
    let target = format!("/pods/{}/x", pk(&h.a));
    let auth = sign(&h.a, "HEAD", &target, None, h.now());
    let raw = format!("HEAD {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n");
    let bytes = crate::common::send_raw(h.addr, raw.as_bytes()).await;
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "status: {text}");
    assert!(
        text.contains("Content-Length: 42\r\n"),
        "length kept for HEAD: {text}"
    );
    assert!(text.ends_with("\r\n\r\n"), "no body: {text}");
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nuntil close".to_vec(),
    ));
    let r = send(h.addr, &h.signed_get(&h.a, &target)).await;
    assert_eq!(r.body, b"until close", "close-delimited body re-framed");
}

#[tokio::test]
async fn keep_alive_serves_a_second_request_on_one_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let h = Harness::start().await;
    let one = format!("/pods/{}/one", pk(&h.a));
    let two = format!("/pods/{}/two", pk(&h.a));
    let first = format!(
        "GET {one} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {}\r\n\r\n",
        sign(&h.a, "GET", &one, None, h.now())
    );
    let second = format!(
        "GET {two} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {}\r\nConnection: close\r\n\r\n",
        sign(&h.a, "GET", &two, None, h.now())
    );
    let mut s = tokio::net::TcpStream::connect(h.addr)
        .await
        .expect("connect");
    s.write_all(first.as_bytes()).await.expect("write");
    s.write_all(second.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw);
    assert_eq!(
        text.matches("HTTP/1.1 201 Created").count(),
        2,
        "two answers: {text}"
    );
    assert_eq!(h.upstream.count(), 2, "two forwarded");
}

#[tokio::test]
async fn upstream_down_is_502_and_never_retried() {
    let h = Harness::start_with(|o| o, |_| {}).await;
    h.upstream.set(Behaviour::Close);
    let r = send(
        h.addr,
        &h.signed_get(&h.a, &format!("/pods/{}/x", pk(&h.a))),
    )
    .await;
    assert_eq!(r.status, 502, "no answer");
    assert_eq!(r.error_code(), "bad_gateway", "code");
    assert_eq!(h.upstream.count(), 1, "one attempt");
}

/// A pod server cannot forge the gate's start-hold marker: a `Stratum-Hold`
/// field on its 503 is not in the relayed list, so it is dropped (the
/// client's hold retry keys on that field).
#[tokio::test]
async fn a_pod_servers_stratum_hold_field_is_not_relayed() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/forged", pk(&h.a));
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nStratum-Hold: start\r\nStratum-Busy: gate\r\nContent-Length: 0\r\n\r\n"
            .to_vec(),
    ));
    let raw = h.signed_put(&h.a, &target, b"x");
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 503, "the pod server's own answer");
    assert_eq!(r.header("retry-after"), Some("1"), "Retry-After is relayed");
    assert_eq!(r.header("stratum-hold"), None, "the marker is not");
    assert_eq!(r.header("stratum-busy"), None, "nor the busy marker");
}
