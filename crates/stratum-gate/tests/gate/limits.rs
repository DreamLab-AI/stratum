//! E2.15: rate limit, body limits, slow heads, stalled and slow bodies, and
//! the connection bound.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::common::{get_req, parse_reply, pk, send, sign, Harness, HOST};

fn redeem(body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "POST /api/v1/admission/redeem HTTP/1.1\r\nHost: {HOST}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

#[tokio::test]
async fn redeem_is_rate_limited() {
    let h = Harness::start_with(|o| o, |d| d.admission_per_minute = 3).await;
    for n in 0..3 {
        assert_eq!(
            send(h.addr, &redeem(b"{}")).await.status,
            200,
            "request {n}"
        );
    }
    h.clock.advance(15);
    let r = send(h.addr, &redeem(b"{}")).await;
    assert_eq!(r.status, 429, "over the limit");
    assert_eq!(r.error_code(), "too_many_requests", "code");
    assert_eq!(r.header("retry-after"), Some("45"), "retry-after");
    // Another admission route has its own window: `redeem` being over its
    // limit does not close `notice`.
    let notice = send(h.addr, &get_req("/api/v1/admission/notice", None)).await;
    assert_eq!(notice.status, 200, "notice has its own window");
    h.clock.advance(45);
    assert_eq!(
        send(h.addr, &redeem(b"{}")).await.status,
        200,
        "next window"
    );
    assert_eq!(h.controller.tenant_requests().len(), 5, "forwarded count");
}

#[tokio::test]
async fn pod_body_over_the_limit_is_413_before_reading() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/big", pk(&h.a));
    let auth = sign(&h.a, "PUT", &target, Some(b"x"), h.now());
    // Content-Length 1025 against a 1024 limit; no body is sent at all, so
    // an answer proves the gate did not wait to read it.
    let raw = format!("PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Length: 1025\r\n\r\n");
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(raw.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf))
        .await
        .expect("answered without the body")
        .expect("read");
    let r = parse_reply(&buf).expect("reply");
    assert_eq!(r.status, 413, "too large");
    assert_eq!(r.error_code(), "payload_too_large", "code");
    // At the limit is accepted.
    let body = vec![b'a'; 1024];
    assert_eq!(
        send(h.addr, &h.signed_put(&h.a, &target, &body))
            .await
            .status,
        201,
        "at the limit"
    );
    assert_eq!(h.upstream.count(), 1, "only the second forwarded");
}

#[tokio::test]
async fn admission_body_over_64_kib_is_413() {
    let h = Harness::start().await;
    let r = send(h.addr, &redeem(&vec![b' '; 64 * 1024 + 1])).await;
    assert_eq!(r.status, 413, "too large");
    assert_eq!(
        send(h.addr, &redeem(&vec![b' '; 64 * 1024])).await.status,
        200,
        "at the limit"
    );
    assert_eq!(h.controller.tenant_requests().len(), 1, "one forwarded");
}

#[tokio::test]
async fn slow_head_and_stalled_body_are_closed() {
    let h = Harness::start_with(
        |o| o.with_read_timeouts(Duration::from_millis(300), Duration::from_millis(300)),
        |_| {},
    )
    .await;
    // A head that never finishes.
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(b"GET /pods/").await.expect("write");
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "closed by the gate");
    assert!(buf.is_empty(), "no response to a slow head");
    // A pod body that stops is 408.
    let target = format!("/pods/{}/x", pk(&h.a));
    let auth = sign(&h.a, "PUT", &target, Some(b"0123456789"), h.now());
    let raw = format!("PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Length: 10\r\n\r\n01234");
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(raw.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "closed by the gate");
    let r = parse_reply(&buf).expect("a response to a stalled pod body");
    assert_eq!(r.status, 408, "stalled pod body");
    assert_eq!(r.error_code(), "request_timeout", "code");
    // An admission body that stops closes the connection with no response.
    let raw = format!(
        "POST /api/v1/admission/redeem HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 10\r\n\r\n01234"
    );
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(raw.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "closed by the gate");
    assert!(buf.is_empty(), "no response to a stalled admission body");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "nothing forwarded"
    );
    // An idle kept-alive connection is closed too.
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    let mut buf = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf)).await;
    assert!(read.is_ok(), "idle connection closed");
}

#[tokio::test]
async fn at_most_256_connections_are_served() {
    assert_eq!(stratum_gate::MAX_CONNECTIONS, 256, "the contract's bound");
    let h = Harness::start().await;
    let mut held = Vec::new();
    for _ in 0..256 {
        held.push(TcpStream::connect(h.addr).await.expect("connect"));
    }
    // Give the gate time to accept all of them.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut extra = TcpStream::connect(h.addr)
        .await
        .expect("kernel backlog accepts");
    extra
        .write_all(&get_req("/.pods", None))
        .await
        .expect("write");
    let mut buf = [0u8; 64];
    let early = tokio::time::timeout(Duration::from_millis(500), extra.read(&mut buf)).await;
    assert!(
        early.is_err(),
        "the 257th connection is not served while 256 are open"
    );
    drop(held.pop());
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), extra.read_to_end(&mut raw))
        .await
        .expect("served once a slot frees")
        .expect("read");
    assert_eq!(parse_reply(&raw).expect("reply").status, 404, "answered");
}

#[tokio::test]
async fn pod_body_past_the_whole_body_deadline_is_408_and_unspent() {
    let h = Harness::start_with(
        |o| {
            o.with_read_timeouts(Duration::from_secs(2), Duration::from_millis(300))
                .with_body_deadline(Duration::from_millis(600))
                .with_body_budget_bytes(100)
        },
        |_| {},
    )
    .await;
    let target = format!("/pods/{}/slow", pk(&h.a));
    let body = vec![b's'; 100];
    let raw = h.signed_put(&h.a, &target, &body);
    let head_end = raw.len() - body.len();
    // A body that never stalls 300 ms but is not complete within 600 ms:
    // one byte every 100 ms, the last never sent.
    let s = TcpStream::connect(h.addr).await.expect("connect");
    let (mut rd, mut wr) = s.into_split();
    wr.write_all(&raw[..head_end]).await.expect("head");
    let trickle = raw[head_end..raw.len() - 1].to_vec();
    let writer = tokio::spawn(async move {
        for byte in trickle {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if wr.write_all(&[byte]).await.is_err() {
                return;
            }
        }
    });
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), rd.read_to_end(&mut buf))
        .await
        .expect("answered before the body was complete")
        .expect("read");
    writer.abort();
    let reply = parse_reply(&buf);
    let r = reply.expect("a response");
    assert_eq!(r.status, 408, "past the whole-body deadline");
    assert_eq!(r.error_code(), "request_timeout", "code");
    // The budget came back and the event was not spent: the same bytes,
    // sent whole, go through.
    assert_eq!(send(h.addr, &raw).await.status, 201, "resent unchanged");
    assert_eq!(h.upstream.count(), 1, "only the whole one forwarded");
}

/// K06: writes to the caller have a stall deadline equal to the body stall
/// timeout. A caller that asks for a large resource and never reads is cut
/// off once the gate's writes stop making progress: the request is logged
/// (the connection task has ended and its slot is free) and the caller
/// receives far less than the whole body.
#[tokio::test]
async fn caller_that_never_reads_is_cut_off() {
    const BODY: usize = 16 * 1024 * 1024;
    let h = Harness::start_with(
        |o| o.with_read_timeouts(Duration::from_secs(10), Duration::from_millis(300)),
        |_| {},
    )
    .await;
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {BODY}\r\n\r\n"
    )
    .into_bytes();
    response.resize(response.len() + BODY, b'z');
    h.upstream.set(crate::common::Behaviour::Respond(response));
    let target = format!("/pods/{}/large", pk(&h.a));
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket
        .set_recv_buffer_size(4096)
        .expect("small receive buffer");
    let mut s = socket.connect(h.addr).await.expect("connect");
    s.write_all(&h.signed_get(&h.a, &target))
        .await
        .expect("write");
    let mut logged = false;
    for _ in 0..250 {
        if h.log.text().contains(r#""decision":"forwarded""#) {
            logged = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        logged,
        "the gate never gave up on a caller that does not read"
    );
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut buf)).await;
    assert!(buf.len() < BODY, "cut off: {} bytes of {BODY}", buf.len());
}
