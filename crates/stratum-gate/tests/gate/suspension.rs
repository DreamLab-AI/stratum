//! Step 3a at the gate: suspension, removal, unknown states, the quota and
//! the lease (E3a.2, E3a.3, E3a.6, E3a.17, E3a.21, E3a.24; review D08,
//! D09, D11, D42).

use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::NostrSecretKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;

use crate::common::{
    get_req, key, ok_response, options, parse_reply, pk, send, send_split, sign, Behaviour, Dir,
    Harness, LogCapture, Reply, Upstream, HOST, T0,
};

/// Changes the directory as `change` says, raises its revision, and waits
/// until the gate has applied it (its next poll names the new revision).
pub(crate) async fn apply(h: &Harness, change: impl FnOnce(&mut Dir)) {
    let since = h.controller.queries().len();
    let mut rev = 0;
    h.controller.update(|d| {
        d.rev += 1;
        change(d);
        rev = d.rev;
    });
    let rev = rev.to_string();
    h.controller
        .wait_query_since(since, Duration::from_secs(5), |q| {
            q.get("after") == Some(&rev)
        })
        .await
        .expect("directory applied");
}

/// Sets the state of `member` in the directory.
pub(crate) fn set_state(d: &mut Dir, member: &str, state: &'static str) {
    for entry in &mut d.members {
        if entry.0 == member {
            entry.1 = state;
            return;
        }
    }
    d.members.push((member.to_owned(), state));
}

/// A signed request by `key` with `method` on `target`, closing the
/// connection. A `PUT` carries a small body.
fn signed(h: &Harness, key: &NostrSecretKey, method: &str, target: &str) -> Vec<u8> {
    if method == "PUT" {
        return h.signed_put(key, target, b"data");
    }
    let auth = sign(key, method, target, None, h.now());
    format!(
        "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nAuthorization: {auth}\r\n\r\n"
    )
    .into_bytes()
}

fn assert_suspended(r: &Reply, what: &str) {
    assert_eq!(r.status, 403, "{what}: status");
    assert_eq!(r.error_code(), "suspended", "{what}: code");
}

/// The last log line.
fn last_entry(h: &Harness) -> serde_json::Value {
    let text = h.log.text();
    let line = text.lines().last().expect("a log line");
    serde_json::from_str(line).expect("json line")
}

/// The decision recorded on the last log line.
fn last_decision(h: &Harness) -> String {
    last_entry(h)["decision"]
        .as_str()
        .expect("decision")
        .to_owned()
}

/// E3a.3, D11: from a gate holding the revision, every signed request by
/// the suspended member to any pod, and every signed request by anyone to
/// the suspended member's pod, the owner's signed read and write of their
/// own profile included, is 403 `suspended`, for each method; none reaches
/// the pod server. Another member's own pod still works.
#[tokio::test]
async fn e3a_3_suspended_member_is_refused_in_both_directions() {
    let h = Harness::start().await;
    let b = pk(&h.b);
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    let (pa, pb) = (pk(&h.a), pk(&h.b));
    for method in ["GET", "HEAD", "PUT", "DELETE"] {
        let cases = [
            (&h.b, format!("/pods/{pb}/x"), "B on its own pod"),
            (&h.b, format!("/pods/{pa}/x"), "B on A's pod"),
            (&h.a, format!("/pods/{pb}/x"), "A on B's pod"),
            (
                &h.b,
                format!("/pods/{pb}/profile/card.jsonld"),
                "B's own profile",
            ),
            (
                &h.a,
                format!("/pods/{pb}/profile/card.jsonld"),
                "A on B's profile",
            ),
        ];
        for (signer, target, what) in cases {
            let r = send(h.addr, &signed(&h, signer, method, &target)).await;
            if method == "HEAD" {
                // A `HEAD` answer has no body to carry the code (review
                // R16): the status, and the log's decision, say which.
                assert_eq!(r.status, 403, "{method} {what}: status");
                assert!(r.body.is_empty(), "{method} {what}: no body");
                assert!(
                    last_decision(&h).starts_with("suspended_"),
                    "{method} {what}: decision"
                );
            } else {
                assert_suspended(&r, &format!("{method} {what}"));
            }
        }
    }
    assert_eq!(h.upstream.count(), 0, "nothing reached the pod server");
    let own = format!("/pods/{pa}/x");
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &own)).await.status,
        201,
        "A's own pod is unaffected"
    );
    assert_eq!(h.upstream.count(), 1, "the control request only");
}

/// E3a.3, D10: a gate whose lease has run out answers 503 `lease_expired`
/// on pod routes, the signed requests of a suspended member and the
/// unsigned profile read included; 403 `suspended` comes only from a gate
/// that holds the revision.
#[tokio::test]
async fn e3a_3_expired_lease_is_503_not_403() {
    let h = Harness::start().await;
    let b = pk(&h.b);
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    h.controller.stop().await;
    h.clock.advance(300);
    let pb = pk(&h.b);
    for raw in [
        signed(&h, &h.b, "GET", &format!("/pods/{pb}/x")),
        signed(&h, &h.a, "PUT", &format!("/pods/{pb}/x")),
        get_req(&format!("/pods/{pb}/profile/card.jsonld"), None),
        get_req(&format!("/pods/{}/profile/card.jsonld", pk(&h.a)), None),
    ] {
        let r = send(h.addr, &raw).await;
        assert_eq!(r.status, 503, "lease over");
        assert_eq!(r.error_code(), "gate_unavailable", "code");
        assert_eq!(last_decision(&h), "lease_expired", "decision");
    }
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// E3a.17 at the gate: a removed member is not listed, so as owner it is
/// 404 like a key that was never a member and as requester it is Step 2's
/// 403 `forbidden`.
#[tokio::test]
async fn e3a_17_removed_member_is_404_as_owner_and_403_as_requester() {
    let h = Harness::start().await;
    let pb = pk(&h.b);
    let gone = pb.clone();
    apply(&h, |d| d.members.retain(|(pk, _)| *pk != gone)).await;
    let r = send(h.addr, &h.signed_get(&h.a, &format!("/pods/{pb}/x"))).await;
    assert_eq!(r.status, 404, "removed owner");
    assert_eq!(r.error_code(), "not_found", "code");
    let r = send(
        h.addr,
        &h.signed_get(&h.b, &format!("/pods/{}/x", pk(&h.a))),
    )
    .await;
    assert_eq!(r.status, 403, "removed requester");
    assert_eq!(r.error_code(), "forbidden", "code");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}

/// E3a.24: a member whose state the gate does not know is refused in both
/// roles (Step 2's 403 as requester and 404 as owner before the body; 403
/// `suspended` once a body is in) while the rest of the directory is
/// served.
#[tokio::test]
async fn e3a_24_unknown_state_is_refused_in_both_roles_and_others_are_served() {
    let d = key(4);
    let pd = pk(&d);
    let h = Harness::start_with(
        |o| o,
        |dir| {
            dir.members[1].1 = "frozen";
            dir.members.push((pd.clone(), "active"));
        },
    )
    .await;
    let (pa, pb) = (pk(&h.a), pk(&h.b));
    let r = send(h.addr, &h.signed_get(&h.b, &format!("/pods/{pb}/x"))).await;
    assert_eq!(r.status, 403, "unknown requester, own pod");
    assert_eq!(r.error_code(), "forbidden", "Step 2's refusal");
    let r = send(h.addr, &h.signed_get(&h.b, &format!("/pods/{pa}/x"))).await;
    assert_eq!(r.status, 403, "unknown requester, other pod");
    let r = send(h.addr, &h.signed_put(&h.a, &format!("/pods/{pb}/x"), b"x")).await;
    assert_eq!(r.status, 404, "unknown owner");
    let r = send(
        h.addr,
        &get_req(&format!("/pods/{pb}/profile/card.jsonld"), None),
    )
    .await;
    assert_eq!(r.status, 404, "no unsigned profile for an unknown owner");
    assert_eq!(h.upstream.count(), 0, "nothing forwarded for B");
    // The rest of the directory is served.
    assert_eq!(
        send(h.addr, &h.signed_put(&h.a, &format!("/pods/{pa}/x"), b"x"))
            .await
            .status,
        201,
        "A on its own pod"
    );
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &format!("/pods/{pd}/x")))
            .await
            .status,
        201,
        "A on D's pod"
    );
    assert_eq!(
        send(h.addr, &h.signed_get(&d, &format!("/pods/{pa}/x")))
            .await
            .status,
        201,
        "D on A's pod"
    );
    assert_eq!(h.upstream.count(), 3, "the three others");
    // A state that turns unknown while a body arrives is refused as
    // suspended.
    let raw = h.signed_put(&h.a, &format!("/pods/{pd}/up"), b"0123456789");
    let r = send_split(&h, &raw, 5, apply(&h, |dir| dir.members[2].1 = "archived")).await;
    assert_suspended(&r, "owner became unknown mid-upload");
    assert_eq!(last_decision(&h), "suspended_after_body", "after the body");
    assert_eq!(h.upstream.count(), 3, "not forwarded");
}

/// D08: a `provisioned` owner may write their own card and its ACL (as
/// `join` does before `confirm`); others are 404 on that pod. Suspended
/// from `provisioned`, the owner is 403; resumed to `provisioned`, they may
/// write again.
#[tokio::test]
async fn d08_provisioned_owner_writes_card_and_acl_and_resumes() {
    let p = key(5);
    let pp = pk(&p);
    let h = Harness::start_with(|o| o, |dir| dir.members.push((pp.clone(), "provisioned"))).await;
    let card = format!("/pods/{pp}/profile/card.jsonld");
    let acl = format!("/pods/{pp}/profile/card.jsonld.acl");
    assert_eq!(
        send(h.addr, &h.signed_put(&p, &card, b"card")).await.status,
        201,
        "card"
    );
    assert_eq!(
        send(h.addr, &h.signed_put(&p, &acl, b"acl")).await.status,
        201,
        "acl"
    );
    let r = send(h.addr, &h.signed_get(&h.a, &card)).await;
    assert_eq!(r.status, 404, "others: provisioned owner");
    apply(&h, |d| set_state(d, &pp, "suspended")).await;
    h.clock.advance(1);
    let r = send(h.addr, &h.signed_put(&p, &card, b"card2")).await;
    assert_suspended(&r, "suspended from provisioned");
    apply(&h, |d| set_state(d, &pp, "provisioned")).await;
    h.clock.advance(1);
    assert_eq!(
        send(h.addr, &h.signed_put(&p, &card, b"card3"))
            .await
            .status,
        201,
        "resumed to provisioned"
    );
    assert_eq!(h.upstream.count(), 3, "three writes forwarded");
}

/// E3a.6: B's own upload, whose body is still arriving when B's
/// suspension lands, is refused once the body is in and never forwarded.
#[tokio::test]
async fn e3a_6_own_upload_in_flight_when_the_suspension_lands() {
    let h = Harness::start().await;
    let b = pk(&h.b);
    let raw = h.signed_put(&h.b, &format!("/pods/{}/up", pk(&h.b)), b"0123456789");
    let r = send_split(&h, &raw, 5, apply(&h, |d| set_state(d, &b, "suspended"))).await;
    assert_suspended(&r, "own upload");
    assert_eq!(last_decision(&h), "suspended_after_body", "after the body");
    assert_eq!(h.upstream.count(), 0, "never forwarded");
}

/// E3a.6: A's upload into B's pod, in flight when B's suspension lands, is
/// refused; and B's upload into A's pod likewise.
#[tokio::test]
async fn e3a_6_upload_into_and_from_a_member_suspended_mid_upload() {
    let h = Harness::start().await;
    let b = pk(&h.b);
    let raw = h.signed_put(&h.a, &format!("/pods/{}/up", pk(&h.b)), b"0123456789");
    let r = send_split(&h, &raw, 5, apply(&h, |d| set_state(d, &b, "suspended"))).await;
    assert_suspended(&r, "A into B's pod");
    assert_eq!(last_decision(&h), "suspended_after_body", "after the body");
    apply(&h, |d| set_state(d, &b, "active")).await;
    h.clock.advance(1);
    let raw = h.signed_put(&h.b, &format!("/pods/{}/up", pk(&h.a)), b"0123456789");
    let r = send_split(&h, &raw, 5, apply(&h, |d| set_state(d, &b, "suspended"))).await;
    assert_suspended(&r, "B into A's pod");
    assert_eq!(last_decision(&h), "suspended_after_body", "after the body");
    assert_eq!(h.upstream.count(), 0, "never forwarded");
}

/// E3a.6: a request that already holds its permit when the suspension
/// lands runs to its end; the next one is refused.
#[tokio::test]
async fn e3a_6_request_holding_a_permit_completes() {
    let h = Harness::start().await;
    let b = pk(&h.b);
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    let target = format!("/pods/{}/held", pk(&h.b));
    let raw = h.signed_put(&h.b, &target, b"held");
    let addr = h.addr;
    let held = tokio::spawn(async move { send(addr, &raw).await });
    for _ in 0..200 {
        if h.upstream.count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.upstream.count(), 1, "forwarded before the suspension");
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    release.notify_one();
    let r = held.await.expect("task");
    assert_eq!(r.status, 201, "ran to its end");
    h.upstream.set(Behaviour::Respond(ok_response()));
    h.clock.advance(1);
    let r = send(h.addr, &h.signed_put(&h.b, &target, b"next")).await;
    assert_suspended(&r, "the next request");
    assert_eq!(h.upstream.count(), 1, "only the first");
}

/// E3a.21, D45: a `PUT` to an owner over quota is 507 on the head alone,
/// after Step 2's 413; bytes that came with the head are discarded and
/// nothing is forwarded. `GET`, `HEAD` and `DELETE` still work, another
/// tenant is unaffected, and suspension takes precedence.
#[tokio::test]
async fn e3a_21_over_quota_put_is_507_without_reading_the_body() {
    let h = Harness::start().await;
    let (pa, pb) = (pk(&h.a), pk(&h.b));
    let over = pa.clone();
    apply(&h, |d| d.over_quota.push(over)).await;
    let target = format!("/pods/{pa}/big");
    // The head and a few body bytes; the rest never comes.
    let auth = sign(&h.a, "PUT", &target, Some(&[b'x'; 100]), h.now());
    let partial = format!(
        "PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Length: 100\r\n\r\nxxxxxxxxxx"
    );
    let mut s = tokio::net::TcpStream::connect(h.addr)
        .await
        .expect("connect");
    s.write_all(partial.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut buf))
        .await
        .expect("answered without the body")
        .expect("read");
    let r = parse_reply(&buf).expect("reply");
    assert_eq!(r.status, 507, "over quota");
    assert_eq!(r.error_code(), "insufficient_storage", "code");
    assert_eq!(last_decision(&h), "over_quota", "decided on the head");
    // A smaller replacement, an ACL and the profile are refused too, and
    // so is B's write into A's pod.
    for (signer, path) in [
        (&h.a, format!("/pods/{pa}/x")),
        (&h.a, format!("/pods/{pa}/x.acl")),
        (&h.a, format!("/pods/{pa}/profile/card.jsonld")),
        (&h.b, format!("/pods/{pa}/x")),
    ] {
        let r = send(h.addr, &h.signed_put(signer, &path, b"y")).await;
        assert_eq!(r.status, 507, "{path}");
    }
    // 413 from Content-Length comes first.
    let auth = sign(&h.a, "PUT", &target, None, h.now());
    let huge = format!(
        "PUT {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Length: 4096\r\n\r\n"
    );
    let r = send(h.addr, huge.as_bytes()).await;
    assert_eq!(r.status, 413, "413 before 507");
    assert_eq!(h.upstream.count(), 0, "no write forwarded");
    for method in ["GET", "HEAD", "DELETE"] {
        let r = send(h.addr, &signed(&h, &h.a, method, &format!("/pods/{pa}/x"))).await;
        assert_eq!(r.status, 201, "{method} still forwarded");
    }
    let r = send(h.addr, &h.signed_put(&h.b, &format!("/pods/{pb}/x"), b"z")).await;
    assert_eq!(r.status, 201, "another tenant unaffected");
    let a = pk(&h.a);
    apply(&h, |d| set_state(d, &a, "suspended")).await;
    h.clock.advance(1);
    let r = send(h.addr, &h.signed_put(&h.b, &format!("/pods/{pa}/x"), b"y")).await;
    assert_suspended(&r, "suspension before quota");
    assert_eq!(h.upstream.count(), 4, "three reads and B's write");
}

/// E3a.21, D42: the quota flag landing while a `PUT` body arrives refuses
/// it once the body is in, under the permit lock; nothing is forwarded.
#[tokio::test]
async fn e3a_21_quota_flag_landing_mid_upload_is_507() {
    let h = Harness::start().await;
    let pa = pk(&h.a);
    let raw = h.signed_put(&h.a, &format!("/pods/{pa}/up"), b"0123456789");
    let over = pa.clone();
    let r = send_split(&h, &raw, 5, apply(&h, |d| d.over_quota.push(over))).await;
    assert_eq!(r.status, 507, "over quota after the body");
    assert_eq!(r.error_code(), "insufficient_storage", "code");
    assert_eq!(last_decision(&h), "over_quota", "decision");
    // The head-time quota test logs the same decision; only the after-body
    // test has counted the 10 body bytes.
    assert_eq!(
        last_entry(&h)["bytes_in"],
        raw.len(),
        "refused once the whole body was in"
    );
    assert_eq!(h.upstream.count(), 0, "never forwarded");
    // Cleared at the next measurement: the same bytes go through.
    apply(&h, |d| d.over_quota.clear()).await;
    assert_eq!(send(h.addr, &raw).await.status, 201, "cleared");
}

/// E3a.2: the lease runs 300 s from the moment the gate sent the poll that
/// an answer replies to, not from when the answer arrived. A poll sent at
/// T0 + 100 whose answer is held until T0 + 250 leaves a lease ending at
/// T0 + 400 (applied-time reckoning would give T0 + 550).
#[tokio::test]
async fn e3a_2_lease_runs_from_the_sending_of_the_poll() {
    let h = Harness::start().await;
    // Past the start-up taint window the gate re-polls at once, so this
    // poll is sent at T0 + 100.
    let since = h.controller.queries().len();
    h.clock.set(T0 + 100);
    h.controller
        .wait_query_since(since, Duration::from_secs(5), |q| {
            q.get("tainted").map(String::as_str) == Some("false")
        })
        .await
        .expect("a poll sent at T0 + 100");
    let release = Arc::new(Notify::new());
    h.controller.hold_next_answer(Arc::clone(&release));
    let since = h.controller.queries().len();
    h.controller.update(|d| d.rev = 2);
    tokio::time::sleep(Duration::from_millis(200)).await;
    h.clock.set(T0 + 250);
    release.notify_one();
    h.controller
        .wait_query_since(since, Duration::from_secs(5), |q| {
            q.get("after").map(String::as_str) == Some("2")
        })
        .await
        .expect("the delayed answer applied");
    h.clock.set(T0 + 399);
    let own = format!("/pods/{}/x", pk(&h.a));
    assert_eq!(
        send(h.addr, &h.signed_get(&h.a, &own)).await.status,
        201,
        "inside the lease"
    );
    h.clock.set(T0 + 400);
    let r = send(h.addr, &h.signed_get(&h.a, &own)).await;
    assert_eq!(r.status, 503, "300 s after the poll was sent");
    assert_eq!(last_decision(&h), "lease_expired", "decision");
}

/// E3a.2: one deadline covers a poll's whole answer, head and body. A
/// controller that sends the head at once and then trickles the body,
/// never stalling long enough for a per-read timeout, has its poll
/// abandoned at the deadline, and the answer is never applied.
#[tokio::test]
async fn e3a_2_one_deadline_covers_the_head_and_the_body() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let a = key(1);
    let body = format!(
        r#"{{"epoch":"{}","rev":1,"lease_secs":300,"canonical_origin":"https://stratum.test","pod_writes":"open","members":[{{"pk":"{}","state":"active"}}],"limits":{{"max_pod_body_bytes":1024,"admission_requests_per_minute":30}}}}"#,
        "e1".repeat(8),
        pk(&a)
    );
    let listener = UnixListener::bind(tmp.path().join("gate.sock")).expect("bind");
    let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&polls);
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(trickle(stream, body));
        }
    });
    let clock = stratum_gate::ManualClock::new(T0);
    let log = LogCapture::default();
    let gate = stratum_gate::start(
        options(&upstream, tmp.path(), &clock, &log).with_poll_deadline(Duration::from_millis(600)),
    )
    .await
    .expect("start");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let r = send(
        gate.local_addr(),
        &get_req(&format!("/pods/{}/x", pk(&a)), None),
    )
    .await;
    assert_eq!(r.status, 503, "no directory was ever applied");
    assert!(
        polls.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "the first poll was abandoned and another sent"
    );
    gate.shutdown().await;
    server.abort();
}

/// Reads one request, sends a head stating the whole length, then the body
/// one byte every 100 ms.
async fn trickle(mut stream: UnixStream, body: String) {
    let mut buf = [0u8; 4096];
    let mut seen = Vec::new();
    while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => seen.extend_from_slice(&buf[..n]),
        }
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    for byte in body.as_bytes() {
        if stream.write_all(&[*byte]).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
