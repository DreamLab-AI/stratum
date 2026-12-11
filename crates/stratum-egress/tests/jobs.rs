//! Step 4f, slice 3: the egress service's enforcement (SJ97 to SJ103, SJ105
//! for what it reports), against an injected resolver and connector.
//!
//! The fakes live here and nowhere else: the binary links only the system
//! resolver and the TCP connector, and there is no switch that turns the
//! address classification off. These tests therefore prove the service's
//! decisions and counters; a byte through a real tunnel to the outside is
//! host-only (SJ116, SJ117).

#![allow(
    clippy::unwrap_used,
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    reason = "a test double and its helpers: a panic is the assertion, and the async trait signatures are fixed by the trait"
)]

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stratum_egress::jobs::{Connector, Egress, Limits, Resolver};
use stratum_node_core::EgressDestination;
use stratum_work_wire::egress::{EgressLeaseView, EgressView};
use stratum_work_wire::lease::LeaseId;
use tokio::io::{duplex, AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

impl Events {
    fn push(&self, event: String) {
        self.0.lock().unwrap().push(event);
    }
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn count(&self, prefix: &str) -> usize {
        self.all().iter().filter(|e| e.starts_with(prefix)).count()
    }
}

/// A resolver with a table; it records every name it is asked for.
#[derive(Clone)]
struct FakeResolver {
    table: Arc<Mutex<HashMap<String, Vec<IpAddr>>>>,
    events: Events,
}

impl Resolver for FakeResolver {
    async fn resolve(&self, host: &str, _port: u16) -> io::Result<Vec<IpAddr>> {
        self.events.push(format!("resolve {host}"));
        self.table
            .lock()
            .unwrap()
            .get(host)
            .cloned()
            .ok_or_else(|| io::Error::other("no such name"))
    }
}

/// A connector that hands the far end of each connection to the test.
#[derive(Clone)]
struct FakeConnector {
    events: Events,
    far: Arc<Mutex<Vec<(SocketAddr, DuplexStream)>>>,
    refuse: Arc<Mutex<bool>>,
}

impl Connector for FakeConnector {
    type Stream = DuplexStream;

    async fn connect(&self, addr: SocketAddr) -> io::Result<DuplexStream> {
        self.events.push(format!("connect {addr}"));
        if *self.refuse.lock().unwrap() {
            return Err(io::Error::from(io::ErrorKind::ConnectionRefused));
        }
        let (near, far) = duplex(1 << 20);
        self.far.lock().unwrap().push((addr, far));
        Ok(near)
    }
}

struct Rig {
    egress: Arc<Egress<FakeResolver, FakeConnector>>,
    events: Events,
    connector: FakeConnector,
    names: Arc<Mutex<HashMap<String, Vec<IpAddr>>>>,
}

fn rig(limits: Limits) -> Rig {
    let events = Events::default();
    let names: Arc<Mutex<HashMap<String, Vec<IpAddr>>>> = Arc::default();
    let resolver = FakeResolver {
        table: Arc::clone(&names),
        events: events.clone(),
    };
    let connector = FakeConnector {
        events: events.clone(),
        far: Arc::default(),
        refuse: Arc::default(),
    };
    Rig {
        egress: Egress::new(resolver, connector.clone(), limits),
        events,
        connector,
        names,
    }
}

impl Rig {
    fn name(&self, host: &str, addrs: &[&str]) {
        self.names.lock().unwrap().insert(
            host.to_owned(),
            addrs.iter().map(|a| a.parse().unwrap()).collect(),
        );
    }
}

fn lease(n: u8) -> LeaseId {
    LeaseId::from_bytes([n; 16])
}

fn dest(host: &str, port: u16) -> EgressDestination {
    EgressDestination::new(host, port).unwrap()
}

fn view(leases: Vec<EgressLeaseView>) -> EgressView {
    EgressView {
        fresh_secs: 300,
        leases,
    }
}

fn item(n: u8, destinations: &[(&str, u16)], expires_in: u64, max_bytes: u64) -> EgressLeaseView {
    EgressLeaseView {
        lease: lease(n),
        expires_in_secs: expires_in,
        destinations: destinations.iter().map(|(h, p)| dest(h, *p)).collect(),
        max_bytes,
        carried: 0,
    }
}

/// Sends `request` to `lease`'s socket and returns the status and the
/// still-open client end.
async fn send(rig: &Rig, n: u8, request: &str) -> (u16, DuplexStream) {
    let (mut client, server) = duplex(1 << 20);
    let egress = Arc::clone(&rig.egress);
    tokio::spawn(async move { egress.serve_connection(lease(n), server).await });
    client.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, client)
}

async fn connect(rig: &Rig, n: u8, target: &str) -> (u16, DuplexStream) {
    send(
        rig,
        n,
        &format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n"),
    )
    .await
}

const PUBLIC: &str = "93.184.216.34";

fn standard() -> Rig {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    rig.name("other.example.org", &[PUBLIC]);
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("api.example.org", 443)],
        600,
        1 << 20,
    )]));
    rig
}

/// Every refusal reported for lease `n`, whatever its reason: past eight
/// distinct destinations they are counted together under `other`.
fn refused_total(rig: &Rig, n: u8) -> u64 {
    rig.egress
        .usage_reports()
        .iter()
        .filter(|r| r.lease == lease(n) && !r.reason.is_empty())
        .map(|r| r.tunnels)
        .sum()
}

fn reason_count(rig: &Rig, n: u8, reason: &str) -> u64 {
    rig.egress
        .usage_reports()
        .iter()
        .filter(|r| r.lease == lease(n) && r.reason == reason)
        .map(|r| r.tunnels)
        .sum()
}

// ---------------------------------------------------------------- SJ97

#[tokio::test(start_paused = true)]
async fn sj97_only_connect_is_served_and_the_target_must_be_host_and_port() {
    let rig = standard();
    for method in ["GET", "POST", "PUT", "DELETE", "OPTIONS", "HEAD", "TRACE"] {
        let (status, _) = send(
            &rig,
            1,
            &format!("{method} http://api.example.org/ HTTP/1.1\r\nHost: api.example.org\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 405, "{method}");
    }
    for target in [
        "api.example.org",
        "api.example.org:0",
        "api.example.org:99999",
        ":443",
        "api.example.org:x",
    ] {
        let (status, _) = connect(&rig, 1, target).await;
        assert_eq!(status, 400, "{target}");
    }
    assert!(
        rig.events.all().is_empty(),
        "nothing was resolved or connected"
    );
}

// ---------------------------------------------------------------- SJ98

#[tokio::test(start_paused = true)]
async fn sj98_a_tunnel_is_made_only_to_an_exact_host_and_port() {
    let rig = standard();
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200, "the exact entry");
    let (status, _) = connect(&rig, 1, "API.Example.ORG:443").await;
    assert_eq!(status, 200, "the host is compared case-insensitively");

    // None of these may open, and none may be looked up.
    let before = rig.events.count("resolve");
    for target in [
        "api.example.org:8443",
        "evil.api.example.org:443",
        "example.org:443",
        "other.example.org:443",
        "api.example.org.:443",
        "*.example.org:443",
        "93.184.216.34:443",
        "8.8.8.8:443",
        "[::1]:443",
        "127.0.0.1:443",
        "localhost:443",
    ] {
        let (status, _) = connect(&rig, 1, target).await;
        assert_eq!(status, 403, "{target}");
    }
    assert_eq!(
        rig.events.count("resolve"),
        before,
        "no name was resolved for a refusal"
    );
    assert_eq!(refused_total(&rig, 1), 11);
    assert!(reason_count(&rig, 1, "not_listed") >= 8);
}

#[tokio::test(start_paused = true)]
async fn sj98_a_lease_not_in_the_view_gets_nothing() {
    let rig = standard();
    let (status, _) = connect(&rig, 9, "api.example.org:443").await;
    assert_eq!(status, 403);
    assert_eq!(rig.events.all(), Vec::<String>::new());
}

// ---------------------------------------------------------------- SJ99

#[tokio::test(start_paused = true)]
async fn sj99_the_allowlist_is_checked_before_the_name_is_resolved_and_the_class_before_connecting()
{
    let rig = standard();
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    assert_eq!(
        rig.events.all(),
        ["resolve api.example.org", &format!("connect {PUBLIC}:443")],
        "resolution, then the connection to the address that was classified"
    );
}

#[tokio::test(start_paused = true)]
async fn sj99_one_address_that_is_not_public_refuses_the_whole_answer() {
    let rig = standard();
    for bad in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "192.0.2.1",
        "::1",
        "fe80::1",
        "fc00::1",
        "ff02::1",
        "::ffff:10.0.0.1",
        "::ffff:127.0.0.1",
        "::",
        // The ranges that translate to, or embed, an IPv4 address, and the
        // other special-purpose ranges (every one has its own row in the
        // policy's table test).
        "64:ff9b::a00:1",
        "64:ff9b:1::1",
        "::10.0.0.1",
        "2002:a00:1::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2001:db8::1",
        "fec0::1",
        "192.0.0.9",
        "198.18.0.1",
        "198.51.100.5",
        "203.0.113.5",
        "240.0.0.1",
        "255.255.255.255",
    ] {
        rig.name("api.example.org", &[PUBLIC, bad]);
        let before = rig.events.count("connect");
        let (status, _) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 403, "{bad} mixed with a public address");
        rig.name("api.example.org", &[bad, PUBLIC]);
        let (status, _) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 403, "{bad} first");
        rig.name("api.example.org", &[bad]);
        let (status, _) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 403, "{bad} alone");
        assert_eq!(
            rig.events.count("connect"),
            before,
            "{bad}: nothing was connected"
        );
        // The limit of 30 CONNECT a minute is not what refused these, and
        // neither is a stale view: a fresh one is applied for each class.
        tokio::time::advance(Duration::from_secs(61)).await;
        rig.egress.apply_view(&view(vec![item(
            1,
            &[("api.example.org", 443)],
            600,
            1 << 20,
        )]));
    }
    assert_eq!(
        reason_count(&rig, 1, "address_class"),
        87,
        "three address_class refusals for each of twenty-nine classes, and no other reason"
    );
    assert_eq!(refused_total(&rig, 1), 87);
}

#[tokio::test(start_paused = true)]
async fn sj99_a_name_that_changes_class_between_tunnels_is_refused_the_second_time() {
    let rig = standard();
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    rig.name("api.example.org", &["10.1.2.3"]);
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "a rebind to a private address");
}

#[tokio::test(start_paused = true)]
async fn sj99_a_name_that_does_not_resolve_or_will_not_connect_is_a_bad_gateway() {
    let rig = standard();
    rig.names.lock().unwrap().remove("api.example.org");
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 502);
    rig.name("api.example.org", &[PUBLIC]);
    *rig.connector.refuse.lock().unwrap() = true;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 502);
    assert_eq!(reason_count(&rig, 1, "resolve"), 1);
    assert_eq!(reason_count(&rig, 1, "connect"), 1);
}

// --------------------------------------------------------------- SJ100

#[tokio::test(start_paused = true)]
async fn sj100_a_lease_may_have_four_tunnels_open_and_no_fifth() {
    let rig = standard();
    let mut open = Vec::new();
    for _ in 0..4 {
        let (status, client) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 200);
        open.push(client);
    }
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 429, "the fifth");
    assert_eq!(rig.egress.open_tunnels(), 4);
    // Closing one, at both ends, makes room.
    drop(open.pop());
    drop(rig.connector.far.lock().unwrap().pop());
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(10)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
}

#[tokio::test(start_paused = true)]
async fn sj100_thirty_connects_in_a_minute_and_the_thirty_first_is_refused_whether_or_not_it_would_open(
) {
    let rig = standard();
    for n in 0..30 {
        let (status, _) = connect(&rig, 1, "other.example.org:443").await;
        assert_eq!(status, 403, "{n}: refused as not listed, and counted");
    }
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 429, "the thirty-first, which would have opened");
    assert_eq!(rig.events.count("resolve"), 0);
    tokio::time::advance(Duration::from_secs(61)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200, "a minute later");
}

#[tokio::test(start_paused = true)]
async fn sj100_the_node_may_have_thirty_two_tunnels_and_no_thirty_third() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    let leases: Vec<EgressLeaseView> = (1..=9)
        .map(|n| item(n, &[("api.example.org", 443)], 600, 1 << 20))
        .collect();
    rig.egress.apply_view(&view(leases));
    let mut open = Vec::new();
    for n in 1..=8u8 {
        for _ in 0..4 {
            let (status, client) = connect(&rig, n, "api.example.org:443").await;
            assert_eq!(status, 200, "lease {n}");
            open.push(client);
        }
    }
    assert_eq!(rig.egress.open_tunnels(), 32);
    let (status, _) = connect(&rig, 9, "api.example.org:443").await;
    assert_eq!(status, 503, "the thirty-third, from another lease");
    assert_eq!(rig.egress.open_tunnels(), 32, "a refusal holds no slot");
}

#[tokio::test(start_paused = true)]
async fn sj100_an_idle_tunnel_is_closed_after_sixty_seconds_and_a_busy_one_is_not() {
    let rig = standard();
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    // Traffic in one direction keeps it open past 60 s in all.
    for _ in 0..4 {
        tokio::time::advance(Duration::from_secs(30)).await;
        far.write_all(b"x").await.unwrap();
        let mut one = [0u8; 1];
        client.read_exact(&mut one).await.unwrap();
    }
    assert_eq!(
        rig.egress.open_tunnels(),
        1,
        "still open after 120 s of trickle"
    );
    // Quiet for the idle limit: closed.
    tokio::time::advance(Duration::from_secs(61)).await;
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "the client end is closed");
    assert_eq!(rig.egress.open_tunnels(), 0);
}

#[tokio::test(start_paused = true)]
async fn sj100_no_tunnel_outlives_the_lease_deadline_and_none_opens_after_it() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("api.example.org", 443)],
        100,
        1 << 20,
    )]));
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    // Keep it busy so only the deadline can end it.
    let keep = tokio::spawn(async move {
        let mut far = far;
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            if far.write_all(b"x").await.is_err() {
                break;
            }
        }
    });
    // Ten seconds at a time, so that it is never idle for 60: it is open
    // at 90 s, past the idle limit, and the deadline is the only thing
    // that can end it at 100 s.
    for _ in 0..9 {
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(rig.egress.open_tunnels(), 1, "still open at 90 s of 100");
    tokio::time::advance(Duration::from_secs(11)).await;
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut seen)).await;
    assert_eq!(rig.egress.open_tunnels(), 0, "closed at the deadline");
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "and none after it");
    assert_eq!(reason_count(&rig, 1, "lease_expired"), 1);
    keep.abort();
}

#[tokio::test(start_paused = true)]
async fn sj100_the_byte_cap_counts_both_directions_and_every_tunnel_together() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    rig.egress
        .apply_view(&view(vec![item(1, &[("api.example.org", 443)], 600, 100)]));
    let (status, mut first) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far_first = rig.connector.far.lock().unwrap().pop().unwrap().1;
    // 60 up, 30 down: 90 of 100.
    first.write_all(&[1u8; 60]).await.unwrap();
    let mut got = [0u8; 60];
    far_first.read_exact(&mut got).await.unwrap();
    far_first.write_all(&[2u8; 30]).await.unwrap();
    let mut back = [0u8; 30];
    first.read_exact(&mut back).await.unwrap();

    // A second tunnel shares the cap: 10 more pass, the rest do not.
    let (status, mut second) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far_second = rig.connector.far.lock().unwrap().pop().unwrap().1;
    second.write_all(&[3u8; 50]).await.unwrap();
    let mut passed = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), far_second.read_to_end(&mut passed)).await;
    assert_eq!(passed.len(), 10, "only what the cap leaves");
    tokio::time::advance(Duration::from_secs(1)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "at the cap no tunnel opens");
    assert_eq!(reason_count(&rig, 1, "byte_cap"), 1);
    let carried: u64 = rig
        .egress
        .usage_reports()
        .iter()
        .filter(|r| r.reason.is_empty())
        .map(|r| r.bytes_up + r.bytes_down)
        .sum();
    assert_eq!(carried, 100, "the report counts exactly what passed");
}

#[tokio::test(start_paused = true)]
async fn sj100_a_cap_of_zero_stops_every_tunnel() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    rig.egress
        .apply_view(&view(vec![item(1, &[("api.example.org", 443)], 600, 0)]));
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403);
}

// --------------------------------------------------------------- SJ101

#[tokio::test(start_paused = true)]
async fn sj101_a_lease_that_leaves_the_view_has_its_tunnels_closed() {
    let rig = standard();
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    assert_eq!(rig.egress.leases_served(), [lease(1)]);
    rig.egress.apply_view(&view(vec![]));
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "closed at once");
    assert_eq!(rig.egress.open_tunnels(), 0);
    assert_eq!(rig.egress.leases_served(), Vec::<LeaseId>::new());
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403);
}

#[tokio::test(start_paused = true)]
async fn sj101_a_lease_whose_list_narrows_has_only_the_tunnels_to_the_dropped_destination_closed() {
    let rig = rig(Limits::default());
    rig.name("a.example.org", &[PUBLIC]);
    rig.name("b.example.org", &[PUBLIC]);
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("a.example.org", 443), ("b.example.org", 443)],
        600,
        1 << 20,
    )]));
    let (_, mut to_a) = connect(&rig, 1, "a.example.org:443").await;
    let (_, mut to_b) = connect(&rig, 1, "b.example.org:443").await;
    assert_eq!(rig.egress.open_tunnels(), 2);
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("b.example.org", 443)],
        600,
        1 << 20,
    )]));
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), to_a.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "the tunnel to a is closed");
    assert_eq!(rig.egress.open_tunnels(), 1, "the tunnel to b stays");
    let probe = tokio::time::timeout(Duration::from_millis(50), to_b.read(&mut [0u8; 1])).await;
    assert!(probe.is_err(), "b is still open and quiet");
    let (status, _) = connect(&rig, 1, "a.example.org:443").await;
    assert_eq!(status, 403, "and a is no longer listed");
}

#[tokio::test(start_paused = true)]
async fn sj101_after_three_hundred_seconds_without_a_view_every_connect_is_refused() {
    let rig = standard();
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    tokio::time::advance(Duration::from_secs(299)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200, "299 s after the view");
    tokio::time::advance(Duration::from_secs(2)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "past 300 s");
    assert_eq!(reason_count(&rig, 1, "stale_view"), 1);
    // A fresh view restores service.
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("api.example.org", 443)],
        600,
        1 << 20,
    )]));
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
}

/// SJ101: a tunnel that is open when the view goes stale is closed within
/// the view's freshness (300 s) of the last answer, not left to run to its
/// own limits; a fresh view in between moves the bound.
#[tokio::test(start_paused = true)]
async fn sj101_a_tunnel_open_when_the_view_goes_stale_is_closed() {
    let rig = standard();
    let (_, mut client) = connect(&rig, 1, "api.example.org:443").await;
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    // Traffic keeps the tunnel off the idle limit; the view is 299 s old.
    for _ in 0..29 {
        tokio::time::advance(Duration::from_secs(10)).await;
        client.write_all(b"x").await.unwrap();
        far.read_exact(&mut [0u8; 1]).await.unwrap();
    }
    // A fresh view moves the bound out by its own 300 s.
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("api.example.org", 443)],
        3600,
        1 << 20,
    )]));
    for _ in 0..29 {
        tokio::time::advance(Duration::from_secs(10)).await;
        client.write_all(b"x").await.unwrap();
        far.read_exact(&mut [0u8; 1]).await.unwrap();
    }
    // 290 s after the last view: still open. Then past 300 s with no view.
    tokio::time::advance(Duration::from_secs(11)).await;
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(1), client.read_to_end(&mut rest)).await;
    assert!(
        ended.is_ok(),
        "the tunnel was closed once the view went stale"
    );
}

#[tokio::test(start_paused = true)]
async fn sj101_close_all_refuses_everything_until_the_next_view() {
    let rig = standard();
    let (_, mut client) = connect(&rig, 1, "api.example.org:443").await;
    rig.egress.close_all();
    let mut rest = Vec::new();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut rest))
            .await
            .is_ok()
    );
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403);
    assert!(!rig.egress.view_is_fresh());
}

// ------------------------------------------------------ what it reports

#[tokio::test(start_paused = true)]
async fn the_report_counts_tunnels_and_bytes_each_way_and_bounds_the_refusals() {
    let rig = rig(Limits {
        connects_per_window: 1000,
        ..Limits::default()
    });
    rig.name("api.example.org", &[PUBLIC]);
    rig.egress.apply_view(&view(vec![item(
        1,
        &[("api.example.org", 443)],
        600,
        1 << 20,
    )]));
    let (_, mut client) = connect(&rig, 1, "api.example.org:443").await;
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    client.write_all(&[0u8; 40]).await.unwrap();
    far.read_exact(&mut [0u8; 40]).await.unwrap();
    far.write_all(&[0u8; 25]).await.unwrap();
    client.read_exact(&mut [0u8; 25]).await.unwrap();
    for n in 0..20 {
        let _ = connect(&rig, 1, &format!("evil{n}.example.org:443")).await;
    }
    let reports = rig.egress.usage_reports();
    let used: Vec<_> = reports.iter().filter(|r| r.reason.is_empty()).collect();
    assert_eq!(used.len(), 1);
    assert_eq!(
        (used[0].tunnels, used[0].bytes_up, used[0].bytes_down),
        (1, 40, 25)
    );
    let refused: Vec<_> = reports.iter().filter(|r| !r.reason.is_empty()).collect();
    assert_eq!(refused.len(), 9, "eight named and one bucket");
    let bucket = refused.iter().find(|r| r.host == "-").unwrap();
    assert_eq!(
        (bucket.port, bucket.reason.as_str(), bucket.tunnels),
        (1, "other", 12)
    );
    // A host that is not in the grammar is recorded in the bucket, not as
    // sent.
    let _ = connect(&rig, 1, "Ünï.example.org:443").await;
    assert!(rig.egress.usage_reports().iter().all(|r| r.host == "-"
        || r.host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')));
}

#[tokio::test(start_paused = true)]
async fn a_lease_that_left_the_view_keeps_reporting_its_final_figures() {
    let rig = standard();
    let (_, mut client) = connect(&rig, 1, "api.example.org:443").await;
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    client.write_all(&[0u8; 7]).await.unwrap();
    far.read_exact(&mut [0u8; 7]).await.unwrap();
    rig.egress.apply_view(&view(vec![]));
    let reports = rig.egress.usage_reports();
    assert!(reports
        .iter()
        .any(|r| r.lease == lease(1) && r.bytes_up == 7 && r.reason.is_empty()));
}

/// A service that restarted is told what the controller already counted for
/// the lease, and the cap holds across the restart.
#[tokio::test(start_paused = true)]
async fn the_cap_holds_across_a_restart_because_the_view_says_what_was_carried() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    let mut resumed = item(1, &[("api.example.org", 443)], 600, 100);
    resumed.carried = 90;
    rig.egress.apply_view(&view(vec![resumed]));
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    client.write_all(&[7u8; 50]).await.unwrap();
    let mut passed = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), far.read_to_end(&mut passed)).await;
    assert_eq!(passed.len(), 10, "only what the 90 already carried leave");
    // A lower figure in a later view never lowers the counter.
    let mut lower = item(1, &[("api.example.org", 443)], 600, 100);
    lower.carried = 0;
    rig.egress.apply_view(&view(vec![lower]));
    tokio::time::advance(Duration::from_secs(1)).await;
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "the lease is at its cap");
}

// ---------------------------------------------------------------- SJ124, SJ125

/// SJ124: the resolver is given an absolute name, so the container's search
/// list cannot turn `name` into `name.<search-domain>`; a name that already
/// ends in a dot is left alone.
#[test]
fn sj124_the_system_resolver_asks_for_an_absolute_name() {
    use stratum_egress::jobs::absolute_name;
    assert_eq!(absolute_name("api.example.org"), "api.example.org.");
    assert_eq!(absolute_name("api.example.org."), "api.example.org.");
}

/// SJ125: a refused name a job chose reaches the report, and so the audit
/// log, only as a host name in the RFC 1123 grammar; anything else is the
/// bucket.
#[tokio::test(start_paused = true)]
async fn sj125_a_refused_name_is_recorded_only_as_a_host_name() {
    let rig = standard();
    let long_label = format!("{}.example.org", "a".repeat(64));
    let long_name = format!("{}.org", "a.".repeat(130));
    let bad = [
        "a..example.org",
        "-a.example.org",
        "a-.example.org",
        ".example.org",
        "ex_ample.org",
        long_label.as_str(),
        long_name.as_str(),
        "a.example.org\"}",
    ];
    for name in bad {
        let _ = connect(&rig, 1, &format!("{name}:443")).await;
    }
    let _ = connect(&rig, 1, "fine-name.example.org:443").await;
    let reports = rig.egress.usage_reports();
    for report in reports.iter().filter(|r| !r.reason.is_empty()) {
        assert!(
            report.host == "-" || report.host == "fine-name.example.org",
            "{:?} reached the report",
            report.host
        );
    }
    assert!(
        reports.iter().any(|r| r.host == "fine-name.example.org"),
        "a valid name is recorded as sent"
    );
    assert!(
        reports.iter().any(|r| r.host == "-" && r.tunnels >= 1),
        "the rest is the bucket"
    );
}
