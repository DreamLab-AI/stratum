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

use rustls::pki_types::ServerName;
use stratum_egress::jobs::{Connector, Egress, Limits, Resolver};
use stratum_node_core::{Cidr, EgressDestination, LanDestination};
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
    /// When set, a resolve waits here (after recording that it started)
    /// until the test notifies it.
    hold: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

impl Resolver for FakeResolver {
    async fn resolve(&self, host: &str, _port: u16) -> io::Result<Vec<IpAddr>> {
        self.events.push(format!("resolve {host}"));
        let hold = self.hold.lock().unwrap().clone();
        if let Some(hold) = hold {
            hold.notified().await;
        }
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
    /// When set, a connect waits here (after recording that it started)
    /// until the test notifies it.
    hold: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

impl Connector for FakeConnector {
    type Stream = DuplexStream;

    async fn connect(&self, addr: SocketAddr) -> io::Result<DuplexStream> {
        self.events.push(format!("connect {addr}"));
        let hold = self.hold.lock().unwrap().clone();
        if let Some(hold) = hold {
            hold.notified().await;
        }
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
    hold: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

fn rig(limits: Limits) -> Rig {
    let events = Events::default();
    let names: Arc<Mutex<HashMap<String, Vec<IpAddr>>>> = Arc::default();
    let hold: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>> = Arc::default();
    let resolver = FakeResolver {
        table: Arc::clone(&names),
        events: events.clone(),
        hold: Arc::clone(&hold),
    };
    let connector = FakeConnector {
        events: events.clone(),
        far: Arc::default(),
        refuse: Arc::default(),
        hold: Arc::default(),
    };
    Rig {
        egress: Egress::new(resolver, connector.clone(), limits),
        events,
        connector,
        names,
        hold,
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
        lan_cidrs: Vec::new(),
        leases,
    }
}

fn item(n: u8, destinations: &[(&str, u16)], expires_in: u64, max_bytes: u64) -> EgressLeaseView {
    EgressLeaseView {
        lease: lease(n),
        expires_in_secs: expires_in,
        destinations: destinations.iter().map(|(h, p)| dest(h, *p)).collect(),
        lan_destinations: Vec::new(),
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

/// The first message a real TLS client sends to `host`: a `ClientHello` made
/// by rustls's own client, with its post-quantum key share, so that it is
/// about two kilobytes and may arrive in pieces.
fn hello(host: &str) -> Vec<u8> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let mut connection = rustls::ClientConnection::new(
        Arc::new(config),
        ServerName::try_from(host.to_owned()).unwrap(),
    )
    .unwrap();
    let mut out = Vec::new();
    connection.write_tls(&mut out).unwrap();
    out
}

fn len(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap()
}

/// A tunnel made the way a job makes one to an external destination: the
/// `CONNECT`, the 200, then a TLS hello naming the host, read at the far
/// end. Returns the client end, the far end and the hello's length, which
/// the service has counted.
async fn tunnel(rig: &Rig, n: u8, target: &str) -> (DuplexStream, DuplexStream, u64) {
    let (status, mut client) = connect(rig, n, target).await;
    assert_eq!(status, 200, "{target}");
    let host = target.rsplit_once(':').unwrap().0;
    let bytes = hello(host);
    client.write_all(&bytes).await.unwrap();
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    let mut got = vec![0u8; bytes.len()];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(got, bytes, "the hello is forwarded unchanged");
    (client, far, len(&bytes))
}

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
    // The two connections that were answered 200 earlier never sent a
    // hello and were let go; they are not among these refusals.
    assert_eq!(
        refused_total(&rig, 1) - reason_count(&rig, 1, "server_name"),
        11
    );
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
    let (mut client, mut far, _) = tunnel(&rig, 1, "api.example.org:443").await;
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
    let (mut client, far, _) = tunnel(&rig, 1, "api.example.org:443").await;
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
    let first_hello = len(&hello("api.example.org"));
    let cap = first_hello + 100;
    rig.egress
        .apply_view(&view(vec![item(1, &[("api.example.org", 443)], 600, cap)]));
    let (mut first, mut far_first, _) = tunnel(&rig, 1, "api.example.org:443").await;
    // The hello and 60 up, 30 down: 90 more than the hello of 100.
    first.write_all(&[1u8; 60]).await.unwrap();
    let mut got = [0u8; 60];
    far_first.read_exact(&mut got).await.unwrap();
    far_first.write_all(&[2u8; 30]).await.unwrap();
    let mut back = [0u8; 30];
    first.read_exact(&mut back).await.unwrap();

    // A second tunnel shares the cap: 10 more pass, the rest do not, and
    // its own hello is cut at the cap.
    let (status, mut second) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far_second = rig.connector.far.lock().unwrap().pop().unwrap().1;
    second.write_all(&hello("api.example.org")).await.unwrap();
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
    assert_eq!(carried, cap, "the report counts exactly what passed");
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
    let (mut client, _far, _) = tunnel(&rig, 1, "api.example.org:443").await;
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
    let (mut to_a, _far_a, _) = tunnel(&rig, 1, "a.example.org:443").await;
    let (mut to_b, _far_b, _) = tunnel(&rig, 1, "b.example.org:443").await;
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
    let (mut client, mut far, _) = tunnel(&rig, 1, "api.example.org:443").await;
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
    let (mut client, _far, _) = tunnel(&rig, 1, "api.example.org:443").await;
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
    let (mut client, mut far, first) = tunnel(&rig, 1, "api.example.org:443").await;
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
        (1, first + 40, 25)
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
    let (mut client, mut far, first) = tunnel(&rig, 1, "api.example.org:443").await;
    client.write_all(&[0u8; 7]).await.unwrap();
    far.read_exact(&mut [0u8; 7]).await.unwrap();
    rig.egress.apply_view(&view(vec![]));
    let reports = rig.egress.usage_reports();
    assert!(reports
        .iter()
        .any(|r| r.lease == lease(1) && r.bytes_up == first + 7 && r.reason.is_empty()));
}

/// A service that restarted is told what the controller already counted for
/// the lease, and the cap holds across the restart.
#[tokio::test(start_paused = true)]
async fn the_cap_holds_across_a_restart_because_the_view_says_what_was_carried() {
    let rig = rig(Limits::default());
    rig.name("api.example.org", &[PUBLIC]);
    let hello_len = len(&hello("api.example.org"));
    let mut resumed = item(1, &[("api.example.org", 443)], 600, hello_len + 100);
    resumed.carried = hello_len + 90;
    rig.egress.apply_view(&view(vec![resumed]));
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    client.write_all(&hello("api.example.org")).await.unwrap();
    let mut passed = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), far.read_to_end(&mut passed)).await;
    assert_eq!(
        passed.len(),
        10,
        "only what the bytes already carried leave"
    );
    // A lower figure in a later view never lowers the counter.
    let mut lower = item(1, &[("api.example.org", 443)], 600, hello_len + 100);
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

// ------------------------------------------------------------ slice 4: LAN

fn cidrs(texts: &[&str]) -> Vec<Cidr> {
    texts
        .iter()
        .map(|text| Cidr::parse(text).unwrap())
        .collect()
}

fn lan_dest(host: &str, port: u16) -> LanDestination {
    LanDestination::new(host, port).unwrap()
}

/// A view that lists LAN destinations and the ranges they must lie in.
fn lan_view(ranges: &[&str], leases: Vec<EgressLeaseView>) -> EgressView {
    EgressView {
        fresh_secs: 300,
        lan_cidrs: cidrs(ranges),
        leases,
    }
}

fn lan_item(n: u8, external: &[(&str, u16)], lan: &[(&str, u16)]) -> EgressLeaseView {
    EgressLeaseView {
        lan_destinations: lan.iter().map(|(h, p)| lan_dest(h, *p)).collect(),
        ..item(n, external, 600, 1 << 20)
    }
}

/// A rig whose service has read its own networks (none) and been given the
/// ranges `ranges` and the LAN destinations `lan` for lease 1.
fn lan_rig(ranges: &[&str], external: &[(&str, u16)], lan: &[(&str, u16)]) -> Rig {
    let rig = rig(Limits::default());
    rig.egress.set_own_networks(Vec::new());
    // A host address outside every range used here: the LAN class fails
    // closed without any, and this one excludes nothing the tests dial.
    rig.egress.set_host_addresses(cidrs(&[HOST_ELSEWHERE]));
    rig.egress
        .apply_view(&lan_view(ranges, vec![lan_item(1, external, lan)]));
    rig
}

/// A node host address (documentation range) that lies in no LAN range the
/// tests allow.
const HOST_ELSEWHERE: &str = "192.0.2.1/32";

/// SJ145: a LAN destination that is an IP literal is connected to as written
/// and never resolved; it needs no TLS hello; one outside the ranges, or not
/// listed, is refused before anything is connected to.
#[tokio::test(start_paused = true)]
async fn sj145_a_lan_literal_inside_the_ranges_is_connected_to_as_written_and_never_resolved() {
    let rig = lan_rig(
        &["192.168.10.0/24", "fd12:3456::/48"],
        &[],
        &[
            ("192.168.10.7", 8080),
            ("192.168.99.7", 8080),
            ("fd12:3456::7", 443),
        ],
    );
    let (status, mut client) = connect(&rig, 1, "192.168.10.7:8080").await;
    assert_eq!(status, 200);
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    // Plain bytes, with no hello, pass: a device on the LAN need not speak TLS.
    client.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let mut got = [0u8; 18];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"GET / HTTP/1.1\r\n\r\n");
    assert_eq!(
        rig.events.count("resolve"),
        0,
        "a literal is never resolved"
    );
    assert_eq!(rig.events.count("connect 192.168.10.7:8080"), 1);

    // The brackets are the request's; the address is judged as written.
    let (status, _) = connect(&rig, 1, "[fd12:3456::7]:443").await;
    assert_eq!(status, 200);
    assert_eq!(rig.events.count("connect [fd12:3456::7]:443"), 1);

    // Listed, but outside the ranges the view gives: refused, not connected.
    let (status, _) = connect(&rig, 1, "192.168.99.7:8080").await;
    assert_eq!(status, 403);
    assert_eq!(reason_count(&rig, 1, "address_class"), 1);
    assert_eq!(rig.events.count("connect 192.168.99.7"), 0);
    // Not listed, a listed host on another port, a literal in another
    // spelling: not listed, and nothing was resolved or connected.
    for target in [
        "192.168.10.8:8080",
        "192.168.10.7:80",
        "192.168.010.007:8080",
        "0xc0.0xa8.0xa.0x7:8080",
        "3232238087:8080",
        "[::ffff:192.168.10.7]:8080",
    ] {
        let (status, _) = connect(&rig, 1, target).await;
        assert_eq!(status, 403, "{target}");
    }
    assert_eq!(rig.events.count("resolve"), 0);
    assert_eq!(
        rig.events.count("connect"),
        2,
        "only the two that were listed"
    );
}

/// SJ146: a LAN name is resolved once, after the allowlist, and every answer
/// must lie in the ranges and clear of everything no class may reach; one
/// that does not refuses the whole answer, whatever else came with it.
#[tokio::test(start_paused = true)]
async fn sj146_a_lan_name_must_resolve_only_inside_the_ranges() {
    let rig = lan_rig(
        &["192.168.10.0/24", "fd12:3456::/48"],
        &[],
        &[("nas.home.example", 445)],
    );
    rig.name("nas.home.example", &["192.168.10.7"]);
    let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
    assert_eq!(status, 200);
    assert_eq!(rig.events.count("resolve nas.home.example"), 1);
    assert_eq!(rig.events.count("connect 192.168.10.7:445"), 1);

    for (answer, why) in [
        (
            vec!["192.168.10.7", "93.184.216.34"],
            "a public address beside it",
        ),
        (vec!["93.184.216.34"], "only a public address"),
        (vec!["127.0.0.1"], "loopback"),
        (vec!["169.254.169.254"], "the metadata address"),
        (vec!["192.168.10.0"], "the network address of the range"),
        (vec!["192.168.10.255"], "its broadcast address"),
        (vec!["192.168.11.7"], "next to the range"),
        (vec!["10.0.0.5"], "private, but not in the ranges"),
        (
            vec!["::ffff:192.168.10.7"],
            "the mapped form of an address in the range",
        ),
        (vec!["::192.168.10.7"], "the compatible form"),
        (vec!["64:ff9b::c0a8:a07"], "NAT64"),
        (vec!["2002:c0a8:a07::1"], "6to4"),
        (vec!["fd00:ec2::254"], "the IPv6 metadata network"),
        (vec!["fe80::1"], "link-local"),
        (vec!["ff02::1"], "multicast"),
        (vec!["224.0.0.1"], "multicast"),
        (vec!["0.0.0.0"], "unspecified"),
    ] {
        let rig = lan_rig(
            &["192.168.10.0/24", "fd12:3456::/48"],
            &[],
            &[("nas.home.example", 445)],
        );
        rig.name("nas.home.example", &answer);
        let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
        assert_eq!(status, 403, "{why}");
        assert_eq!(reason_count(&rig, 1, "address_class"), 1, "{why}");
        assert_eq!(
            rig.events.count("connect"),
            0,
            "{why}: nothing connected to"
        );
    }
}

/// SJ147: no address on a network the service is itself attached to is a LAN
/// address, whatever the ranges say; and until the service has read its own
/// networks the LAN class reaches nothing.
#[tokio::test(start_paused = true)]
async fn sj147_the_services_own_networks_are_never_lan_and_unread_means_closed() {
    let rig = lan_rig(
        &["192.168.0.0/16"],
        &[],
        &[
            ("192.168.10.7", 80),
            ("192.168.10.129", 80),
            ("192.168.10.1", 80),
        ],
    );
    rig.egress
        .set_own_networks(cidrs(&["192.168.10.128/25", "192.168.10.0/30"]));
    let (status, _) = connect(&rig, 1, "192.168.10.7:80").await;
    assert_eq!(status, 200, "a device on the LAN");
    for target in ["192.168.10.129:80", "192.168.10.1:80"] {
        let (status, _) = connect(&rig, 1, target).await;
        assert_eq!(status, 403, "{target} is on the service's own network");
    }
    assert_eq!(reason_count(&rig, 1, "address_class"), 2);

    // A service that has not read its own networks reaches no LAN address.
    let unread = rig_without_own();
    let (status, _) = connect(&unread, 1, "192.168.10.7:80").await;
    assert_eq!(status, 403);
    assert_eq!(unread.events.count("connect"), 0);
    // The external class is unaffected by that.
    unread.name("api.example.org", &[PUBLIC]);
    let (status, _) = connect(&unread, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
}

fn rig_without_own() -> Rig {
    let rig = rig(Limits::default());
    rig.egress.set_host_addresses(cidrs(&[HOST_ELSEWHERE]));
    rig.egress.apply_view(&lan_view(
        &["192.168.0.0/16"],
        vec![lan_item(
            1,
            &[("api.example.org", 443)],
            &[("192.168.10.7", 80)],
        )],
    ));
    rig
}

/// SJ148: the table of addresses no class may reach is the service's own
/// and does not come from the view. A view that names such an address as a
/// destination does not parse; one that gives such a range as a LAN range is
/// not believed; and a name that resolves to one is refused.
#[tokio::test(start_paused = true)]
async fn sj148_the_table_does_not_come_from_the_view() {
    for host in [
        "169.254.169.254",
        "127.0.0.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "224.0.0.1",
    ] {
        let text = format!(
            r#"{{"fresh_secs":300,"leases":[{{"lease":"{}","expires_in_secs":600,"destinations":[],"lan_destinations":[{{"host":"{host}","port":80}}],"max_bytes":1}}]}}"#,
            "01".repeat(16)
        );
        assert!(
            serde_json::from_str::<EgressView>(&text).is_err(),
            "{host} cannot be listed"
        );
    }
    // Ranges a hostile view gives are filtered by the service's own rules:
    // none of these survives, so a name that resolves into them is refused.
    for hostile in [
        "169.254.0.0/16",
        "127.0.0.0/8",
        "0.0.0.0/0",
        "8.8.8.0/24",
        "224.0.0.0/4",
        "::/0",
        "fd00:ec2::/32",
    ] {
        let rig = lan_rig(&[hostile], &[], &[("nas.home.example", 80)]);
        for answer in [
            "169.254.169.254",
            "127.0.0.1",
            "8.8.8.8",
            "224.0.0.1",
            "fd00:ec2::254",
            "::1",
            // Private space is only reached through a range that passes.
            "10.1.2.3",
            "192.168.1.1",
            "fd12::1",
        ] {
            rig.name("nas.home.example", &[answer]);
            let (status, _) = connect(&rig, 1, "nas.home.example:80").await;
            assert_eq!(status, 403, "{hostile} then {answer}");
        }
        assert_eq!(rig.events.count("connect"), 0, "{hostile}");
    }
}

/// SJ149: an external tunnel's first bytes must be a TLS hello naming the
/// destination; anything else is refused with no byte sent on: another name,
/// no name, not TLS, nothing at all, or too much.
#[tokio::test(start_paused = true)]
async fn sj149_an_external_tunnel_must_open_with_a_hello_that_names_the_destination() {
    // The right name, whole, in one piece and in pieces of one byte.
    let rig = standard();
    let (client, far, first) = tunnel(&rig, 1, "api.example.org:443").await;
    assert!(first > 512, "a real hello is not a few bytes: {first}");
    drop((client, far));
    let rig = standard();
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let bytes = hello("api.example.org");
    for byte in &bytes {
        client.write_all(std::slice::from_ref(byte)).await.unwrap();
    }
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    let mut got = vec![0u8; bytes.len()];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(
        got, bytes,
        "a hello that arrived in pieces is forwarded whole"
    );

    // Each of the refusals, with nothing at the far end.
    let refusals: Vec<(&str, Vec<u8>)> = vec![
        ("another name", hello("other.example.org")),
        (
            "a name that only starts the same",
            hello("api.example.org.evil.example"),
        ),
        (
            "not TLS",
            b"GET / HTTP/1.1\r\nHost: api.example.org\r\n\r\n".to_vec(),
        ),
        (
            "garbage that looks like a record",
            vec![0x16, 0x03, 0x01, 0x00, 0x04, 1, 2, 3, 4],
        ),
        ("a hello with no name", hello_without_name()),
    ];
    for (why, bytes) in refusals {
        let rig = standard();
        let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 200, "{why}");
        client.write_all(&bytes).await.unwrap();
        let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
        let mut seen = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(20), far.read_to_end(&mut seen)).await;
        assert!(seen.is_empty(), "{why}: nothing is sent on");
        assert_eq!(reason_count(&rig, 1, "server_name"), 1, "{why}");
        assert_eq!(rig.egress.open_tunnels(), 0, "{why}: the slot is released");
        let carried: u64 = rig
            .egress
            .usage_reports()
            .iter()
            .filter(|r| r.reason.is_empty())
            .map(|r| r.bytes_up)
            .sum();
        assert_eq!(carried, 0, "{why}: not a byte counted as carried");
    }

    // Nothing at all within the handshake time.
    let rig = standard();
    let (status, _client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::task::yield_now().await;
    assert_eq!(rig.egress.open_tunnels(), 0, "a silent client is let go");
    assert_eq!(reason_count(&rig, 1, "server_name"), 1);

    // Far more than any hello holds.
    let rig = standard();
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut flood = vec![0x16, 0x03, 0x01, 0xff, 0xff];
    flood.resize(200_000, 0);
    let _ = client.write_all(&flood).await;
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::task::yield_now().await;
    assert_eq!(rig.egress.open_tunnels(), 0);
    assert_eq!(reason_count(&rig, 1, "server_name"), 1);
}

/// A hello for an IP address: the client sends no server name.
fn hello_without_name() -> Vec<u8> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let mut connection = rustls::ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("93.184.216.34").unwrap(),
    )
    .unwrap();
    let mut out = Vec::new();
    connection.write_tls(&mut out).unwrap();
    out
}

/// SJ150: what a client sends right behind its `CONNECT`, without waiting
/// for the answer, is the tunnel's first bytes, not lost: for an external
/// destination it is the hello; for a LAN one it is forwarded as it is.
#[tokio::test(start_paused = true)]
async fn sj150_bytes_behind_the_connect_are_the_tunnels_and_are_counted() {
    let rig = standard();
    let bytes = hello("api.example.org");
    let mut request =
        b"CONNECT api.example.org:443 HTTP/1.1\r\nHost: api.example.org:443\r\n\r\n".to_vec();
    request.extend_from_slice(&bytes);
    let (mut client, server) = duplex(1 << 20);
    let egress = Arc::clone(&rig.egress);
    tokio::spawn(async move { egress.serve_connection(lease(1), server).await });
    client.write_all(&request).await.unwrap();
    let mut head = vec![0u8; 39];
    client.read_exact(&mut head).await.unwrap();
    assert!(head.starts_with(b"HTTP/1.1 200"));
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    let mut got = vec![0u8; bytes.len()];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(got, bytes);
    let carried: u64 = rig
        .egress
        .usage_reports()
        .iter()
        .filter(|r| r.reason.is_empty())
        .map(|r| r.bytes_up)
        .sum();
    assert_eq!(carried, len(&bytes));

    // A LAN destination: the bytes behind the head go through as they are.
    let rig = lan_rig(&["192.168.10.0/24"], &[], &[("192.168.10.7", 80)]);
    let (mut client, server) = duplex(1 << 20);
    let egress = Arc::clone(&rig.egress);
    tokio::spawn(async move { egress.serve_connection(lease(1), server).await });
    client
        .write_all(b"CONNECT 192.168.10.7:80 HTTP/1.1\r\n\r\nPING")
        .await
        .unwrap();
    let mut head = vec![0u8; 39];
    client.read_exact(&mut head).await.unwrap();
    assert!(head.starts_with(b"HTTP/1.1 200"));
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    let mut got = [0u8; 4];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"PING");
}

/// SJ151: a lease whose LAN list narrows has its tunnels to the dropped LAN
/// destination closed, and the others kept; the LAN list and the external
/// one are narrowed alike.
#[tokio::test(start_paused = true)]
async fn sj151_a_narrowed_lan_list_closes_the_dropped_tunnels() {
    let rig = lan_rig(
        &["192.168.10.0/24"],
        &[("api.example.org", 443)],
        &[("192.168.10.7", 80), ("192.168.10.8", 80)],
    );
    rig.name("api.example.org", &[PUBLIC]);
    let (status, mut to_7) = connect(&rig, 1, "192.168.10.7:80").await;
    assert_eq!(status, 200);
    let (status, mut to_8) = connect(&rig, 1, "192.168.10.8:80").await;
    assert_eq!(status, 200);
    assert_eq!(rig.egress.open_tunnels(), 2);
    rig.egress.apply_view(&lan_view(
        &["192.168.10.0/24"],
        vec![lan_item(
            1,
            &[("api.example.org", 443)],
            &[("192.168.10.8", 80)],
        )],
    ));
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), to_7.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "the tunnel to .7 is closed");
    assert_eq!(rig.egress.open_tunnels(), 1);
    let probe = tokio::time::timeout(Duration::from_millis(50), to_8.read(&mut [0u8; 1])).await;
    assert!(probe.is_err(), ".8 is still open and quiet");
    let (status, _) = connect(&rig, 1, "192.168.10.7:80").await;
    assert_eq!(status, 403);
    // The ranges narrowing to nothing refuses the rest at the next tunnel.
    rig.egress.apply_view(&lan_view(
        &[],
        vec![lan_item(
            1,
            &[("api.example.org", 443)],
            &[("192.168.10.8", 80)],
        )],
    ));
    let (status, _) = connect(&rig, 1, "192.168.10.8:80").await;
    assert_eq!(status, 403, "no range, no LAN");
}

/// SJ152: the external class still needs its addresses public, and a LAN
/// address is not public: the two classes do not lend each other addresses.
#[tokio::test(start_paused = true)]
async fn sj152_the_classes_do_not_lend_each_other_addresses() {
    let rig = lan_rig(
        &["192.168.10.0/24"],
        &[("api.example.org", 443)],
        &[("nas.home.example", 445)],
    );
    rig.name("api.example.org", &["192.168.10.7"]);
    rig.name("nas.home.example", &[PUBLIC]);
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 403, "an external name answering with a LAN address");
    let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
    assert_eq!(status, 403, "a LAN name answering with a public address");
    assert_eq!(reason_count(&rig, 1, "address_class"), 2);
    assert_eq!(rig.events.count("connect"), 0);
}

/// SJ151: a tunnel that has been answered 200 and is still waiting for its
/// hello is closed at once, not after the handshake time, when its lease
/// leaves the view, when its destination is narrowed away and when the view
/// goes stale; and it is closed without a byte sent on.
#[tokio::test(start_paused = true)]
async fn sj151_a_tunnel_waiting_for_its_hello_is_closed_when_its_lease_goes() {
    for how in ["leaves", "narrowed", "close_all"] {
        let rig = standard();
        let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 200, "{how}");
        let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
        assert_eq!(rig.egress.open_tunnels(), 1, "{how}");
        match how {
            "leaves" => rig.egress.apply_view(&view(vec![])),
            "narrowed" => rig.egress.apply_view(&view(vec![item(
                1,
                &[("other.example.org", 443)],
                600,
                1 << 20,
            )])),
            _ => rig.egress.close_all(),
        }
        let before = tokio::time::Instant::now();
        let mut rest = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "{how}: closed at once");
        assert!(
            tokio::time::Instant::now() - before < Duration::from_secs(2),
            "{how}: well before the handshake time"
        );
        assert_eq!(rig.egress.open_tunnels(), 0, "{how}");
        let mut seen = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(1), far.read_to_end(&mut seen)).await;
        assert!(seen.is_empty(), "{how}: nothing was sent on");
    }
}

/// SJ163: an open LAN tunnel is judged again when the ranges narrow past the
/// address it was connected to, when that address falls in a network the
/// service is attached to, and when the service's reading of its own networks
/// fails; a name that stays inside the ranges keeps its tunnel; and a failed
/// reading after a good one means no LAN, not the last reading.
#[tokio::test(start_paused = true)]
async fn sj163_an_open_lan_tunnel_is_judged_again_when_the_ranges_or_own_networks_move() {
    for how in ["ranges", "own", "unread"] {
        let rig = lan_rig(
            &["192.168.10.0/24", "192.168.20.0/24"],
            &[],
            &[("nas.home.example", 445), ("tv.home.example", 445)],
        );
        rig.name("nas.home.example", &["192.168.10.7"]);
        rig.name("tv.home.example", &["192.168.20.9"]);
        let (status, mut nas) = connect(&rig, 1, "nas.home.example:445").await;
        assert_eq!(status, 200, "{how}");
        let (status, mut tv) = connect(&rig, 1, "tv.home.example:445").await;
        assert_eq!(status, 200, "{how}");
        assert_eq!(rig.egress.open_tunnels(), 2, "{how}");
        let still = lan_item(
            1,
            &[],
            &[("nas.home.example", 445), ("tv.home.example", 445)],
        );
        match how {
            // The view still lists both names; only the ranges narrow.
            "ranges" => rig
                .egress
                .apply_view(&lan_view(&["192.168.20.0/24"], vec![still])),
            "own" => rig.egress.set_own_networks(cidrs(&["192.168.10.0/24"])),
            _ => rig.egress.set_own_networks_reading(None),
        }
        let mut rest = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(2), nas.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "{how}: the tunnel to .10.7 is closed");
        if how == "unread" {
            let end = tokio::time::timeout(Duration::from_secs(2), tv.read_to_end(&mut rest)).await;
            assert!(end.is_ok(), "{how}: every LAN tunnel is closed");
            assert_eq!(rig.egress.open_tunnels(), 0);
            // A new tunnel is refused until a reading succeeds again.
            let (status, _) = connect(&rig, 1, "tv.home.example:445").await;
            assert_eq!(status, 403, "{how}");
            rig.egress.set_own_networks_reading(Some(Vec::new()));
            let (status, _) = connect(&rig, 1, "tv.home.example:445").await;
            assert_eq!(status, 200, "a good reading opens it again");
        } else {
            assert_eq!(
                rig.egress.open_tunnels(),
                1,
                "{how}: the tunnel to .20.9 stays"
            );
            let probe =
                tokio::time::timeout(Duration::from_millis(50), tv.read(&mut [0u8; 1])).await;
            assert!(probe.is_err(), "{how}: and it is still quiet");
        }
    }
}

/// SJ163 (the race): ranges that narrow while a LAN name is still being
/// resolved are the ranges the answer is judged by. Nothing is connected to,
/// and no 200 is written, for an address the policy no longer holds.
#[tokio::test(start_paused = true)]
async fn sj163_ranges_that_narrow_during_the_resolve_judge_the_answer() {
    let rig = lan_rig(
        &["192.168.10.0/24", "192.168.20.0/24"],
        &[],
        &[("nas.home.example", 445)],
    );
    rig.name("nas.home.example", &["192.168.10.7"]);
    let gate = Arc::new(tokio::sync::Notify::new());
    *rig.hold.lock().unwrap() = Some(Arc::clone(&gate));
    let asking = {
        let (mut client, server) = duplex(1 << 20);
        let egress = Arc::clone(&rig.egress);
        tokio::spawn(async move { egress.serve_connection(lease(1), server).await });
        let target = "nas.home.example:445";
        client
            .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        client
    };
    // The resolve has started and is held.
    while rig.events.count("resolve nas.home.example") == 0 {
        tokio::task::yield_now().await;
    }
    rig.egress.apply_view(&lan_view(
        &["192.168.20.0/24"],
        vec![lan_item(1, &[], &[("nas.home.example", 445)])],
    ));
    gate.notify_one();
    let mut client = asking;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.starts_with("HTTP/1.1 403"), "refused, not 200: {text}");
    assert_eq!(
        rig.events.count("connect "),
        0,
        "no connection to an address the ranges no longer hold"
    );
}

/// SJ149 (the stated limit): once a hello that names the destination has
/// been read, what is in the same write and what follows is forwarded and
/// counted, not inspected.
#[tokio::test(start_paused = true)]
async fn sj149_what_follows_a_correct_hello_is_not_inspected() {
    let rig = standard();
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    let mut bytes = hello("api.example.org");
    let hello_len = bytes.len();
    bytes.extend_from_slice(b"GET / HTTP/1.1\r\n\r\n");
    client.write_all(&bytes).await.unwrap();
    let mut far = rig.connector.far.lock().unwrap().pop().unwrap().1;
    let mut got = vec![0u8; bytes.len()];
    far.read_exact(&mut got).await.unwrap();
    assert_eq!(got, bytes);
    assert_eq!(hello_len + 18, bytes.len());
}

/// Starts a `CONNECT` and returns the client end without reading the answer.
async fn begin_connect(rig: &Rig, n: u8, target: &str) -> DuplexStream {
    let (mut client, server) = duplex(1 << 20);
    let egress = Arc::clone(&rig.egress);
    tokio::spawn(async move { egress.serve_connection(lease(n), server).await });
    client
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    client
}

/// F2: a tunnel cut between the connect and the 200 is refused, with no 200
/// and no payload byte, under the reason that cut it: an administrator
/// removing the destination is `not_listed`, the lease leaving the view is
/// `lease_gone` (and leaves no row, the entry being gone), and only a LAN
/// address that stopped passing is `address_class` (an external tunnel is
/// never cut for its address).
#[tokio::test(start_paused = true)]
async fn a_kill_before_the_200_is_recorded_under_its_real_cause() {
    for cause in ["delisted", "left", "ranges"] {
        let rig = lan_rig(
            &["192.168.10.0/24", "192.168.20.0/24"],
            &[("api.example.org", 443)],
            &[("nas.home.example", 445)],
        );
        rig.name("api.example.org", &[PUBLIC]);
        rig.name("nas.home.example", &["192.168.10.7"]);
        let gate = Arc::new(tokio::sync::Notify::new());
        *rig.connector.hold.lock().unwrap() = Some(Arc::clone(&gate));
        let target = if cause == "ranges" {
            "nas.home.example:445"
        } else {
            "api.example.org:443"
        };
        let mut client = begin_connect(&rig, 1, target).await;
        while rig.events.count("connect ") == 0 {
            tokio::task::yield_now().await;
        }
        match cause {
            "delisted" => rig.egress.apply_view(&lan_view(
                &["192.168.10.0/24", "192.168.20.0/24"],
                vec![lan_item(1, &[], &[("nas.home.example", 445)])],
            )),
            "left" => rig
                .egress
                .apply_view(&lan_view(&["192.168.10.0/24"], Vec::new())),
            _ => rig.egress.apply_view(&lan_view(
                &["192.168.20.0/24"],
                vec![lan_item(
                    1,
                    &[("api.example.org", 443)],
                    &[("nas.home.example", 445)],
                )],
            )),
        }
        gate.notify_one();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).await.unwrap();
        let text = String::from_utf8_lossy(&answer);
        assert!(
            text.starts_with("HTTP/1.1 403"),
            "{cause}: not a 200: {text}"
        );
        let (real, others): (&str, &[&str]) = match cause {
            "delisted" => ("not_listed", &["address_class"]),
            "left" => ("lease_gone", &["address_class", "not_listed"]),
            _ => ("address_class", &["not_listed"]),
        };
        assert!(text.contains(real), "{cause}: answered {real}: {text}");
        for other in others {
            assert!(!text.contains(other), "{cause}: not {other}: {text}");
            assert_eq!(reason_count(&rig, 1, other), 0, "{cause}: no {other} row");
        }
        if cause != "left" {
            assert_eq!(reason_count(&rig, 1, real), 1, "{cause}: one {real} row");
        }
        assert_eq!(rig.egress.open_tunnels(), 0, "{cause}");
    }
}

/// F3: an answer of two addresses, the ranges narrowing so that the second
/// is out while the first is being dialled: the first attempt fails, and the
/// second is not dialled. The answer is refused as `address_class`.
#[tokio::test(start_paused = true)]
async fn an_address_judged_out_after_the_resolve_refuses_the_answer_before_the_dial() {
    let rig = lan_rig(
        &["192.168.10.0/24", "192.168.20.0/24"],
        &[],
        &[("nas.home.example", 445)],
    );
    rig.name("nas.home.example", &["192.168.10.7", "192.168.20.9"]);
    *rig.connector.refuse.lock().unwrap() = true;
    let gate = Arc::new(tokio::sync::Notify::new());
    *rig.connector.hold.lock().unwrap() = Some(Arc::clone(&gate));
    let mut client = begin_connect(&rig, 1, "nas.home.example:445").await;
    while rig.events.count("connect ") == 0 {
        tokio::task::yield_now().await;
    }
    rig.egress.apply_view(&lan_view(
        &["192.168.10.0/24"],
        vec![lan_item(1, &[], &[("nas.home.example", 445)])],
    ));
    gate.notify_one();
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.starts_with("HTTP/1.1 403"), "{text}");
    assert!(text.contains("address_class"), "{text}");
    assert_eq!(rig.events.count("connect "), 1, "the second is not dialled");
    assert_eq!(reason_count(&rig, 1, "address_class"), 1);
}

/// Drives one `CONNECT` to `target` on lease 1, its dial held, through the
/// views in `views` (applied in order while the dial waits), then lets the
/// dial go on and returns the answer's text.
async fn kill_during_a_held_dial(rig: &Rig, target: &str, views: Vec<EgressView>) -> String {
    let gate = Arc::new(tokio::sync::Notify::new());
    *rig.connector.hold.lock().unwrap() = Some(Arc::clone(&gate));
    let mut client = begin_connect(rig, 1, target).await;
    while rig.events.count("connect ") == 0 {
        tokio::task::yield_now().await;
    }
    for view in &views {
        rig.egress.apply_view(view);
    }
    gate.notify_one();
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

/// F2: an external tunnel whose destination is narrowed away and listed
/// again between the kill and the check is `not_listed`, never
/// `address_class`: only a LAN tunnel is ever cut for its address, so an
/// external one that was not closed with its lease was cut by a narrowing.
#[tokio::test(start_paused = true)]
async fn an_external_tunnel_narrowed_and_listed_again_before_the_200_is_not_listed() {
    let ranges = ["192.168.10.0/24"];
    let rig = lan_rig(&ranges, &[("api.example.org", 443)], &[]);
    rig.name("api.example.org", &[PUBLIC]);
    let text = kill_during_a_held_dial(
        &rig,
        "api.example.org:443",
        vec![
            lan_view(&ranges, vec![lan_item(1, &[], &[])]),
            lan_view(&ranges, vec![lan_item(1, &[("api.example.org", 443)], &[])]),
        ],
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 403"), "not a 200: {text}");
    assert!(text.contains("not_listed"), "answered not_listed: {text}");
    assert!(!text.contains("address_class"), "{text}");
    assert_eq!(reason_count(&rig, 1, "not_listed"), 1, "one not_listed row");
    assert_eq!(
        reason_count(&rig, 1, "address_class"),
        0,
        "no address_class row"
    );
    assert_eq!(rig.egress.open_tunnels(), 0);
}

/// F2: a lease that leaves the view and is listed again while a tunnel's
/// dial is held: the tunnel belongs to the entry that left, so it is
/// refused `lease_gone` and, as for any lease that left the view, no row is
/// written; in particular none lands on the new entry that took its place.
#[tokio::test(start_paused = true)]
async fn a_lease_that_left_and_was_listed_again_records_no_row_for_the_old_tunnel() {
    let ranges = ["192.168.10.0/24"];
    let rig = lan_rig(&ranges, &[("api.example.org", 443)], &[]);
    rig.name("api.example.org", &[PUBLIC]);
    let text = kill_during_a_held_dial(
        &rig,
        "api.example.org:443",
        vec![
            lan_view(&ranges, Vec::new()),
            lan_view(&ranges, vec![lan_item(1, &[("api.example.org", 443)], &[])]),
        ],
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 403"), "not a 200: {text}");
    assert!(text.contains("lease_gone"), "answered lease_gone: {text}");
    assert_eq!(refused_total(&rig, 1), 0, "no refusal row at all");
    assert_eq!(rig.egress.open_tunnels(), 0);
}

/// F3: a kill that lands while the last address's dial fails is recorded
/// under the kill's cause, not as `connect`: the kill is looked at once more
/// before the dial's own failure is answered.
#[tokio::test(start_paused = true)]
async fn a_kill_during_the_last_failed_dial_is_recorded_under_its_cause_not_connect() {
    let ranges = ["192.168.10.0/24"];
    let rig = lan_rig(&ranges, &[("api.example.org", 443)], &[]);
    rig.name("api.example.org", &[PUBLIC]);
    *rig.connector.refuse.lock().unwrap() = true;
    let text = kill_during_a_held_dial(
        &rig,
        "api.example.org:443",
        vec![lan_view(&ranges, vec![lan_item(1, &[], &[])])],
    )
    .await;
    assert!(text.starts_with("HTTP/1.1 403"), "{text}");
    assert!(text.contains("not_listed"), "answered not_listed: {text}");
    assert_eq!(reason_count(&rig, 1, "not_listed"), 1, "one not_listed row");
    assert_eq!(reason_count(&rig, 1, "connect"), 0, "no connect row");
    assert_eq!(
        rig.connector.far.lock().unwrap().len(),
        0,
        "nothing connected"
    );
    assert_eq!(rig.egress.open_tunnels(), 0);
}

// ------------------------------------------------ the node host's own addresses

/// SJ175: a host address inside an allowed range is refused as
/// `lan_host_address` and never dialled, for a literal and for a name, in
/// either family; a neighbour in the same range still works; and the
/// IPv4-mapped form of a host address is refused too (as `address_class`,
/// the table of addresses no class may reach catching it first).
#[tokio::test(start_paused = true)]
async fn sj171_host_address_in_range_is_refused() {
    let rig = lan_rig(
        &["192.168.10.0/24", "fd12:3456::/48"],
        &[],
        &[
            ("192.168.10.7", 80),
            ("192.168.10.8", 80),
            ("nas.home.example", 445),
            ("fd12:3456::7", 80),
        ],
    );
    rig.egress
        .set_host_addresses(cidrs(&["192.168.10.7/32", "fd12:3456::7/128"]));
    let (status, _) = connect(&rig, 1, "192.168.10.8:80").await;
    assert_eq!(status, 200, "a neighbour of the host address is a device");
    let mut client = begin_connect(&rig, 1, "192.168.10.7:80").await;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.contains("address_class"), "{text}");
    assert!(!text.contains("lan_host_address"), "{text}");
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 1);
    // A name that answers with the host address, alone or among others.
    for answer in [vec!["192.168.10.7"], vec!["192.168.10.8", "192.168.10.7"]] {
        rig.name("nas.home.example", &answer);
        let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
        assert_eq!(status, 403);
    }
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 3);
    // The mapped form of the host address, as an answer for a name.
    rig.name("nas.home.example", &["::ffff:192.168.10.7"]);
    let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
    assert_eq!(status, 403);
    assert_eq!(reason_count(&rig, 1, "address_class"), 1);
    // The IPv6 host address, as an answer for a name.
    rig.name("nas.home.example", &["fd12:3456::7"]);
    let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
    assert_eq!(status, 403);
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 4);
    // The IPv6 host address dialled as a literal.
    let mut client = begin_connect(&rig, 1, "[fd12:3456::7]:80").await;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.contains("address_class"), "{text}");
    assert!(!text.contains("lan_host_address"), "{text}");
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 5);
    // The IPv6 host address among others in an answer.
    for answer in [
        vec!["fd12:3456::8", "fd12:3456::7"],
        vec!["fd12:3456::7", "fd12:3456::8"],
    ] {
        rig.name("nas.home.example", &answer);
        let (status, _) = connect(&rig, 1, "nas.home.example:445").await;
        assert_eq!(status, 403, "{answer:?}");
    }
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 7);
    // Only the neighbour was ever dialled.
    assert_eq!(rig.events.count("connect"), 1);
}

/// SJ175: with LAN ranges configured and no host address supplied, every
/// LAN tunnel is refused as `host_addresses_unset`, an address outside the
/// ranges stays `address_class`, and the external class is unaffected.
#[tokio::test(start_paused = true)]
async fn sj171_host_addresses_unset_refuses_lan_when_ranges_set() {
    let rig = lan_rig(
        &["192.168.10.0/24"],
        &[("api.example.org", 443)],
        &[("192.168.10.7", 80), ("192.168.99.7", 80)],
    );
    rig.egress.set_host_addresses(Vec::new());
    let (status, _) = connect(&rig, 1, "192.168.10.7:80").await;
    assert_eq!(status, 403);
    assert_eq!(reason_count(&rig, 1, "host_addresses_unset"), 1);
    let (status, _) = connect(&rig, 1, "192.168.99.7:80").await;
    assert_eq!(status, 403);
    assert_eq!(reason_count(&rig, 1, "address_class"), 1);
    assert_eq!(rig.events.count("connect"), 0, "nothing was dialled");
    rig.name("api.example.org", &[PUBLIC]);
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    // Supplying one opens the class again.
    rig.egress.set_host_addresses(cidrs(&[HOST_ELSEWHERE]));
    let (status, _) = connect(&rig, 1, "192.168.10.7:80").await;
    assert_eq!(status, 200);
}

/// SJ175: a host address learned while a LAN tunnel is open closes that
/// tunnel, and so does clearing the list; the refusal is the real cause.
#[tokio::test(start_paused = true)]
async fn recheck_closes_tunnel_when_host_address_added() {
    for how in ["added", "cleared"] {
        let rig = lan_rig(
            &["192.168.10.0/24"],
            &[],
            &[("192.168.10.7", 80), ("192.168.10.8", 80)],
        );
        let (status, mut seven) = connect(&rig, 1, "192.168.10.7:80").await;
        assert_eq!(status, 200, "{how}");
        let (status, mut eight) = connect(&rig, 1, "192.168.10.8:80").await;
        assert_eq!(status, 200, "{how}");
        assert_eq!(rig.egress.open_tunnels(), 2, "{how}");
        if how == "added" {
            rig.egress
                .set_host_addresses(cidrs(&[HOST_ELSEWHERE, "192.168.10.7/32"]));
        } else {
            rig.egress.set_host_addresses(Vec::new());
        }
        let mut rest = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(2), seven.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "{how}: the tunnel to .7 is closed");
        if how == "added" {
            assert_eq!(rig.egress.open_tunnels(), 1, "the other stays");
            let probe =
                tokio::time::timeout(Duration::from_millis(50), eight.read(&mut [0u8; 1])).await;
            assert!(probe.is_err(), "and it is still quiet");
        } else {
            let end =
                tokio::time::timeout(Duration::from_secs(2), eight.read_to_end(&mut rest)).await;
            assert!(end.is_ok(), "every LAN tunnel is closed");
            assert_eq!(rig.egress.open_tunnels(), 0);
        }
    }
}

/// SJ175: a tunnel cut between the connect and the 200 because the host
/// address set now covers it is refused under `lan_host_address`, with no
/// 200.
#[tokio::test(start_paused = true)]
async fn a_kill_for_a_host_address_before_the_200_is_recorded_under_its_cause() {
    let rig = lan_rig(&["192.168.10.0/24"], &[], &[("nas.home.example", 445)]);
    rig.name("nas.home.example", &["192.168.10.7"]);
    let gate = Arc::new(tokio::sync::Notify::new());
    *rig.connector.hold.lock().unwrap() = Some(Arc::clone(&gate));
    let mut client = begin_connect(&rig, 1, "nas.home.example:445").await;
    while rig.events.count("connect ") == 0 {
        tokio::task::yield_now().await;
    }
    rig.egress
        .set_host_addresses(cidrs(&[HOST_ELSEWHERE, "192.168.10.7/32"]));
    gate.notify_one();
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.starts_with("HTTP/1.1 403"), "{text}");
    assert!(text.contains("address_class"), "{text}");
    assert!(!text.contains("lan_host_address"), "{text}");
    assert_eq!(reason_count(&rig, 1, "lan_host_address"), 1);
}

/// SJ175: the host's addresses are refused for an external destination too
/// (a name the member controls can point at the host's public address):
/// 403 `host_address`, whole answer, nothing dialled; and an empty set
/// refuses nothing in the external class.
#[tokio::test(start_paused = true)]
async fn sj175_external_name_resolving_to_a_host_address_is_refused() {
    let rig = lan_rig(&["192.168.10.0/24"], &[("api.example.org", 443)], &[]);
    rig.egress
        .set_host_addresses(cidrs(&[HOST_ELSEWHERE, "93.184.216.35/32"]));
    for answer in [
        vec!["93.184.216.35"],
        vec![PUBLIC, "93.184.216.35"],
        vec!["93.184.216.35", PUBLIC],
    ] {
        rig.name("api.example.org", &answer);
        let (status, _) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 403, "{answer:?}");
    }
    assert_eq!(reason_count(&rig, 1, "host_address"), 3);
    assert_eq!(rig.events.count("connect"), 0, "nothing was dialled");
    // The IPv4-mapped form of a host address does not slip past the list
    // (which is matched on the form given): the whole answer is refused as
    // an address no class may reach, alone or among a good address.
    for answer in [
        vec!["::ffff:93.184.216.35"],
        vec![PUBLIC, "::ffff:93.184.216.35"],
        vec!["::ffff:93.184.216.35", PUBLIC],
    ] {
        rig.name("api.example.org", &answer);
        let (status, _) = connect(&rig, 1, "api.example.org:443").await;
        assert_eq!(status, 403, "{answer:?}");
    }
    assert_eq!(reason_count(&rig, 1, "address_class"), 3);
    assert_eq!(rig.events.count("connect"), 0, "nothing was dialled");
    // The job is told `address_class`, never the specific reason (the usage
    // row above keeps `host_address`).
    rig.name("api.example.org", &["93.184.216.35"]);
    let mut client = begin_connect(&rig, 1, "api.example.org:443").await;
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).await.unwrap();
    let text = String::from_utf8_lossy(&answer);
    assert!(text.contains("address_class"), "{text}");
    assert!(!text.contains("host_address"), "{text}");
    assert_eq!(reason_count(&rig, 1, "host_address"), 4);
    rig.name("api.example.org", &[PUBLIC]);
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    // An empty set does not refuse the external class.
    rig.egress.set_host_addresses(Vec::new());
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    rig.name("api.example.org", &["93.184.216.35"]);
    let (status, _) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200, "no host address is known, so none is refused");
}

/// SJ175: an open external tunnel whose address becomes a host address is
/// closed.
#[tokio::test(start_paused = true)]
async fn recheck_closes_external_tunnel_when_host_address_added() {
    let rig = lan_rig(&["192.168.10.0/24"], &[("api.example.org", 443)], &[]);
    rig.name("api.example.org", &[PUBLIC]);
    let (status, mut client) = connect(&rig, 1, "api.example.org:443").await;
    assert_eq!(status, 200);
    rig.egress
        .set_host_addresses(cidrs(&[HOST_ELSEWHERE, &format!("{PUBLIC}/32")]));
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "the tunnel is closed");
    assert_eq!(rig.egress.open_tunnels(), 0);
}
