//! E3b.11 and E3b.11b: concurrency, body budget and token buckets, each
//! refusing before the body is read and before the signer is asked.

use std::time::Duration;

use stratum_pod_proxy::ProxyLimits;

use crate::support::{lease, pod, request, Harness, Job};

fn bearer(n: u8) -> String {
    Harness::bearer(n)
}

/// A request head that declares a body which is never sent: an answer to
/// it can only come before the body is read.
fn put_head(n: u8, length: usize) -> Vec<u8> {
    format!(
        "PUT {} HTTP/1.1\r\nHost: job\r\nAuthorization: Bearer {}\r\nContent-Length: {length}\r\n\r\n",
        pod("reports/r"),
        bearer(n)
    )
    .into_bytes()
}

fn get(n: u8) -> Vec<u8> {
    request("GET", &pod("inputs/a"), Some(&bearer(n)), &[], None)
}

/// Sends a GET that the held gate parks, returning the job to read later.
async fn parked_get(h: &Harness, n: u8) -> Job {
    let mut job = Job::connect(&h.socket(n)).await;
    job.send(&get(n)).await;
    job
}

#[tokio::test]
async fn e3b_11_per_lease_and_total_limits_answer_busy_before_the_body() {
    let mut h = Harness::peers(vec![lease(1), lease(2)]).await;
    h.limits = ProxyLimits {
        per_lease: 2,
        total: 3,
        ..ProxyLimits::default()
    };
    h.start_proxy().await;
    h.gate.hold();
    let a1 = parked_get(&h, 1).await;
    let a2 = parked_get(&h, 1).await;
    h.gate.wait_requests(2).await;

    let busy = h.send(1, &put_head(1, 5)).await;
    assert_eq!(
        (busy.status, busy.code().as_deref()),
        (503, Some("busy")),
        "per lease: {}",
        busy.text()
    );

    let b1 = parked_get(&h, 2).await;
    h.gate.wait_requests(3).await;
    let busy = h.send(2, &put_head(2, 5)).await;
    assert_eq!(
        (busy.status, busy.code().as_deref()),
        (503, Some("busy")),
        "in all: {}",
        busy.text()
    );
    assert_eq!(
        h.signer.calls().len(),
        3,
        "the refused requests were never signed"
    );

    h.gate.release();
    for job in [a1, a2, b1] {
        assert_eq!(job.answer().await.status, 201, "parked requests complete");
    }
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        answer.status,
        201,
        "slots released after the exchanges: {}",
        answer.text()
    );
}

#[tokio::test]
async fn e3b_11_a_reservation_lasts_until_the_gate_exchange_ends_not_the_job() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.limits = ProxyLimits {
        per_lease: 1,
        total: 1,
        ..ProxyLimits::default()
    };
    h.start_proxy().await;
    h.gate.hold();
    let job = parked_get(&h, 1).await;
    h.gate.wait_requests(1).await;
    // The job goes away while the gate still holds its exchange.
    drop(job);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let busy = h.send(1, &put_head(1, 5)).await;
    assert_eq!(
        busy.code().as_deref(),
        Some("busy"),
        "still reserved: {}",
        busy.text()
    );
    h.gate.release();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        answer.status,
        201,
        "released once the exchange ended: {}",
        answer.text()
    );
}

#[tokio::test]
async fn e3b_11_the_body_budget_answers_busy_before_the_body() {
    let mut h = Harness::peers(vec![lease(1), lease(2)]).await;
    h.limits = ProxyLimits {
        body_budget_bytes: 1000,
        ..ProxyLimits::default()
    };
    h.start_proxy().await;
    h.gate.hold();
    let mut big = Job::connect(&h.socket(1)).await;
    big.send(&request(
        "PUT",
        &pod("reports/big"),
        Some(&bearer(1)),
        &[],
        Some(&[b'x'; 900]),
    ))
    .await;
    h.gate.wait_requests(1).await;
    let busy = h.send(2, &put_head(2, 101)).await;
    assert_eq!(
        busy.code().as_deref(),
        Some("busy"),
        "900 + 101 > 1000: {}",
        busy.text()
    );
    let mut fits = Job::connect(&h.socket(2)).await;
    fits.send(&request(
        "PUT",
        &pod("reports/small"),
        Some(&bearer(2)),
        &[],
        Some(&[b'y'; 100]),
    ))
    .await;
    h.gate.wait_requests(2).await;
    h.gate.release();
    assert_eq!(big.answer().await.status, 201, "big completes");
    assert_eq!(
        fits.answer().await.status,
        201,
        "a body inside the budget is served"
    );
}

#[tokio::test]
async fn e3b_11b_buckets_refuse_beyond_10_a_second_per_key_and_20_in_all() {
    let mut h = Harness::peers(vec![lease(1), lease(2)]).await;
    h.limits = ProxyLimits {
        per_lease: 64,
        total: 64,
        ..ProxyLimits::default()
    };
    h.start_proxy().await;
    // The manual clock stands still: the burst of 20 for key 1.
    for i in 0..20 {
        let answer = h.send(1, &get(1)).await;
        assert_eq!(
            answer.status,
            201,
            "request {i} inside the burst: {}",
            answer.text()
        );
    }
    let limited = h.send(1, &put_head(1, 5)).await;
    assert_eq!(
        (limited.status, limited.code().as_deref()),
        (429, Some("rate_limited")),
        "beyond the burst, before the body: {}",
        limited.text()
    );
    assert_eq!(
        limited.get("Retry-After"),
        Some("1"),
        "retry after a whole second"
    );
    // Key 2 has its own full bucket, but the all-keys bucket (burst 20) is
    // empty.
    let limited = h.send(2, &get(2)).await;
    assert_eq!(
        limited.code().as_deref(),
        Some("rate_limited"),
        "all keys: {}",
        limited.text()
    );
    assert_eq!(
        h.signer.calls().len(),
        20,
        "the refused requests were never signed"
    );

    // One second refills 10 for key 1 and 20 for all keys.
    h.clock.advance(1);
    for i in 0..10 {
        let answer = h.send(1, &get(1)).await;
        assert_eq!(
            answer.status,
            201,
            "refilled request {i}: {}",
            answer.text()
        );
    }
    let limited = h.send(1, &get(1)).await;
    assert_eq!(
        limited.code().as_deref(),
        Some("rate_limited"),
        "10 a second for one key"
    );
    for i in 0..10 {
        let answer = h.send(2, &get(2)).await;
        assert_eq!(answer.status, 201, "key 2 takes the other 10: {i}");
    }
    let limited = h.send(2, &get(2)).await;
    assert_eq!(
        limited.code().as_deref(),
        Some("rate_limited"),
        "20 a second in all"
    );
    assert_eq!(
        h.signer.calls().len(),
        40,
        "every admitted request signed once"
    );
}

#[tokio::test]
async fn e3b_11_a_lease_socket_caps_its_open_connections() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.limits = ProxyLimits {
        connections_per_socket: 2,
        ..ProxyLimits::default()
    };
    h.start_proxy().await;
    // Two connections that never send a head hold both places.
    let idle1 = Job::connect(&h.socket(1)).await;
    let idle2 = Job::connect(&h.socket(1)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut third = Job::connect(&h.socket(1)).await;
    third.send(&get(1)).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        let mut raw = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut third_stream(third), &mut raw).await;
        raw
    })
    .await
    .expect("closed promptly");
    assert!(
        answer.is_empty(),
        "closed unread: {}",
        String::from_utf8_lossy(&answer)
    );
    drop((idle1, idle2));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        h.send(1, &get(1)).await.status,
        201,
        "served once places are free"
    );
}

fn third_stream(job: Job) -> tokio::net::UnixStream {
    job.into_stream()
}
