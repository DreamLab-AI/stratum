//! Gate decisions 5 to 9 against the stand-ins: signatures, membership of
//! both ends, and the replay cache (E2.13).

use std::sync::Arc;
use std::time::Duration;

use stratum_gate::{GateHandle, ManualClock};
use stratum_node_core::NostrSecretKey;

use crate::common::{
    get_req, key, options, pk, put_req, send, sign, Controller, Dir, Harness, LogCapture, Upstream,
    T0,
};

#[tokio::test]
async fn unsigned_is_401_with_challenge() {
    let h = Harness::start().await;
    let r = send(h.addr, &get_req(&format!("/pods/{}/x", pk(&h.a)), None)).await;
    assert_eq!(r.status, 401, "unsigned");
    assert_eq!(r.header("www-authenticate"), Some("Nostr"), "challenge");
    let r = send(
        h.addr,
        &get_req(&format!("/pods/{}/x", pk(&h.a)), Some("Nostr !!!")),
    )
    .await;
    assert_eq!(r.status, 401, "not base64");
    assert_eq!(r.header("www-authenticate"), Some("Nostr"), "challenge");
    let r = send(
        h.addr,
        &get_req(&format!("/pods/{}/x", pk(&h.a)), Some("Basic YTpi")),
    )
    .await;
    assert_eq!(r.status, 401, "other scheme");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

#[tokio::test]
async fn member_reaches_own_and_other_active_pods() {
    let h = Harness::start().await;
    let own = format!("/pods/{}/private/x.txt", pk(&h.a));
    let r = send(h.addr, &h.signed_put(&h.a, &own, b"hello")).await;
    assert_eq!(r.status, 201, "own write forwarded");
    let other = format!("/pods/{}/private/x.txt", pk(&h.b));
    let r = send(h.addr, &h.signed_get(&h.a, &other)).await;
    assert_eq!(
        r.status, 201,
        "cross-pod read is left to the pod server's ACL"
    );
    assert_eq!(h.upstream.count(), 2, "both forwarded");
}

#[tokio::test]
async fn non_member_is_403_before_any_signature_check() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&h.c, &target)).await;
    assert_eq!(r.status, 403, "non-member");
    assert_eq!(r.error_code(), "forbidden", "code");
    // A header naming C but signed by A (a broken signature) is still 403:
    // no signature is verified for a key outside the directory.
    let forged = forge_author(&sign(&h.a, "GET", &target, None, h.now()), &h.c);
    let r = send(h.addr, &get_req(&target, Some(&forged))).await;
    assert_eq!(r.status, 403, "unverified non-member");
    // The same forgery naming B, a member, fails verification: 401.
    let forged = forge_author(&sign(&h.a, "GET", &target, None, h.now()), &h.b);
    let r = send(h.addr, &get_req(&target, Some(&forged))).await;
    assert_eq!(r.status, 401, "member with a bad signature");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// Rewrites the `pubkey` of a signed header, breaking its signature.
fn forge_author(header: &str, to: &NostrSecretKey) -> String {
    use base64::Engine as _;
    let token = header.strip_prefix("Nostr ").expect("scheme");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .expect("base64");
    let mut event: serde_json::Value = serde_json::from_slice(&json).expect("json");
    event["pubkey"] = serde_json::Value::String(pk(to));
    format!(
        "Nostr {}",
        base64::engine::general_purpose::STANDARD.encode(event.to_string())
    )
}

#[tokio::test]
async fn signature_checks_are_401() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    let now = h.now();
    let cases = [
        (
            "other path",
            sign(&h.a, "GET", &format!("/pods/{}/y", pk(&h.a)), None, now),
        ),
        ("other method", sign(&h.a, "HEAD", &target, None, now)),
        ("too old", sign(&h.a, "GET", &target, None, now - 61)),
        ("too new", sign(&h.a, "GET", &target, None, now + 61)),
        (
            "query added",
            sign(&h.a, "GET", &format!("{target}?a=1"), None, now),
        ),
    ];
    for (name, auth) in cases {
        let r = send(h.addr, &get_req(&target, Some(&auth))).await;
        assert_eq!(r.status, 401, "{name}");
        assert_eq!(r.error_code(), "unauthorized", "{name}: code");
    }
    // Another origin.
    let url = format!("https://other.test{target}");
    let auth =
        h.a.sign_request(
            &stratum_node_core::ExpectedRequest::new("GET", &url, None),
            stratum_node_core::UnixTime::from_secs(now),
            &[9; 32],
        )
        .expect("sign");
    let r = send(h.addr, &get_req(&target, Some(&auth))).await;
    assert_eq!(r.status, 401, "other origin");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

#[tokio::test]
async fn the_url_includes_the_query_exactly_as_received() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x?b=2&a=%41+c", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&h.a, &target)).await;
    assert_eq!(r.status, 201, "forwarded");
    assert!(
        h.upstream
            .last()
            .head
            .starts_with(&format!("GET {target} HTTP/1.1\r\n")),
        "query forwarded as received"
    );
    let empty = format!("/pods/{}/x?", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&h.a, &empty)).await;
    assert_eq!(r.status, 201, "empty query forwarded");
    assert!(
        h.upstream
            .last()
            .head
            .starts_with(&format!("GET {empty} HTTP/1.1\r\n")),
        "the bare ? is kept"
    );
}

#[tokio::test]
async fn owner_must_be_active() {
    let d = key(4);
    let p = key(5);
    let (dk, pkey) = (pk(&d), pk(&p));
    let h = Harness::start_with(
        |o| o,
        |dir| {
            dir.members.push((pkey.clone(), "provisioned"));
        },
    )
    .await;
    // D is no member: 404 on its pod.
    let r = send(h.addr, &h.signed_get(&h.a, &format!("/pods/{dk}/x"))).await;
    assert_eq!(r.status, 404, "owner not a member");
    // P is provisioned: others get 404, P reaches its own pod only.
    let r = send(h.addr, &h.signed_get(&h.a, &format!("/pods/{pkey}/x"))).await;
    assert_eq!(r.status, 404, "provisioned owner, other requester");
    let r = send(h.addr, &h.signed_get(&p, &format!("/pods/{pkey}/x"))).await;
    assert_eq!(r.status, 201, "provisioned owner reaches own pod");
    let r = send(h.addr, &h.signed_get(&p, &format!("/pods/{}/x", pk(&h.a)))).await;
    assert_eq!(
        r.status, 403,
        "provisioned member is not a requester elsewhere"
    );
    assert_eq!(h.upstream.count(), 1, "one forwarded");
}

#[tokio::test]
async fn replayed_event_is_401() {
    let h = Harness::start().await;
    let raw = h.signed_get(&h.a, &format!("/pods/{}/x", pk(&h.a)));
    assert_eq!(send(h.addr, &raw).await.status, 201, "first");
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 401, "replay");
    assert_eq!(h.upstream.count(), 1, "forwarded once");
    // Kept until created_at + 60, then purged; by then it is stale anyway.
    h.clock.advance(60);
    assert_eq!(send(h.addr, &raw).await.status, 401, "still kept at +60");
    h.clock.advance(1);
    assert_eq!(send(h.addr, &raw).await.status, 401, "stale at +61");
    assert_eq!(h.upstream.count(), 1, "never forwarded again");
}

#[tokio::test]
async fn concurrent_duplicates_forward_exactly_once() {
    let h = Harness::start().await;
    let raw = Arc::new(h.signed_get(&h.a, &format!("/pods/{}/x", pk(&h.a))));
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let raw = Arc::clone(&raw);
        let addr = h.addr;
        tasks.push(tokio::spawn(async move { send(addr, &raw).await.status }));
    }
    let mut statuses = Vec::new();
    for t in tasks {
        statuses.push(t.await.expect("task"));
    }
    assert_eq!(
        statuses.iter().filter(|s| **s == 201).count(),
        1,
        "one forwarded: {statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == 401).count(),
        15,
        "the rest refused: {statuses:?}"
    );
    assert_eq!(h.upstream.count(), 1, "upstream saw one");
}

#[tokio::test]
async fn full_cache_refuses_and_keeps_live_entries() {
    let h = Harness::start_with(|o| o.with_replay_capacity(2), |_| {}).await;
    let target = |n: u8| format!("/pods/{}/f{n}", pk(&h.a));
    let first = h.signed_get(&h.a, &target(1));
    assert_eq!(send(h.addr, &first).await.status, 201, "one");
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &target(2))).await.status,
        201,
        "two"
    );
    let r = send(h.addr, &h.signed_get(&h.a, &target(3))).await;
    assert_eq!(r.status, 503, "full");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    assert_eq!(
        send(h.addr, &first).await.status,
        401,
        "live entry not evicted"
    );
    assert_eq!(h.upstream.count(), 2, "two forwarded");
    // Once the first two expire there is room again.
    h.clock.advance(61);
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &target(4))).await.status,
        201,
        "room"
    );
}

#[tokio::test]
async fn refused_requests_are_not_recorded() {
    // C's request is refused at the membership check; once C is admitted the
    // same signed request is forwarded, so the refusal recorded nothing.
    let h = Harness::start().await;
    let raw = h.signed_get(&h.c, &format!("/pods/{}/x", pk(&h.a)));
    assert_eq!(send(h.addr, &raw).await.status, 403, "not yet a member");
    let c = pk(&h.c);
    h.controller.update(|d| {
        d.rev += 1;
        d.members.push((c, "active"));
    });
    let mut status = 0;
    for _ in 0..100 {
        status = send(h.addr, &raw).await.status;
        if status != 403 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, 201, "forwarded after admission");
    assert_eq!(h.upstream.count(), 1, "once");
}

#[tokio::test]
async fn events_from_before_start_are_refused_for_sixty_seconds() {
    // A simulated restart: a new gate starts at T0 + 100 while events signed
    // at T0 + 95 (perhaps already spent at the previous gate) are fresh.
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let a = key(1);
    let _controller = Controller::start(tmp.path(), Dir::new(vec![(pk(&a), "active")]));
    let clock = stratum_gate::ManualClock::new(T0 + 100);
    let log = LogCapture::default();
    let gate = stratum_gate::start(options(&upstream, tmp.path(), &clock, &log))
        .await
        .expect("start");
    let addr = gate.local_addr();
    let target = format!("/pods/{}/x", pk(&a));
    for _ in 0..250 {
        if send(addr, &get_req(&target, None)).await.status != 503 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let old = get_req(&target, Some(&sign(&a, "GET", &target, None, T0 + 95)));
    let r = send(addr, &old).await;
    assert_eq!(r.status, 401, "dated before the gate's start");
    let fresh = get_req(&target, Some(&sign(&a, "GET", &target, None, T0 + 100)));
    assert_eq!(send(addr, &fresh).await.status, 201, "dated at start");
    // At the last second of the first 60, an event from before start that
    // is still inside the signing window is refused.
    clock.set(T0 + 159);
    let late = get_req(&target, Some(&sign(&a, "GET", &target, None, T0 + 99)));
    assert_eq!(
        send(addr, &late).await.status,
        401,
        "still inside the first 60 s"
    );
    assert_eq!(upstream.count(), 1, "one forwarded");
    gate.shutdown().await;
}

/// Finding 17 (option b): a pod mutation dated more than 5 s ahead of the
/// gate's clock is refused at all times, with a message that names the
/// client's clock; 5 s ahead is accepted; reads are not held to it.
#[tokio::test]
async fn a_mutation_dated_more_than_five_seconds_ahead_is_refused_and_five_is_accepted() {
    let h = Harness::start().await;
    let target = |n: u32| format!("/pods/{}/ahead{n}", pk(&h.a));
    let put = |n: u32, at: u64| {
        let t = target(n);
        put_req(&t, &sign(&h.a, "PUT", &t, Some(b"x"), at), b"x")
    };
    let late = send(h.addr, &put(1, T0 + 6)).await;
    assert_eq!(late.status, 401, "6 s ahead");
    assert!(
        String::from_utf8_lossy(&late.body).contains("clock is ahead"),
        "{:?}",
        String::from_utf8_lossy(&late.body)
    );
    assert_eq!(send(h.addr, &put(2, T0 + 5)).await.status, 201, "5 s ahead");
    assert_eq!(send(h.addr, &put(3, T0 + 4)).await.status, 201, "4 s ahead");
    // A read dated 6 s ahead is still inside the 60 s skew: unchanged.
    let t = target(9);
    let read = get_req(&t, Some(&sign(&h.a, "GET", &t, None, T0 + 6)));
    assert_ne!(send(h.addr, &read).await.status, 401, "reads are unchanged");
}

/// A gate at clock `at` over a fresh upstream, ready to serve (the member
/// directory has loaded). The caller shuts it down.
async fn gate_at(
    tmp: &std::path::Path,
    a: &NostrSecretKey,
    at: u64,
) -> (GateHandle, ManualClock, std::net::SocketAddr, Controller) {
    gate_at_with(tmp, a, at, |o| o).await
}

/// [`gate_at`] with the options changed first.
async fn gate_at_with(
    tmp: &std::path::Path,
    a: &NostrSecretKey,
    at: u64,
    change: impl FnOnce(stratum_gate::GateOptions) -> stratum_gate::GateOptions,
) -> (GateHandle, ManualClock, std::net::SocketAddr, Controller) {
    let upstream = Upstream::start().await;
    let controller = Controller::start(tmp, Dir::new(vec![(pk(a), "active")]));
    let clock = ManualClock::new(at);
    let log = LogCapture::default();
    let gate = stratum_gate::start(change(options(&upstream, tmp, &clock, &log)))
        .await
        .expect("start");
    let addr = gate.local_addr();
    let target = format!("/pods/{}/x", pk(a));
    for _ in 0..250 {
        if send(addr, &get_req(&target, None)).await.status != 503 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (gate, clock, addr, controller)
}

/// Finding 17 (option b), the same-second restart: a gate at second N
/// accepts a PUT dated N + 5 (the allowance is inclusive). The gate restarts
/// in the same second, so its start is N and its floor N + 5. The same bytes
/// are refused after the restart, through N + 65, and the hold ends at N + 66.
#[tokio::test]
async fn a_same_second_restart_does_not_let_the_boundary_event_replay() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let a = key(1);
    let target = format!("/pods/{}/same", pk(&a));
    let raw = put_req(&target, &sign(&a, "PUT", &target, Some(b"x"), T0 + 5), b"x");

    // Before the restart: a gate started at T0 - 10 (its floor is T0 - 5, so
    // the event is past it) accepts the event, dated exactly now + 5.
    let (gate, clock, addr, controller) = gate_at(tmp.path(), &a, T0 - 10).await;
    clock.set(T0);
    assert_eq!(send(addr, &raw).await.status, 201, "accepted at now + 5");
    drop(controller);
    gate.shutdown().await;

    // The restarted gate: start = T0, floor = T0 + 5. The same bytes are held.
    let (gate, clock, addr, _controller) = gate_at(tmp.path(), &a, T0).await;
    let held = send(addr, &raw).await;
    assert_eq!(held.status, 503, "at the floor, in the same second");
    assert!(
        held.header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|n| n >= 1),
        "Retry-After: {:?}",
        held.header("retry-after")
    );
    clock.set(T0 + 65);
    assert_eq!(
        send(addr, &raw).await.status,
        503,
        "T0 + 65, the last second"
    );
    // At T0 + 66 the hold has ended. The old event is stale by its own date
    // (more than 60 s); a freshly dated one is accepted.
    clock.set(T0 + 66);
    assert_eq!(send(addr, &raw).await.status, 401, "stale after the hold");
    let t3 = format!("/pods/{}/after", pk(&a));
    let after = put_req(&t3, &sign(&a, "PUT", &t3, Some(b"x"), T0 + 66), b"x");
    assert_eq!(send(addr, &after).await.status, 201, "T0 + 66");
    gate.shutdown().await;
}

/// Finding 17, the answer a client sees in the hold: a correctly clocked
/// write (dated at or after the gate's start) is told to retry (503
/// `Retry-After`, seconds until floor + 1, at least 1); one dated before the
/// start stays 401 `before_start`.
#[tokio::test]
async fn a_write_in_the_start_hold_is_told_to_retry_and_a_stale_one_is_refused() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let a = key(1);
    let (gate, clock, addr, _controller) = gate_at(tmp.path(), &a, T0 + 1).await;
    let target = format!("/pods/{}/x", pk(&a));
    let put = |n: u32, at: u64| {
        let t = format!("{target}{n}");
        put_req(&t, &sign(&a, "PUT", &t, Some(b"x"), at), b"x")
    };
    // Start T0 + 1, floor T0 + 6.
    let held = send(addr, &put(1, T0 + 1)).await;
    assert_eq!(held.status, 503, "dated at the start");
    assert_eq!(held.header("retry-after"), Some("6"), "floor + 1 - now");
    assert_eq!(held.header("stratum-hold"), Some("start"), "the marker");
    let at_floor = send(addr, &put(2, T0 + 6)).await;
    assert_eq!(at_floor.status, 503, "dated at the floor");
    assert_eq!(
        send(addr, &put(3, T0)).await.status,
        401,
        "dated before the start"
    );
    // More than 5 s ahead of the clock: refused at all times.
    assert_eq!(send(addr, &put(4, T0 + 7)).await.status, 401, "clock ahead");
    // One second later an event dated floor + 1 is within the allowance and
    // past the floor.
    clock.set(T0 + 2);
    assert_eq!(send(addr, &put(5, T0 + 7)).await.status, 201, "floor + 1");
    // The hold's last second is floor + 60 = T0 + 66, and the one after it
    // is clear for an event dated inside its signing window.
    clock.set(T0 + 66);
    assert_eq!(send(addr, &put(6, T0 + 6)).await.status, 503, "T0 + 66");
    clock.set(T0 + 67);
    assert_eq!(send(addr, &put(7, T0 + 7)).await.status, 201, "T0 + 67");
    gate.shutdown().await;
}

/// A write the start hold refuses is not charged to the member's signed-pod
/// rate budget: a client that honours `Retry-After` is not then answered 429
/// for the tokens its refused attempts would have spent. The hold is tested
/// after authentication and membership and before any token is taken; what
/// bounds the 503 path is that only an authenticated active member reaches
/// it, it reads no body, reserves no replay entry and lasts at most 65 s.
#[tokio::test]
async fn a_write_refused_by_the_start_hold_costs_no_rate_token() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let a = key(1);
    let three = stratum_gate::PodRateLimits {
        per_principal_rate: 1,
        per_principal_burst: 3,
        app_keys_rate: 1,
        app_keys_burst: 3,
        node_rate: 1,
        node_burst: 3,
    };
    let (gate, clock, addr, _controller) = gate_at_with(tmp.path(), &a, T0 + 1, |o| {
        o.with_pod_rate_limits(Some(three))
    })
    .await;
    let target = format!("/pods/{}/x", pk(&a));
    for n in 0..8u32 {
        let t = format!("{target}{n}");
        let raw = put_req(&t, &sign(&a, "PUT", &t, Some(b"x"), T0 + 1), b"x");
        assert_eq!(send(addr, &raw).await.status, 503, "held attempt {n}");
    }
    clock.set(T0 + 67);
    let t = format!("{target}after");
    let raw = put_req(&t, &sign(&a, "PUT", &t, Some(b"x"), T0 + 67), b"x");
    assert_eq!(
        send(addr, &raw).await.status,
        201,
        "the burst is whole after the hold"
    );
    gate.shutdown().await;
}

/// K05: the replay reservation reads the clock afresh. An event presented
/// a second time, whose body finishes arriving after the first
/// presentation's entry was purged by another request, is refused as stale
/// (401) instead of being reserved against the time its head arrived.
#[tokio::test]
async fn slow_duplicate_is_refused_after_the_first_entry_was_purged() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/dup", pk(&h.a));
    let raw = h.signed_put(&h.a, &target, b"0123456789");
    assert_eq!(send(h.addr, &raw).await.status, 201, "first presentation");
    let b_root = format!("/pods/{}/", pk(&h.b));
    let purge = get_req(&b_root, Some(&sign(&h.b, "GET", &b_root, None, T0 + 61)));
    let mut purged = 0;
    // The second presentation's head is read at T0; then, at T0 + 61, an
    // unrelated request reaches the replay cache and purges the first
    // entry; then the body is finished.
    let r = crate::common::send_split(&h, &raw, 5, async {
        h.clock.set(T0 + 61);
        purged = send(h.addr, &purge).await.status;
    })
    .await;
    assert_eq!(purged, 201, "unrelated request forwarded");
    assert_eq!(r.status, 401, "stale by the time the body was in");
    assert_eq!(r.header("www-authenticate"), Some("Nostr"), "challenge");
    // Refused at decision 10 as stale, not at decision 7 (which would mean
    // the clock moved before the head was judged).
    assert!(
        h.log.text().contains(r#""decision":"stale""#),
        "refused as stale: {}",
        h.log.text()
    );
    assert_eq!(h.upstream.count(), 2, "first and unrelated only");
}

/// K05, the other side: an honest upload whose event is still fresh when
/// its body is in is forwarded, though the clock moved while it arrived.
#[tokio::test]
async fn slow_upload_still_fresh_is_forwarded() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/slow", pk(&h.a));
    let raw = h.signed_put(&h.a, &target, b"0123456789");
    let r = crate::common::send_split(&h, &raw, 5, async { h.clock.advance(60) }).await;
    assert_eq!(r.status, 201, "60 s after created_at is still inside");
    assert_eq!(h.upstream.last().body, b"0123456789".to_vec(), "body");
}

/// K18: decision 5 comes before the body size. An unsigned PUT announcing
/// a body over the limit is told to sign (401 `WWW-Authenticate: Nostr`),
/// and a non-member's is refused at decision 6 (403), not 413; both on the
/// head alone.
#[tokio::test]
async fn oversized_put_is_judged_on_authentication_first() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/big", pk(&h.a));
    let unsigned = format!(
        "PUT {target} HTTP/1.1\r\nHost: {}\r\nContent-Length: 1000000\r\n\r\n",
        crate::common::HOST
    );
    let r = head_only(h.addr, unsigned.as_bytes()).await;
    assert_eq!(r.status, 401, "unsigned");
    assert_eq!(r.header("www-authenticate"), Some("Nostr"), "challenge");
    let auth = sign(&h.c, "PUT", &target, Some(b"x"), h.now());
    let stranger = format!(
        "PUT {target} HTTP/1.1\r\nHost: {}\r\nAuthorization: {auth}\r\nContent-Length: 1000000\r\n\r\n",
        crate::common::HOST
    );
    let r = head_only(h.addr, stranger.as_bytes()).await;
    assert_eq!(r.status, 403, "not a member");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// K18: the before-start rule is decision 10, after the pause test in
/// decision 9. A write dated before the gate's start, arriving while writes
/// are paused, gets the pause's 503 with `Retry-After`, as the contract's
/// order gives.
#[tokio::test]
async fn pause_is_tested_before_the_before_start_rule() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/x", pk(&h.a));
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "paused";
    });
    h.controller
        .wait_query(Duration::from_secs(3), |q| {
            q.get("drained").map(String::as_str) == Some("true")
        })
        .await
        .expect("pause applied");
    // The harness gate started at T0 - 10 (its clock is then set to T0); this
    // event is fresh and dated before the gate's start (T0 - 10).
    let body = b"data";
    let raw = crate::common::put_req(
        &target,
        &sign(&h.a, "PUT", &target, Some(body), T0 - 11),
        body,
    );
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 503, "paused, decision 9");
    assert_eq!(r.header("retry-after"), Some("10"), "retry-after");
    assert_eq!(r.header("stratum-busy"), Some("gate"));
    assert_eq!(
        r.header("stratum-hold"),
        None,
        "a pause is not the start hold"
    );
    // Writes resume: the same event is now refused by the before-start rule.
    h.controller.update(|d| {
        d.rev += 1;
        d.pod_writes = "open";
    });
    h.controller
        .wait_query(Duration::from_secs(3), |q| {
            q.get("drained").map(String::as_str) == Some("false")
        })
        .await
        .expect("resume applied");
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 401, "dated before the gate's start, decision 10");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// Sends only `raw` (a head) and reads the answer, which must come without
/// a body being sent.
async fn head_only(addr: std::net::SocketAddr, raw: &[u8]) -> crate::common::Reply {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
    s.write_all(raw).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf))
        .await
        .expect("answered without the body")
        .expect("read");
    crate::common::parse_reply(&buf).expect("reply")
}
