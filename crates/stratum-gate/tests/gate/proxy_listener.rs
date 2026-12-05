//! Step 3b-1 review fixes for the proxy listener and tenant route paths:
//! - S23: the proxy listener's 16 connections and 128 MiB are ceilings that
//!   an option cannot raise (refused at start).
//! - S29 (gate half of E3b.9's listener load test): 16 connections really
//!   held on the proxy listener, the 17th not served while members are,
//!   and served once one of the 16 ends.
//! - S24: an application key on a tenant route path is 403 `app_forbidden`.
//! - The proxy listener may be given a host name resolved at start, binding
//!   every address it names under one connection limit.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use stratum_gate::{
    GateOptions, ManualClock, ProxyListen, StartError, DEFAULT_PROXY_BODY_BUDGET_BYTES,
    MAX_PROXY_CONNECTIONS,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::common::{
    get_req, key, ok_response, options, parse_reply, pk, send, sign_nonce, Behaviour, Harness,
    LogCapture, Reply, Upstream, T0,
};

fn signed_get(h: &Harness, k: &stratum_node_core::NostrSecretKey, target: &str) -> Vec<u8> {
    let auth = sign_nonce(k, "GET", target, None, h.now());
    get_req(target, Some(&auth))
}

/// Starts a gate on the stand-ins with `opts` applied to the harness's
/// ordinary options, returning what `start` answered.
async fn try_start(
    opts: impl FnOnce(GateOptions) -> GateOptions,
) -> Result<stratum_gate::GateHandle, StartError> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let clock = ManualClock::new(T0);
    let log = LogCapture::default();
    stratum_gate::start(opts(options(&upstream, tmp.path(), &clock, &log))).await
}

/// Sends `request` on a new connection and returns the task reading the
/// whole reply.
fn spawn_request(addr: SocketAddr, request: Vec<u8>) -> JoinHandle<Reply> {
    tokio::spawn(async move { send(addr, &request).await })
}

/// Waits until the recording upstream has received `n` requests.
async fn wait_upstream(h: &Harness, n: usize) {
    for _ in 0..500 {
        if h.upstream.count() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("upstream saw {} requests, expected {n}", h.upstream.count());
}

/// S23: the contract's figures are ceilings. A connection limit above 16 or
/// a body budget above 128 MiB is refused at start, naming the limit; the
/// ceilings themselves, and lower figures, start.
#[tokio::test]
async fn s23_proxy_limits_above_the_contract_are_refused_at_start() {
    assert_eq!(
        MAX_PROXY_CONNECTIONS, 16,
        "the contract's connection figure"
    );
    assert_eq!(
        DEFAULT_PROXY_BODY_BUDGET_BYTES,
        128 * 1024 * 1024,
        "the contract's body figure"
    );
    let proxy: SocketAddr = "127.0.0.1:0".parse().expect("addr");

    let refused = try_start(|o| {
        o.with_proxy_listen(proxy)
            .with_proxy_max_connections(MAX_PROXY_CONNECTIONS + 1)
    })
    .await
    .expect_err("17 proxy connections refused");
    assert!(
        matches!(
            refused,
            StartError::ProxyLimit {
                limit: "connection limit",
                value: 17,
                ceiling: 16
            }
        ),
        "{refused:?}"
    );

    let refused = try_start(|o| {
        o.with_proxy_listen(proxy)
            .with_proxy_body_budget_bytes(DEFAULT_PROXY_BODY_BUDGET_BYTES + 1)
    })
    .await
    .expect_err("128 MiB + 1 refused");
    assert!(
        matches!(
            refused,
            StartError::ProxyLimit {
                limit: "body budget",
                value,
                ceiling: DEFAULT_PROXY_BODY_BUDGET_BYTES
            } if value == DEFAULT_PROXY_BODY_BUDGET_BYTES + 1
        ),
        "{refused:?}"
    );
    assert!(
        refused.to_string().contains("above its ceiling"),
        "{refused}"
    );

    for (connections, bytes) in [
        (MAX_PROXY_CONNECTIONS, DEFAULT_PROXY_BODY_BUDGET_BYTES),
        (1, 128),
    ] {
        let gate = try_start(|o| {
            o.with_proxy_listen(proxy)
                .with_proxy_max_connections(connections)
                .with_proxy_body_budget_bytes(bytes)
        })
        .await
        .expect("at or below the ceilings starts");
        gate.shutdown().await;
    }
}

/// S29 / E3b.9: 16 application-key requests are held open at the upstream
/// through the proxy listener. A 17th proxy connection is not served (it
/// waits in the kernel backlog and nothing is forwarded), while a member
/// request on the member listener is served. When the 16 end, the 17th is
/// served.
#[tokio::test]
async fn s29_proxy_listener_holds_16_connections_refuses_the_17th_and_members_are_served() {
    let app = key(60);
    let h = Harness::start_with(
        |o| {
            o.with_proxy_listen("127.0.0.1:0".parse().expect("addr"))
                .with_pod_rate_limits(None)
        },
        |d| d.app_keys.push((pk(&app), pk(&key(1)))),
    )
    .await;
    let proxy = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    let target = format!("/pods/{}/reports/a.txt", pk(&h.a));

    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    let held: Vec<_> = (0..MAX_PROXY_CONNECTIONS)
        .map(|_| spawn_request(proxy, signed_get(&h, &app, &target)))
        .collect();
    wait_upstream(&h, MAX_PROXY_CONNECTIONS).await;

    // New upstream exchanges are answered at once from here on; the 16
    // already at the upstream stay held.
    h.upstream.set(Behaviour::Respond(ok_response()));
    let mut extra = TcpStream::connect(proxy)
        .await
        .expect("the kernel backlog accepts the 17th");
    extra
        .write_all(&signed_get(&h, &app, &target))
        .await
        .expect("write");
    let mut byte = [0u8; 1];
    let early = tokio::time::timeout(Duration::from_millis(500), extra.read(&mut byte)).await;
    assert!(
        early.is_err(),
        "the 17th proxy connection is not served while 16 are open"
    );
    assert_eq!(
        h.upstream.count(),
        MAX_PROXY_CONNECTIONS,
        "nothing of the 17th was forwarded"
    );

    let member = send(h.addr, &signed_get(&h, &h.a, &target)).await;
    assert_eq!(
        member.status, 201,
        "a member is served while the proxy listener is full"
    );
    assert_eq!(
        h.upstream.count(),
        MAX_PROXY_CONNECTIONS + 1,
        "member forwarded"
    );

    release.notify_waiters();
    for task in held {
        assert_eq!(task.await.expect("join").status, 201, "held request ends");
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), extra.read_to_end(&mut raw))
        .await
        .expect("the 17th is served once a slot frees")
        .expect("read");
    assert_eq!(parse_reply(&raw).expect("reply").status, 201, "17th served");
    assert_eq!(
        h.upstream.count(),
        MAX_PROXY_CONNECTIONS + 2,
        "17th forwarded"
    );
}

/// A proxy listener given as a host name is resolved at start and every
/// address it resolves to is bound and serves the proxy listener (here
/// `localhost`; on this test host the resolver answers 127.0.0.1 only), under
/// the one limit of 16 connections. That several addresses share the one
/// limit is shown by the unit test `proxy_addresses_share_one_connection_limit`,
/// which binds two addresses directly.
#[tokio::test]
async fn proxy_listen_host_binds_every_resolved_address_under_one_limit() {
    let app = key(61);
    let h = Harness::start_with(
        |o| {
            o.with_proxy_listen_at("localhost:0".parse().expect("host"))
                .with_pod_rate_limits(None)
        },
        |d| d.app_keys.push((pk(&app), pk(&key(1)))),
    )
    .await;
    let addrs = h.gate.as_ref().expect("gate").proxy_addrs().to_vec();
    assert!(!addrs.is_empty(), "at least one address bound");
    assert!(
        addrs.iter().all(|a| a.ip().is_loopback()),
        "localhost resolves to loopback only: {addrs:?}"
    );
    assert!(
        addrs.iter().any(SocketAddr::is_ipv4),
        "127.0.0.1 is bound: {addrs:?}"
    );
    let target = format!("/pods/{}/reports/b.txt", pk(&h.a));
    for addr in &addrs {
        let r = send(*addr, &signed_get(&h, &app, &target)).await;
        assert_eq!(r.status, 201, "{addr} serves the proxy listener");
    }
    let forwarded = h.upstream.count();

    // Hold 16 spread over every bound address; a 17th on any of them waits.
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), ok_response()));
    let held: Vec<_> = (0..MAX_PROXY_CONNECTIONS)
        .map(|i| spawn_request(addrs[i % addrs.len()], signed_get(&h, &app, &target)))
        .collect();
    wait_upstream(&h, forwarded + MAX_PROXY_CONNECTIONS).await;
    h.upstream.set(Behaviour::Respond(ok_response()));
    for addr in &addrs {
        let mut extra = TcpStream::connect(addr).await.expect("backlog");
        extra
            .write_all(&signed_get(&h, &app, &target))
            .await
            .expect("write");
        let mut byte = [0u8; 1];
        let early = tokio::time::timeout(Duration::from_millis(300), extra.read(&mut byte)).await;
        assert!(
            early.is_err(),
            "{addr}: no 17th connection across all proxy addresses"
        );
    }
    release.notify_waiters();
    for task in held {
        assert_eq!(task.await.expect("join").status, 201, "held request ends");
    }
}

/// A host name that resolves to no address is refused at start, and a value
/// that is neither an address nor `HOST:PORT` does not parse.
#[tokio::test]
async fn proxy_listen_host_that_resolves_to_nothing_is_refused() {
    let listen: ProxyListen = "stratum-gate-test.invalid:7462".parse().expect("host form");
    let refused = tokio::time::timeout(
        Duration::from_secs(60),
        try_start(|o| o.with_proxy_listen_at(listen)),
    )
    .await
    .expect("resolution ends")
    .expect_err("refused");
    assert!(
        matches!(&refused, StartError::ProxyUnresolved { host, .. } if host == "stratum-gate-test.invalid"),
        "{refused:?}"
    );
    for bad in [
        "",
        "7462",
        "gate:",
        "gate:70000",
        ":7462",
        "-gate:7462",
        "gate.:7462",
        "under_score:7462",
        "10.0.0:7462",
        "a b:7462",
    ] {
        assert!(bad.parse::<ProxyListen>().is_err(), "{bad:?} refused");
    }
    assert_eq!(
        "[::1]:7462".parse::<ProxyListen>().expect("v6"),
        ProxyListen::Addr("[::1]:7462".parse().expect("addr"))
    );
}

/// A host name resolving to a non-loopback address needs the private
/// network assertion, as an address does.
#[tokio::test]
async fn proxy_listen_address_must_be_loopback_without_the_private_network_assertion() {
    let refused = try_start(|o| o.with_proxy_listen("0.0.0.0:0".parse().expect("addr")))
        .await
        .expect_err("refused");
    assert!(matches!(refused, StartError::NotLoopback(_)), "{refused:?}");
}

/// S24: an application key on a tenant route path is 403 `app_forbidden`,
/// on either listener; an active member on the same path is forwarded; a
/// path that is only lexically like a tenant route is 404 for the
/// application key too; only the member's requests reach `tenant.sock`.
#[tokio::test]
async fn s24_application_key_on_a_tenant_route_is_app_forbidden() {
    let app = key(62);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |d| d.app_keys.push((pk(&app), pk(&key(1)))),
    )
    .await;
    let proxy = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    for target in [
        "/api/v1/catalogue",
        "/api/v1/installations",
        "/api/v1/installations/inst-1",
        "/api/v1/installations/inst-1/resume",
    ] {
        let r = send(h.addr, &signed_get(&h, &app, target)).await;
        assert_eq!(r.status, 403, "{target}: application key, member listener");
        assert_eq!(r.error_code(), "app_forbidden", "{target}");
        let r = send(proxy, &signed_get(&h, &app, target)).await;
        assert_eq!(r.status, 403, "{target}: application key, proxy listener");
        assert_eq!(r.error_code(), "app_forbidden", "{target}");
        let r = send(h.addr, &signed_get(&h, &h.a, target)).await;
        assert_eq!(r.status, 200, "{target}: an active member is forwarded");
    }
    for target in [
        "/api/v1/installationsX",
        "/api/v1/installations/",
        "/api/v1/installations/inst-1/resume/x",
        "/api/v1/installations/Inst-1",
        "/api/v1/catalogue?x=1",
    ] {
        let r = send(h.addr, &signed_get(&h, &app, target)).await;
        assert_eq!(r.status, 404, "{target}: not a tenant route");
    }
    assert_eq!(
        h.controller.tenant_requests().len(),
        4,
        "the member's four requests, and no application key's, reached tenant.sock"
    );
    assert!(
        h.log.text().contains("\"route\":\"tenant\""),
        "logged as a tenant route"
    );
}
