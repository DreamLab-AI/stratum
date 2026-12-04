//! The directory client and the write state: E2.14 (lease, epochs,
//! controller away), E2.20 (low space) and the gate's half of E2.22 and
//! E2.23 (pause, permits, drained, tainted, boot identifier).

use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

use crate::common::{key, ok_response, pk, send, Behaviour, Harness, HOST};

fn is(q: &std::collections::HashMap<String, String>, k: &str, v: &str) -> bool {
    q.get(k).map(String::as_str) == Some(v)
}

/// Retries `raw` until its status is `want` or two seconds pass. Before
/// each retry the clock moves on a second: a request signed again in the
/// same second has the same event ID, and an attempt forwarded upstream (or
/// refused after its replay reservation) has spent it.
async fn eventually(h: &Harness, raw: impl Fn() -> Vec<u8>, want: u16) -> u16 {
    let mut status = 0;
    for _ in 0..100 {
        status = send(h.addr, &raw()).await.status;
        if status == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        h.clock.advance(1);
    }
    status
}

#[tokio::test]
async fn no_directory_is_503_on_pod_and_admission_routes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = crate::common::Upstream::start().await;
    let clock = stratum_gate::ManualClock::new(crate::common::T0);
    let log = crate::common::LogCapture::default();
    let gate = stratum_gate::start(crate::common::options(&upstream, tmp.path(), &clock, &log))
        .await
        .expect("start");
    let a = key(1);
    let target = format!("/pods/{}/x", pk(&a));
    let raw = crate::common::get_req(
        &target,
        Some(&crate::common::sign(
            &a,
            "GET",
            &target,
            None,
            crate::common::T0,
        )),
    );
    let r = send(gate.local_addr(), &raw).await;
    assert_eq!(r.status, 503, "no directory");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    let r = send(
        gate.local_addr(),
        &crate::common::get_req("/api/v1/admission/notice", None),
    )
    .await;
    assert_eq!(r.status, 503, "admission without a directory");
    // Decision 1 still applies without a directory.
    let r = send(gate.local_addr(), &crate::common::get_req("/.pods", None)).await;
    assert_eq!(r.status, 404, "allow-list first");
    assert_eq!(upstream.count(), 0, "nothing forwarded");
    gate.shutdown().await;
}

#[tokio::test]
async fn membership_change_reaches_the_gate_without_restart() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    assert_eq!(
        send(h.addr, &h.signed_get(&h.c, &target)).await.status,
        403,
        "C refused"
    );
    let c = pk(&h.c);
    h.controller.update(|d| {
        d.rev += 1;
        d.members.push((c, "active"));
    });
    assert_eq!(
        eventually(&h, || h.signed_get(&h.c, &target), 201).await,
        201,
        "C admitted"
    );
    let b = pk(&h.b);
    h.controller.update(|d| {
        d.rev += 1;
        d.members.retain(|(pk, _)| *pk != b);
    });
    assert_eq!(
        eventually(&h, || h.signed_get(&h.b, &target), 403).await,
        403,
        "B removed"
    );
}

#[tokio::test]
async fn controller_away_lease_and_new_epoch() {
    let h = Harness::start().await;
    let own = format!("/pods/{}/x", pk(&h.a));
    h.controller.update(|d| d.rev = 50);
    h.controller
        .wait_query(Duration::from_secs(5), |q| is(q, "after", "50"))
        .await
        .expect("rev 50 applied");
    h.controller.stop().await;
    // Pod traffic continues for the lease; admission answers 503.
    h.clock.advance(299);
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &own)).await.status,
        201,
        "inside the lease"
    );
    let r = send(
        h.addr,
        &crate::common::get_req("/api/v1/admission/notice", None),
    )
    .await;
    assert_eq!(r.status, 503, "admission without the controller");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    // The lease runs out.
    h.clock.advance(1);
    let r = send(h.addr, &h.signed_get(&h.a, &own)).await;
    assert_eq!(r.status, 503, "lease over");
    // The controller returns with a new epoch and a lower revision, and
    // without B; the gate replaces its directory.
    let b = pk(&h.b);
    h.controller.update(|d| {
        d.epoch = "f0".repeat(8);
        d.rev = 1;
        d.members.retain(|(pk, _)| *pk != b);
    });
    h.controller.serve();
    assert_eq!(
        eventually(&h, || h.signed_get(&h.a, &own), 201).await,
        201,
        "lease renewed"
    );
    assert_eq!(
        send(h.addr, &h.signed_get(&h.b, &own)).await.status,
        403,
        "replaced: B gone"
    );
    let q = h
        .controller
        .wait_query(Duration::from_secs(5), |q| is(q, "epoch", &"f0".repeat(8)))
        .await
        .expect("new epoch applied");
    assert!(is(&q, "after", "1"), "revision 1 applied after 50: {q:?}");
}

#[tokio::test]
async fn directory_request_carries_the_reported_values() {
    let h = Harness::start().await;
    let first = h
        .controller
        .queries()
        .into_iter()
        .next()
        .expect("a request");
    let boot = h.gate.as_ref().expect("gate").boot_id().to_owned();
    assert_eq!(boot.len(), 32, "16 bytes in hex");
    assert!(is(&first, "gate", &boot), "boot id: {first:?}");
    assert!(
        !first.contains_key("epoch") && !first.contains_key("after"),
        "first request names no epoch"
    );
    assert!(is(&first, "wait", "30"), "wait");
    assert!(is(&first, "drained", "false"), "drained");
    assert!(is(&first, "tainted", "true"), "tainted at start");
    // The start window ends: the next request says so without waiting out
    // the parked poll.
    let since = h.controller.queries().len();
    h.clock.advance(60);
    h.controller
        .wait_query_since(since, Duration::from_secs(3), |q| is(q, "tainted", "false"))
        .await
        .expect("tainted cleared");
}

#[tokio::test]
async fn low_space_refuses_writes_and_keeps_reads() {
    let h = Harness::start_with(|o| o, |d| d.pod_writes = "low_space").await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let r = send(h.addr, &h.signed_put(&h.a, &target, b"data")).await;
    assert_eq!(r.status, 507, "write refused");
    assert_eq!(r.error_code(), "insufficient_storage", "code");
    let del = format!(
        "DELETE {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {}\r\nConnection: close\r\n\r\n",
        crate::common::sign(&h.a, "DELETE", &target, None, h.now())
    );
    assert_eq!(
        send(h.addr, del.as_bytes()).await.status,
        507,
        "delete refused"
    );
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &target)).await.status,
        201,
        "read continues"
    );
    assert_eq!(h.upstream.count(), 1, "only the read forwarded");
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "open";
    });
    assert_eq!(
        eventually(&h, || h.signed_put(&h.a, &target, b"data"), 201).await,
        201,
        "space returned"
    );
}

#[tokio::test]
async fn pause_refuses_writes_with_retry_after_and_reports_drained() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "paused";
    });
    let q = h
        .controller
        .wait_query(Duration::from_secs(3), |q| is(q, "drained", "true"))
        .await
        .expect("drained reported");
    assert!(is(&q, "after", "2"), "after the pause was applied: {q:?}");
    let r = send(h.addr, &h.signed_put(&h.a, &target, b"data")).await;
    assert_eq!(r.status, 503, "paused");
    assert_eq!(r.header("retry-after"), Some("10"), "retry-after");
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &target)).await.status,
        201,
        "reads continue"
    );
    assert_eq!(h.upstream.count(), 1, "only the read forwarded");
}

#[tokio::test]
async fn permit_is_held_until_upstream_answers_even_if_the_caller_leaves() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    // A write goes upstream and is held there; its caller disconnects.
    let raw = h.signed_put(&h.a, &target, b"held");
    let mut caller = tokio::net::TcpStream::connect(h.addr)
        .await
        .expect("connect");
    caller.write_all(&raw).await.expect("write");
    for _ in 0..100 {
        if h.upstream.count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.upstream.count(), 1, "write reached upstream");
    drop(caller);
    // The pause arrives; the gate is not drained while the write is open.
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "paused";
    });
    let q = h
        .controller
        .wait_query(Duration::from_secs(3), |q| is(q, "after", "2"))
        .await
        .expect("pause applied");
    assert!(is(&q, "drained", "false"), "permit held: {q:?}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        h.controller
            .queries()
            .iter()
            .all(|q| !is(q, "drained", "true")),
        "never drained while the write is in flight"
    );
    // The pod server answers; the request ran to completion and the gate
    // reports drained at once (the parked poll is re-sent).
    release.notify_one();
    let at = tokio::time::Instant::now();
    h.controller
        .wait_query(Duration::from_secs(3), |q| is(q, "drained", "true"))
        .await
        .expect("drained after the answer");
    assert!(
        at.elapsed() < Duration::from_secs(2),
        "re-sent at once, not after the poll wait"
    );
    assert_eq!(
        *h.upstream.answered.lock().expect("lock"),
        1,
        "upstream answered"
    );
}

#[tokio::test]
async fn unanswered_write_taints_for_sixty_seconds() {
    let h = Harness::start().await;
    let since = h.controller.queries().len();
    h.clock.advance(60);
    h.controller
        .wait_query_since(since, Duration::from_secs(3), |q| is(q, "tainted", "false"))
        .await
        .expect("start window over");
    let target = format!("/pods/{}/x", pk(&h.a));
    h.upstream.set(Behaviour::Close);
    let r = send(h.addr, &h.signed_put(&h.a, &target, b"lost")).await;
    assert_eq!(r.status, 502, "no answer from upstream");
    assert_eq!(h.upstream.count(), 1, "sent once, never retried");
    let at = h.controller.queries().len();
    h.controller
        .wait_query_since(at, Duration::from_secs(3), |q| is(q, "tainted", "true"))
        .await
        .expect("a new request reported the taint");
    // The taint lasts 60 s.
    let at = h.controller.queries().len();
    h.clock.advance(60);
    h.controller
        .wait_query_since(at, Duration::from_secs(3), |q| is(q, "tainted", "false"))
        .await
        .expect("taint over");
    // A read without an answer does not taint.
    let n = h.controller.queries().len();
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &target)).await.status,
        502,
        "read lost"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        h.controller.queries()[n..]
            .iter()
            .all(|q| is(q, "tainted", "false")),
        "reads do not taint"
    );
}

#[tokio::test]
async fn upstream_timeout_on_a_write_is_504_and_taints() {
    let h = Harness::start_with(
        |o| o.with_upstream_timeout(Duration::from_millis(300)),
        |_| {},
    )
    .await;
    let since = h.controller.queries().len();
    h.clock.advance(60);
    h.controller
        .wait_query_since(since, Duration::from_secs(3), |q| is(q, "tainted", "false"))
        .await
        .expect("start window over");
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    let target = format!("/pods/{}/x", pk(&h.a));
    let at = h.controller.queries().len();
    let r = send(h.addr, &h.signed_put(&h.a, &target, b"slow")).await;
    assert_eq!(r.status, 504, "timed out");
    assert_eq!(r.error_code(), "gateway_timeout", "code");
    h.controller
        .wait_query_since(at, Duration::from_secs(3), |q| is(q, "tainted", "true"))
        .await
        .expect("tainted");
    release.notify_one();
}

#[tokio::test]
async fn writes_racing_the_pause_never_follow_drained() {
    let h = Harness::start().await;
    let mut tasks = Vec::new();
    for n in 0..40u8 {
        let target = format!("/pods/{}/race{n}", pk(&h.a));
        let raw = h.signed_put(&h.a, &target, b"r");
        let addr = h.addr;
        tasks.push(tokio::spawn(async move { send(addr, &raw).await.status }));
        if n == 20 {
            h.controller.update(|d| {
                d.rev += 1;
                d.pod_writes = "paused";
            });
        }
    }
    h.controller
        .wait_query(Duration::from_secs(5), |q| is(q, "drained", "true"))
        .await
        .expect("drained");
    let at_drained = h.upstream.count();
    let mut statuses = Vec::new();
    for t in tasks {
        statuses.push(t.await.expect("task"));
    }
    assert_eq!(
        h.upstream.count(),
        at_drained,
        "no write reached upstream after drained"
    );
    assert!(
        statuses.iter().all(|s| *s == 201 || *s == 503),
        "each write forwarded or refused: {statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == 201).count(),
        at_drained,
        "every forwarded write was answered"
    );
}

/// Pauses or marks the volume low, then reopens, waiting each time until
/// the gate reports the revision applied.
async fn set_pod_writes(h: &Harness, value: &'static str) {
    let mut rev = 0;
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = value;
        rev = d.rev;
    });
    let rev = rev.to_string();
    h.controller
        .wait_query(Duration::from_secs(3), |q| is(q, "after", &rev))
        .await
        .expect("revision applied");
}

#[tokio::test]
async fn paused_write_is_resent_unchanged_once_writes_reopen() {
    let h = Harness::start().await;
    set_pod_writes(&h, "paused").await;
    let raw = h.signed_put(&h.a, &format!("/pods/{}/x", pk(&h.a)), b"data");
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 503, "paused");
    assert_eq!(r.header("retry-after"), Some("10"), "retry-after");
    set_pod_writes(&h, "open").await;
    assert_eq!(
        send(h.addr, &raw).await.status,
        201,
        "the identical bytes succeed"
    );
    assert_eq!(h.upstream.count(), 1, "forwarded once");
}

#[tokio::test]
async fn low_space_write_is_resent_unchanged_once_space_returns() {
    let h = Harness::start().await;
    set_pod_writes(&h, "low_space").await;
    let raw = h.signed_put(&h.a, &format!("/pods/{}/x", pk(&h.a)), b"data");
    assert_eq!(send(h.addr, &raw).await.status, 507, "low space");
    set_pod_writes(&h, "open").await;
    assert_eq!(
        send(h.addr, &raw).await.status,
        201,
        "the identical bytes succeed"
    );
}

#[tokio::test]
async fn an_upload_in_progress_holds_no_permit() {
    let h = Harness::start().await;
    let body = vec![b'u'; 600];
    let raw = h.signed_put(&h.a, &format!("/pods/{}/up", pk(&h.a)), &body);
    let head_end = raw.len() - body.len();
    // Head and half the body sent; the rest held back.
    let mut caller = tokio::net::TcpStream::connect(h.addr)
        .await
        .expect("connect");
    caller
        .write_all(&raw[..head_end + 300])
        .await
        .expect("first half");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Writes pause mid-upload: drained is reported at once.
    let since = h.controller.queries().len();
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "paused";
    });
    let q = h
        .controller
        .wait_query_since(since, Duration::from_secs(2), |q| is(q, "after", "2"))
        .await
        .expect("pause applied");
    assert!(is(&q, "drained", "true"), "no permit for an upload: {q:?}");
    // The upload finishes and is refused as paused, spending nothing.
    caller
        .write_all(&raw[head_end + 300..])
        .await
        .expect("second half");
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut caller, &mut buf)
        .await
        .expect("read");
    let r = crate::common::parse_reply(&buf).expect("reply");
    assert_eq!(r.status, 503, "paused");
    assert_eq!(r.header("retry-after"), Some("10"), "retry-after");
    assert_eq!(h.upstream.count(), 0, "not forwarded");
    set_pod_writes(&h, "open").await;
    assert_eq!(
        send(h.addr, &raw).await.status,
        201,
        "the identical bytes succeed"
    );
}

/// K02: the lease is tested again once the body is in memory. A write that
/// passed decision 3 inside the lease and finished its body after the lease
/// ran out gets the same 503 as one refused at decision 3, and nothing goes
/// upstream.
#[tokio::test]
async fn lease_is_tested_again_once_the_body_is_in() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/slow", pk(&h.a));
    // The last directory answer was at T0, so the lease ends at T0 + 300.
    h.controller.stop().await;
    h.clock.advance(299);
    // Signed at T0 + 299, so still fresh at T0 + 300.
    let raw = h.signed_put(&h.a, &target, b"0123456789");
    let r = crate::common::send_split(h.addr, &raw, 5, async { h.clock.advance(1) }).await;
    assert_eq!(r.status, 503, "lease ran out while the body arrived");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
    // Refused once the body was in (its 10 bytes are counted), not at
    // decision 3 (which would mean the clock moved before the head was
    // judged).
    let line = h
        .log
        .text()
        .lines()
        .find(|l| l.contains(r#""decision":"lease_expired""#))
        .map(str::to_owned)
        .expect("a lease_expired line");
    let entry: serde_json::Value = serde_json::from_str(&line).expect("json line");
    let head_len = u64::try_from(raw.len() - 10).expect("length");
    assert_eq!(
        entry["bytes_in"].as_u64(),
        Some(head_len + 10),
        "the body was read before the refusal: {line}"
    );
}
