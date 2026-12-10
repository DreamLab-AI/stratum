//! Step 3b-1 gate expectations:
//! - E3b.9: `app_keys`, proxy listener, member refusal on proxy listener, app
//!   key refusal on member listener, ACL and cross-pod refusal, disjointness
//!   (conflicted key refused in both roles), post-body recheck, proxy
//!   connection and body-budget limits.
//! - E3b.11a: signed pod-request rate limits with a controlled clock (head
//!   pre-check, Step 9 token take, 429 `rate_limited` with `Retry-After`,
//!   replay cache untouched on 429).

use std::sync::Arc;
use std::time::Duration;

use stratum_gate::PodRateLimits;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use crate::common::{
    get_req, key, ok_response, pk, put_req, send, sign_nonce, Behaviour, Harness, Reply, HOST,
};

fn proxy_addr(h: &Harness) -> std::net::SocketAddr {
    h.gate
        .as_ref()
        .expect("gate running")
        .proxy_addr()
        .expect("proxy listener enabled")
}

fn signed_get_nonce(h: &Harness, k: &stratum_node_core::NostrSecretKey, target: &str) -> Vec<u8> {
    let auth = sign_nonce(k, "GET", target, None, h.now());
    get_req(target, Some(&auth))
}

fn signed_put_nonce(
    h: &Harness,
    k: &stratum_node_core::NostrSecretKey,
    target: &str,
    body: &[u8],
) -> Vec<u8> {
    let auth = sign_nonce(k, "PUT", target, Some(body), h.now());
    put_req(target, &auth, body)
}

async fn apply_dir(h: &Harness, change: impl FnOnce(&mut crate::common::Dir)) {
    crate::suspension::apply(h, change).await;
}

async fn read_reply(stream: &mut TcpStream) -> Reply {
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf).await;
    let sep = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response head");
    let head = String::from_utf8_lossy(&buf[..sep]).into_owned();
    let status = head
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16");
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        })
        .collect();
    Reply {
        status,
        headers,
        body: buf[sep + 4..].to_vec(),
    }
}

/// E3b.9: proxy listener admits a listed app key on its active owner's non-ACL
/// pod path only, and refuses every other combination with 403 `app_forbidden`.
#[tokio::test]
async fn e3b_9_app_key_rules_and_proxy_listener() {
    let app_a = key(50);
    let unknown_app = key(51);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |d| {
            d.app_keys.push((pk(&app_a), pk(&key(1))));
        },
    )
    .await;
    let proxy = proxy_addr(&h);
    let a_path = format!("/pods/{}/reports/r1.json", pk(&h.a));
    let b_path = format!("/pods/{}/reports/r1.json", pk(&h.b));
    let a_root_acl = format!("/pods/{}.acl", pk(&h.a));
    let a_child_acl = format!("/pods/{}/reports.acl", pk(&h.a));

    // 1. Listed app key on proxy listener, owner A's non-ACL path -> 201 forwarded.
    let r = send(proxy, &signed_get_nonce(&h, &app_a, &a_path)).await;
    assert_eq!(r.status, 201, "app_a admitted on proxy listener");
    assert_eq!(h.upstream.count(), 1, "forwarded once");

    // 2. App key on member listener -> 403 `app_forbidden`.
    let r = send(h.addr, &signed_get_nonce(&h, &app_a, &a_path)).await;
    assert_eq!(r.status, 403, "refused on member listener");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // 3. Member key on proxy listener -> 403 `app_forbidden`.
    let r = send(proxy, &signed_get_nonce(&h, &h.a, &a_path)).await;
    assert_eq!(r.status, 403, "member refused on proxy listener");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // 4. App key on another member's pod -> 403 `app_forbidden`.
    let r = send(proxy, &signed_get_nonce(&h, &app_a, &b_path)).await;
    assert_eq!(r.status, 403, "cross-pod refused");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // 5. App key on root ACL or child ACL -> 403 `app_forbidden`.
    for acl in [&a_root_acl, &a_child_acl] {
        let r = send(proxy, &signed_get_nonce(&h, &app_a, acl)).await;
        assert_eq!(r.status, 403, "{acl} refused");
        assert_eq!(r.error_code(), "app_forbidden", "{acl} code");
    }

    // 6. Unlisted key on proxy listener -> 403 `app_forbidden`.
    let r = send(proxy, &signed_get_nonce(&h, &unknown_app, &a_path)).await;
    assert_eq!(r.status, 403, "unlisted refused");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // 7. App key on admission route (both listeners) -> 403 `app_forbidden`.
    let auth = sign_nonce(&app_a, "GET", "/api/v1/admission/operation", None, h.now());
    let adm = get_req("/api/v1/admission/operation", Some(&auth));
    let r = send(h.addr, &adm).await;
    assert_eq!(r.status, 403, "admission on member listener");
    assert_eq!(r.error_code(), "app_forbidden", "code");
    let r = send(proxy, &adm).await;
    assert_eq!(r.status, 403, "admission on proxy listener");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // 8. Unsigned profile read is not served on proxy listener (401).
    let prof = format!("/pods/{}/profile/card.jsonld", pk(&h.a));
    let r = send(proxy, &get_req(&prof, None)).await;
    assert_eq!(r.status, 401, "unsigned profile refused on proxy listener");

    // Nothing beyond the first request reached upstream.
    assert_eq!(h.upstream.count(), 1, "all refusals stopped before pod");
}

/// E3b.9: a key listed in both `members` and `app_keys` is refused in both
/// roles, while the rest of the directory continues to work.
#[tokio::test]
async fn e3b_9_conflicted_key_is_refused_in_both_roles_and_rest_kept() {
    let app_b = key(52);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |d| {
            // Put member A in app_keys too (conflict), plus valid app_b for B.
            d.app_keys.push((pk(&key(1)), pk(&key(2))));
            d.app_keys.push((pk(&app_b), pk(&key(2))));
        },
    )
    .await;
    let proxy = proxy_addr(&h);
    let a_path = format!("/pods/{}/x", pk(&h.a));
    let b_path = format!("/pods/{}/x", pk(&h.b));

    // Conflicted A refused as member on member listener, and as app on proxy listener.
    let r = send(h.addr, &signed_get_nonce(&h, &h.a, &a_path)).await;
    assert_eq!(r.status, 403, "conflicted A refused as member");
    let r = send(proxy, &signed_get_nonce(&h, &h.a, &b_path)).await;
    assert_eq!(r.status, 403, "conflicted A refused as app");
    assert_eq!(r.error_code(), "app_forbidden", "code");

    // Unconflicted B (member) and app_b (app) keep working.
    let r = send(h.addr, &signed_get_nonce(&h, &h.b, &b_path)).await;
    assert_eq!(r.status, 201, "B works as member");
    let r = send(proxy, &signed_get_nonce(&h, &app_b, &b_path)).await;
    assert_eq!(r.status, 201, "app_b works as app");
}

/// E3b.9: Step 3a's post-body recheck under the permit lock re-checks that an
/// application key is still listed; removing it while the body arrives refuses
/// 403 `app_forbidden` without forwarding.
#[tokio::test]
async fn e3b_9_app_key_rechecked_after_body_under_permit_lock() {
    let app_a = key(53);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |d| {
            d.app_keys.push((pk(&app_a), pk(&key(1))));
        },
    )
    .await;
    let proxy = proxy_addr(&h);
    let target = format!("/pods/{}/reports/out.txt", pk(&h.a));
    let body = b"hello world";
    let auth = sign_nonce(&app_a, "PUT", &target, Some(body), h.now());
    let head = format!(
        "PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );

    let mut stream = TcpStream::connect(proxy).await.expect("connect");
    stream.write_all(head.as_bytes()).await.expect("write head");
    h.wait_body_read().await;

    // Drop app_a from directory while the body is still arriving.
    apply_dir(&h, |d| {
        d.app_keys.clear();
    })
    .await;

    stream.write_all(body).await.expect("write body");
    let r = read_reply(&mut stream).await;
    assert_eq!(r.status, 403, "refused after body");
    assert_eq!(r.error_code(), "app_forbidden", "code");
    assert_eq!(h.upstream.count(), 0, "never forwarded");
}

/// E3b.9: proxy listener enforces its own body budget inside the global budget,
/// leaving headroom for members on the member listener.
#[tokio::test]
async fn e3b_9_proxy_listener_body_budget_leaves_member_headroom() {
    let app_a = key(54);
    let h = Harness::start_with(
        |o| {
            o.with_proxy_listen("127.0.0.1:0".parse().expect("addr"))
                .with_body_budget_bytes(512)
                .with_proxy_body_budget_bytes(128)
        },
        |d| {
            d.app_keys.push((pk(&app_a), pk(&key(1))));
            d.max_pod_body_bytes = 512;
        },
    )
    .await;
    let proxy = proxy_addr(&h);
    let target = format!("/pods/{}/reports/a.bin", pk(&h.a));

    // A 200-byte PUT exceeds the proxy's 128-byte budget -> 413 on proxy,
    // while the same 200-byte PUT succeeds for member A on member listener.
    let big = vec![b'x'; 200];
    let r = send(proxy, &signed_put_nonce(&h, &app_a, &target, &big)).await;
    assert_eq!(r.status, 413, "over proxy budget");
    let r = send(h.addr, &signed_put_nonce(&h, &h.a, &target, &big)).await;
    assert_eq!(r.status, 201, "member uses remaining global budget");

    // Hold a 100-byte request in flight at upstream on the proxy listener; a
    // second 100-byte proxy request gets 503 `body_budget` while a 200-byte
    // member request still succeeds!
    let gate_release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&gate_release), ok_response()));
    let hundred = vec![b'y'; 100];
    let req1 = signed_put_nonce(&h, &app_a, &target, &hundred);
    let hold_task = tokio::spawn(async move { send(proxy, &req1).await });

    // Wait until proxy_body_bytes_reserved hits 100.
    let gate = h.gate.as_ref().expect("gate");
    for _ in 0..200 {
        if gate.proxy_body_bytes_reserved() == 100 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(gate.proxy_body_bytes_reserved(), 100, "proxy reserved");

    let r2 = send(proxy, &signed_put_nonce(&h, &app_a, &target, &hundred)).await;
    assert_eq!(r2.status, 503, "second proxy PUT over proxy budget");

    // Release upstream so member and held proxy request both finish cleanly.
    h.upstream.set(Behaviour::Respond(ok_response()));
    let r_member = send(h.addr, &signed_put_nonce(&h, &h.a, &target, &big)).await;
    assert_eq!(
        r_member.status, 201,
        "member succeeds during proxy saturation"
    );
    gate_release.notify_waiters();
    let r1 = hold_task.await.expect("join");
    assert_eq!(r1.status, 201, "held proxy request completes");
}

/// E3b.11a: controlled-clock rate limit check. Exceeding the bucket answers
/// 429 `rate_limited` with `Retry-After` >= 1, forwards nothing, and does NOT
/// consume a replay-cache entry (so the same signed event succeeds once tokens
/// refill!).
#[tokio::test]
async fn e3b_11a_rate_limit_refuses_429_without_spending_replay_entry() {
    let app_a = key(55);
    let h = Harness::start_with(
        |o| {
            o.with_proxy_listen("127.0.0.1:0".parse().expect("addr"))
                .with_pod_rate_limits(Some(PodRateLimits {
                    per_principal_rate: 1,
                    per_principal_burst: 2,
                    app_keys_rate: 2,
                    app_keys_burst: 2,
                    node_rate: 4,
                    node_burst: 4,
                }))
        },
        |d| {
            d.app_keys.push((pk(&app_a), pk(&key(1))));
        },
    )
    .await;
    let proxy = proxy_addr(&h);
    let target = format!("/pods/{}/reports/x", pk(&h.a));

    // Burst of 2 succeeds.
    for i in 0..2 {
        let r = send(proxy, &signed_get_nonce(&h, &app_a, &target)).await;
        assert_eq!(r.status, 201, "burst {i}");
    }
    assert_eq!(h.upstream.count(), 2, "two forwarded");

    // 3rd request is refused 429 `rate_limited` with Retry-After >= 1 and NOT
    // forwarded. Keep the exact signed request bytes to prove replay cache was
    // untouched.
    let third = signed_get_nonce(&h, &app_a, &target);
    let r = send(proxy, &third).await;
    assert_eq!(r.status, 429, "rate limited");
    assert_eq!(r.error_code(), "rate_limited", "code");
    let retry_after: u64 = r
        .header("retry-after")
        .expect("Retry-After header")
        .parse()
        .expect("whole seconds");
    assert!(retry_after >= 1, "Retry-After >= 1");
    assert_eq!(h.upstream.count(), 2, "not forwarded");

    // Advance the controlled clock by 1 second -> 1 token refills, and the
    // exact same signed event (previously refused 429) now succeeds!
    h.clock.advance(1);
    let r = send(proxy, &third).await;
    assert_eq!(
        r.status, 201,
        "event was not spent in replay cache when 429 refused it"
    );
    assert_eq!(h.upstream.count(), 3, "forwarded after refill");
}
