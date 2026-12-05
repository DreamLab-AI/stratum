//! E3b.11 and E3b.11b: concurrency, body budget and token buckets, each
//! refusing before the body is read and before the signer is asked.

use std::time::Duration;

use stratum_pod_proxy::{ProxyLimits, RESULT_BURST, RESULT_REFILL_SECS};
use stratum_work_wire::proxy::ViewLeaseState;

use crate::support::{lease, pod, request, with_state, Harness, Job};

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

/// A result post on lease `n`'s socket.
fn result_post(n: u8, body: &[u8]) -> Vec<u8> {
    request(
        "POST",
        "/_lease/v1/result",
        Some(&bearer(n)),
        &[("Content-Type", "application/json")],
        Some(body),
    )
}

/// A result naming `resource`, with `outcome`.
fn result_body(outcome: &str, resource: &str) -> Vec<u8> {
    format!(r#"{{"outcome":"{outcome}","resource":"{resource}","sha256":null,"length":5}}"#)
        .into_bytes()
}

const CONFLICT: &str = r#"{"error":{"code":"conflict","message":"x"}}"#;

/// A hostile job cannot load the controller through the result route: each
/// lease has a bucket of five results refilling one every 10 s, on an ended
/// lease too, and beyond it the answer is 429 `rate_limited` with
/// `Retry-After` before the body is read.
#[tokio::test]
async fn e3b_11_the_result_route_admits_five_a_lease_then_429_before_the_body() {
    let h = Harness::new(vec![lease(1), with_state(lease(2), ViewLeaseState::Ended)]).await;
    h.controller.answer_results(409, CONFLICT);
    for n in [1, 2] {
        for i in 0..RESULT_BURST {
            let body = result_body("created", &format!("/pods/x/reports/{n}-{i}.json"));
            let answer = h.send(n, &result_post(n, &body)).await;
            assert_eq!(answer.status, 409, "lease {n}, result {i}: relayed");
        }
        // A head that declares a body it never sends: the answer can only
        // come before the body is read.
        let head = format!(
            "POST /_lease/v1/result HTTP/1.1\r\nHost: job\r\nAuthorization: Bearer \
             {}\r\nContent-Length: 64\r\n\r\n",
            bearer(n)
        );
        let limited = h.send(n, head.as_bytes()).await;
        assert_eq!(
            (limited.status, limited.code().as_deref()),
            (429, Some("rate_limited")),
            "lease {n}: {}",
            limited.text()
        );
        assert_eq!(
            limited.get("Retry-After"),
            Some(RESULT_REFILL_SECS.to_string().as_str()),
            "lease {n}: when the next token returns"
        );
    }
    let reached = usize::try_from(RESULT_BURST).expect("small") * 2;
    assert_eq!(
        h.controller.results().len(),
        reached,
        "only the burst of each lease reached the controller"
    );

    // Ten seconds later each lease has one more, and only one.
    h.clock.advance(u64::from(RESULT_REFILL_SECS));
    let body = result_body("created", "/pods/x/reports/later.json");
    let answer = h.send(1, &result_post(1, &body)).await;
    assert_eq!(answer.status, 409, "one token returned");
    let limited = h.send(1, &result_post(1, &body)).await;
    assert_eq!(limited.status, 429, "and no more: {}", limited.text());
    assert_eq!(h.controller.results().len(), reached + 1);
    assert!(h.signer.calls().is_empty(), "a result is never signed");
}

/// A legitimate job's result and its retry both pass, and the retry (the
/// same result, whatever its layout) is answered from the acknowledgement
/// the proxy holds: the controller hears it once. A different result for
/// the lease reaches the controller once, and its 409 is then repeated by
/// the proxy.
#[tokio::test]
async fn e3b_11_a_result_and_its_retry_pass_and_repeats_do_not_reach_the_controller() {
    let h = Harness::new(vec![lease(1)]).await;
    let first = result_body("created", "/pods/x/reports/r.json");
    let answer = h.send(1, &result_post(1, &first)).await;
    assert_eq!(answer.status, 200, "the result: {}", answer.text());
    let acknowledged = answer.body.clone();
    assert!(
        String::from_utf8_lossy(&acknowledged).contains("succeeded"),
        "the controller's acknowledgement"
    );

    // The retry, laid out differently: the same canonical result.
    let retry =
        br#"{ "length": 5, "sha256": null, "resource": "/pods/x/reports/r.json", "outcome": "created" }"#;
    // Were the controller asked again, it would say 409 here.
    h.controller.answer_results(409, CONFLICT);
    let again = h.send(1, &result_post(1, retry)).await;
    assert_eq!(again.status, 200, "the retry: {}", again.text());
    assert_eq!(again.body, acknowledged, "the stored acknowledgement");
    assert_eq!(
        again.get("Content-Type"),
        Some("application/json"),
        "{}",
        again.text()
    );
    assert_eq!(
        h.controller.results().len(),
        1,
        "the controller heard it once"
    );

    // A different result: the controller's 409, then the proxy's copy of it.
    let other = result_body("existing", "/pods/x/reports/r.json");
    for round in 0..2 {
        let answer = h.send(1, &result_post(1, &other)).await;
        assert_eq!(
            (answer.status, answer.code().as_deref()),
            (409, Some("conflict")),
            "round {round}: {}",
            answer.text()
        );
    }
    assert_eq!(
        h.controller.results().len(),
        2,
        "the conflicting result reached the controller once"
    );
}

/// A 409 for a lease that is only `claimed` is not final (the same result
/// is accepted once the lease has started), so it is not held: the result
/// reaches the controller again and is then recorded.
#[tokio::test]
async fn e3b_11_a_claimed_leases_409_is_not_held() {
    let h = Harness::new(vec![with_state(lease(1), ViewLeaseState::Claimed)]).await;
    let body = result_body("created", "/pods/x/reports/r.json");
    h.controller.answer_results(409, CONFLICT);
    let early = h.send(1, &result_post(1, &body)).await;
    assert_eq!(early.status, 409, "not current yet: {}", early.text());
    h.controller
        .answer_results(200, r#"{"job":"j","state":"succeeded"}"#);
    let later = h.send(1, &result_post(1, &body)).await;
    assert_eq!(later.status, 200, "asked again: {}", later.text());
    assert_eq!(
        h.controller.results().len(),
        2,
        "both reached the controller"
    );
}

/// A `resource` over 1024 bytes can never be recorded: it is 400 at the
/// proxy and not sent. One of exactly 1024 bytes is forwarded.
#[tokio::test]
async fn e3b_10_a_result_resource_over_1024_bytes_is_refused_and_not_sent() {
    let h = Harness::new(vec![lease(1)]).await;
    let resource = |len: usize| format!("/pods/x/{}", "r".repeat(len - "/pods/x/".len()));
    let long = h
        .send(1, &result_post(1, &result_body("created", &resource(1025))))
        .await;
    assert_eq!(
        (long.status, long.code().as_deref()),
        (400, Some("bad_request")),
        "{}",
        long.text()
    );
    assert!(h.controller.results().is_empty(), "not sent");
    let fits = h
        .send(1, &result_post(1, &result_body("created", &resource(1024))))
        .await;
    assert_eq!(fits.status, 200, "1024 bytes: {}", fits.text());
    assert_eq!(h.controller.results().len(), 1, "sent");
}

/// The controller's 400 (a result whose `resource` is not somewhere the
/// lease may write) is not a held answer: the same result is sent to the
/// controller again, and is recorded when the controller accepts it.
#[tokio::test]
async fn e3b_11_a_400_from_the_controller_is_not_held() {
    let h = Harness::new(vec![lease(1)]).await;
    let body = result_body("created", "/pods/x/reports/r.json");
    h.controller
        .answer_results(400, r#"{"error":{"code":"bad_request","message":"x"}}"#);
    for round in 0..2 {
        let refused = h.send(1, &result_post(1, &body)).await;
        assert_eq!(
            (refused.status, refused.code().as_deref()),
            (400, Some("bad_request")),
            "round {round}: relayed"
        );
    }
    assert_eq!(
        h.controller.results().len(),
        2,
        "each reached the controller"
    );
    h.controller
        .answer_results(200, r#"{"job":"j","state":"succeeded"}"#);
    let accepted = h.send(1, &result_post(1, &body)).await;
    assert_eq!(accepted.status, 200, "asked again: {}", accepted.text());
    assert_eq!(h.controller.results().len(), 3, "and reached it again");
}
