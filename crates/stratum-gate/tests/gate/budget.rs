//! The gate-wide body budget: a body larger than the whole budget is 413, a
//! body that does not fit now is 503 with `Retry-After: 1` before anything
//! is read and without spending its event, and every way a request ends
//! returns what it reserved.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use crate::common::{ok_response, parse_reply, pk, send, Behaviour, Harness, Reply};

/// The budget most tests run with: room for one 600-byte body, not two.
const BUDGET: u64 = 1000;

async fn harness(budget: u64) -> Harness {
    Harness::start_with(|o| o.with_body_budget_bytes(budget), |_| {}).await
}

/// Sends only the head of `raw` (through the blank line) and reads the
/// answer, which must come without the body being sent.
async fn send_head_only(h: &Harness, raw: &[u8]) -> Reply {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a head")
        + 4;
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(&raw[..end]).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf))
        .await
        .expect("answered without the body")
        .expect("read");
    parse_reply(&buf).expect("reply")
}

/// Resends `raw` unchanged until it is not refused for the budget (the
/// return can trail the event that frees it by a moment), and returns the
/// first other answer. A refusal for the budget spends nothing, so the same
/// bytes can be sent again.
async fn until_not_budget_refused(h: &Harness, raw: &[u8]) -> Reply {
    for _ in 0..100 {
        let r = send(h.addr, raw).await;
        if r.status != 503 {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the budget was never returned");
}

async fn wait_count(h: &Harness, n: usize) {
    for _ in 0..200 {
        if h.upstream.count() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("upstream never received request {n}");
}

#[tokio::test]
async fn body_larger_than_the_whole_budget_is_413_even_under_the_pod_limit() {
    let h = harness(512).await;
    let target = format!("/pods/{}/big", pk(&h.a));
    // 600 is under the directory's 1024-byte limit but over the budget.
    let r = send_head_only(&h, &h.signed_put(&h.a, &target, &[b'a'; 600])).await;
    assert_eq!(r.status, 413, "larger than the whole budget");
    assert_eq!(r.error_code(), "payload_too_large", "code");
    let at = format!("/pods/{}/fits", pk(&h.a));
    assert_eq!(
        send(h.addr, &h.signed_put(&h.a, &at, &[b'a'; 512]))
            .await
            .status,
        201,
        "exactly the budget is accepted"
    );
    assert_eq!(h.upstream.count(), 1, "only the second forwarded");
}

#[tokio::test]
async fn body_that_does_not_fit_now_is_503_unread_and_its_event_unspent() {
    let h = harness(BUDGET).await;
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    // A holds 600 bytes of the budget while upstream holds its answer.
    let first = h.signed_put(&h.a, &format!("/pods/{}/one", pk(&h.a)), &[b'1'; 600]);
    let addr = h.addr;
    let held = tokio::spawn(async move { send(addr, &first).await.status });
    wait_count(&h, 1).await;
    // B's 600 bytes do not fit beside A's: refused on its head alone.
    let second = h.signed_put(&h.b, &format!("/pods/{}/two", pk(&h.b)), &[b'2'; 600]);
    let r = send_head_only(&h, &second).await;
    assert_eq!(r.status, 503, "does not fit now");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    assert_eq!(r.header("retry-after"), Some("1"), "retry-after");
    assert_eq!(r.header("stratum-busy"), Some("gate"));
    assert_eq!(h.upstream.count(), 1, "B not forwarded");
    // A finishes and returns its share.
    release.notify_one();
    assert_eq!(held.await.expect("task"), 201, "A answered");
    h.upstream.set(Behaviour::Respond(ok_response()));
    // The identical bytes of B now succeed: its event was not spent.
    let r = send(h.addr, &second).await;
    assert_eq!(r.status, 201, "B resent unchanged");
    assert_eq!(
        h.upstream.last().body,
        vec![b'2'; 600],
        "B's body forwarded"
    );
}

#[tokio::test]
async fn budget_is_returned_after_success() {
    let h = harness(BUDGET).await;
    for name in ["one", "two", "three"] {
        let target = format!("/pods/{}/{name}", pk(&h.a));
        assert_eq!(
            send(h.addr, &h.signed_put(&h.a, &target, &[b'a'; 600]))
                .await
                .status,
            201,
            "{name}"
        );
    }
}

#[tokio::test]
async fn budget_is_returned_after_upstream_failure() {
    let h = harness(BUDGET).await;
    h.upstream.set(Behaviour::Close);
    let target = format!("/pods/{}/lost", pk(&h.a));
    let r = send(h.addr, &h.signed_put(&h.a, &target, &[b'a'; 600])).await;
    assert_eq!(r.status, 502, "no answer from upstream");
    assert_eq!(r.error_code(), "bad_gateway", "code");
    h.upstream.set(Behaviour::Respond(ok_response()));
    let target = format!("/pods/{}/next", pk(&h.a));
    assert_eq!(
        send(h.addr, &h.signed_put(&h.a, &target, &[b'a'; 600]))
            .await
            .status,
        201,
        "budget returned"
    );
}

#[tokio::test]
async fn budget_is_returned_after_the_caller_leaves_during_the_exchange() {
    let h = harness(BUDGET).await;
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    let raw = h.signed_put(&h.a, &format!("/pods/{}/left", pk(&h.a)), &[b'a'; 600]);
    let mut caller = TcpStream::connect(h.addr).await.expect("connect");
    caller.write_all(&raw).await.expect("write");
    wait_count(&h, 1).await;
    drop(caller);
    // Still held: the exchange runs on without its caller.
    let next = h.signed_put(&h.b, &format!("/pods/{}/next", pk(&h.b)), &[b'b'; 600]);
    assert_eq!(
        send_head_only(&h, &next).await.status,
        503,
        "held while the exchange runs"
    );
    h.upstream.set(Behaviour::Respond(ok_response()));
    release.notify_one();
    let r = until_not_budget_refused(&h, &next).await;
    assert_eq!(r.status, 201, "returned when the exchange ended");
}

#[tokio::test]
async fn budget_is_returned_after_the_caller_leaves_mid_body() {
    let h = harness(BUDGET).await;
    let raw = h.signed_put(&h.a, &format!("/pods/{}/cut", pk(&h.a)), &[b'a'; 600]);
    let end = raw.len() - 500;
    let mut caller = TcpStream::connect(h.addr).await.expect("connect");
    caller.write_all(&raw[..end]).await.expect("write");
    // Wait until the gate holds the reservation, then leave.
    let next = h.signed_put(&h.b, &format!("/pods/{}/next", pk(&h.b)), &[b'b'; 600]);
    let mut seen_held = false;
    for _ in 0..100 {
        if send_head_only(&h, &next).await.status == 503 {
            seen_held = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(seen_held, "the upload in progress holds the budget");
    drop(caller);
    let r = until_not_budget_refused(&h, &next).await;
    assert_eq!(r.status, 201, "returned when the upload was cut");
    assert_eq!(h.upstream.count(), 1, "the cut upload was never forwarded");
}

#[tokio::test]
async fn replay_refusal_returns_the_budget_and_the_permit() {
    let h = harness(600).await;
    let raw = h.signed_put(&h.a, &format!("/pods/{}/once", pk(&h.a)), &[b'a'; 600]);
    assert_eq!(send(h.addr, &raw).await.status, 201, "first use");
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 401, "replay");
    assert_eq!(r.error_code(), "unauthorized", "code");
    let other = h.signed_put(&h.a, &format!("/pods/{}/other", pk(&h.a)), &[b'a'; 600]);
    assert_eq!(
        send(h.addr, &other).await.status,
        201,
        "budget returned after the replay refusal"
    );
    // No permit is left behind either: a pause reports drained.
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "paused";
    });
    h.controller
        .wait_query(Duration::from_secs(3), |q| {
            q.get("drained").map(String::as_str) == Some("true")
        })
        .await
        .expect("drained");
}
