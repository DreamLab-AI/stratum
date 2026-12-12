//! The unsigned profile read (E3a.12, E3a.13, E3a.14, the gate's half of
//! E3a.15; review D11, D15 to D21).

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;

use stratum_node_core::{profile_card, DidNostr};

use crate::common::{
    get_req, key, parse_reply, pk, send, send_raw, sign, Behaviour, Harness, Reply, HOST, ORIGIN,
};
use crate::suspension::{apply, set_state};

/// The standard card of the member whose key is `owner` (64 hex digits).
fn card_of(owner: &str) -> Vec<u8> {
    profile_card(&DidNostr::from_hex(owner).expect("a key")).into_bytes()
}

/// The standard card of owner A, as bytes.
fn a_card(h: &Harness) -> Vec<u8> {
    card_of(&pk(&h.a))
}

/// The standard card of `owner`, padded with trailing white space to
/// exactly `size` bytes: still the same JSON document.
fn padded_card(owner: &str, size: usize) -> Vec<u8> {
    let mut card = card_of(owner);
    card.resize(size, b' ');
    card
}

/// What the pod server answers for a public card, with the fields the
/// profile spike measured and a few more that must not pass.
fn card_ok(body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/ld+json\r\netag: \"89f0\"\r\nlast-modified: Thu, 03 Dec 2026 10:00:00 GMT\r\nwac-allow: user=\"\", public=\"\"\r\nupdates-via: wss://stratum.test/.notifications\r\ncache-control: private, no-cache, must-revalidate\r\nlink: </pods/x/profile/card.jsonld.acl>; rel=\"acl\"\r\naccept-ranges: bytes\r\nx-content-type-options: nosniff\r\nset-cookie: s=1\r\naccess-control-allow-origin: *\r\nvary: Accept\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn upstream_answer(head: &str, body: &[u8]) -> Vec<u8> {
    let mut out = head.as_bytes().to_vec();
    out.extend_from_slice(body);
    out
}

fn card_path(owner: &str) -> String {
    format!("/pods/{owner}/profile/card.jsonld")
}

/// An unsigned request with `method` for `target`, closing the connection.
fn req(method: &str, target: &str) -> Vec<u8> {
    format!("{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").into_bytes()
}

/// The bytes of a raw answer up to and including the blank line.
fn head_of(raw: &[u8]) -> &[u8] {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a head");
    &raw[..end + 4]
}

/// The decision on the last log line.
fn last_decision(h: &Harness) -> String {
    let text = h.log.text();
    let line = text.lines().last().expect("a log line");
    let entry: serde_json::Value = serde_json::from_str(line).expect("json line");
    entry["decision"].as_str().expect("decision").to_owned()
}

/// Waits until the upstream stand-in has received `n` requests.
async fn wait_upstream(h: &Harness, n: usize) {
    for _ in 0..500 {
        if h.upstream.count() >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.upstream.count(), n, "requests upstream");
}

/// A gate whose upstream serves a public card.
async fn harness() -> Harness {
    let h = Harness::start().await;
    h.upstream.set(Behaviour::Respond(card_ok(&a_card(&h))));
    h
}

/// The field names of a reply, in order.
fn names(r: &Reply) -> Vec<String> {
    r.headers.iter().map(|(n, _)| n.clone()).collect()
}

/// E3a.12, E3a.14: an unsigned `GET` or `HEAD` of exactly the profile
/// path is served for an `active`, `provisioned` or `suspended` owner,
/// with exactly the seven permitted fields (plus `Connection: close`, the
/// framing field the gate adds when the connection ends); `GET` carries the
/// stored bytes and `HEAD` the length a `GET` has and no body.
#[tokio::test]
async fn e3a_12_profile_is_served_for_listed_owners_with_exactly_the_permitted_fields() {
    for method in ["GET", "HEAD"] {
        served_matrix(method).await;
    }
}

async fn served_matrix(method: &str) {
    let p = key(5);
    let pp = pk(&p);
    let h = Harness::start_with(|o| o, |dir| dir.members.push((pp.clone(), "provisioned"))).await;
    let b = pk(&h.b);
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    for owner in [pk(&h.a), pp.clone(), pk(&h.b)] {
        let card = card_of(&owner);
        h.upstream.set(Behaviour::Respond(card_ok(&card)));
        let raw = send_raw(h.addr, &req(method, &card_path(&owner))).await;
        let r = parse_reply(&raw).expect("reply");
        assert_eq!(r.status, 200, "{method}: served for {owner}");
        assert_eq!(
            names(&r),
            [
                "Content-Type",
                "Content-Length",
                "ETag",
                "Last-Modified",
                "X-Content-Type-Options",
                "Content-Security-Policy",
                "Cache-Control",
                "Connection"
            ],
            "{method}: exactly these fields"
        );
        assert_eq!(
            r.header("content-type"),
            Some("application/ld+json"),
            "type"
        );
        assert_eq!(
            r.header("content-length"),
            Some(card.len().to_string().as_str()),
            "{method}: the length a GET has"
        );
        assert_eq!(r.header("etag"), Some("\"89f0\""), "etag");
        assert_eq!(
            r.header("last-modified"),
            Some("Thu, 03 Dec 2026 10:00:00 GMT"),
            "last-modified"
        );
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "nosniff"
        );
        assert_eq!(r.header("content-security-policy"), Some("sandbox"), "csp");
        assert_eq!(r.header("cache-control"), Some("no-store"), "no-store");
        assert_eq!(r.header("connection"), Some("close"), "framing");
        if method == "GET" {
            assert_eq!(r.body, card, "the stored bytes");
        } else {
            assert_eq!(raw.len(), head_of(&raw).len(), "HEAD: no body");
        }
        assert!(
            h.upstream
                .last()
                .head
                .starts_with(&format!("GET {} HTTP/1.1\r\n", card_path(&owner))),
            "forwarded as GET, whatever the method"
        );
    }
    assert_eq!(h.upstream.count(), 3, "{method}: three reads forwarded");
    // The log names the owner, no requester, and the decision.
    let text = h.log.text();
    let line = text.lines().last().expect("line");
    let entry: serde_json::Value = serde_json::from_str(line).expect("json");
    assert_eq!(entry["decision"], "profile", "decision");
    assert_eq!(entry["status"], 200, "status");
    assert!(entry["requester"].is_null(), "no requester");
}

/// E3a.12, E3a.15: for any other owner (never a member, removed, in an
/// unknown state) the answer is the same 404, byte for byte, as for a
/// private or missing card, a card of another type or an oversize one.
///
/// Run for `GET` and for `HEAD`; each method is compared with its own
/// reference, since a `HEAD` answer has no body.
#[tokio::test]
async fn e3a_12_every_refusal_is_the_same_404() {
    for method in ["GET", "HEAD"] {
        refusal_matrix(method).await;
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one row per upstream answer the contract refuses"
)]
async fn refusal_matrix(method: &str) {
    let h = harness().await;
    let (pa, pb, pc) = (pk(&h.a), pk(&h.b), pk(&h.c));
    let reference = send_raw(h.addr, &req(method, &card_path(&pc))).await;
    let r = parse_reply(&reference).expect("reply");
    assert_eq!(r.status, 404, "{method}: never a member");
    if method == "GET" {
        assert_eq!(r.error_code(), "not_found", "code");
    }
    assert_eq!(h.upstream.count(), 0, "not forwarded for a stranger");
    let big = padded_card(&pa, 65_537);
    let own_card = card_of(&pa);
    let upstream_refusals: Vec<(&str, Vec<u8>)> = vec![
        (
            "private",
            upstream_answer(
                "HTTP/1.1 401 Unauthorized\r\nwww-authenticate: Nostr realm=\"Solid\"\r\ncontent-length: 0\r\n\r\n",
                b"",
            ),
        ),
        (
            "missing",
            upstream_answer(
                "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nx-content-type-options: nosniff\r\n\r\n",
                b"",
            ),
        ),
        (
            "another type",
            upstream_answer(
                &format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/turtle\r\ncontent-length: {}\r\n\r\n",
                    own_card.len()
                ),
                &own_card,
            ),
        ),
        (
            "plain JSON",
            upstream_answer(
                &format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
                    own_card.len()
                ),
                &own_card,
            ),
        ),
        (
            "JSON-LD with parameters",
            upstream_answer(
                &format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/ld+json; charset=utf-8\r\ncontent-length: {}\r\n\r\n",
                    own_card.len()
                ),
                &own_card,
            ),
        ),
        (
            "two content types",
            upstream_answer(
                &format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/ld+json\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\r\n",
                    own_card.len()
                ),
                &own_card,
            ),
        ),
        ("a card of someone else", card_ok(&card_of(&pb))),
        ("not JSON", card_ok(b"@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n")),
        ("an empty card", card_ok(b"")),
        ("oversize by its length", card_ok(&big)),
        (
            "oversize chunked",
            upstream_answer(
                "HTTP/1.1 200 OK\r\ncontent-type: application/ld+json\r\ntransfer-encoding: chunked\r\n\r\n10000\r\n",
                &[&padded_card(&pa, 65_536)[..], b"\r\n1\r\nx\r\n0\r\n\r\n"].concat(),
            ),
        ),
        (
            "a redirect",
            upstream_answer(
                "HTTP/1.1 302 Found\r\nlocation: /elsewhere\r\ncontent-length: 0\r\n\r\n",
                b"",
            ),
        ),
    ];
    for (what, answer) in upstream_refusals {
        h.upstream.set(Behaviour::Respond(answer));
        let raw = send_raw(h.addr, &req(method, &card_path(&pa))).await;
        assert_eq!(
            raw, reference,
            "{method} {what}: the same 404, byte for byte"
        );
    }
    // A removed owner, and an owner in a state the gate does not know.
    h.upstream.set(Behaviour::Respond(card_ok(&own_card)));
    let gone = pb.clone();
    apply(&h, |d| d.members.retain(|(pk, _)| *pk != gone)).await;
    let raw = send_raw(h.addr, &req(method, &card_path(&pb))).await;
    assert_eq!(raw, reference, "{method}: removed owner");
    let a = pk(&h.a);
    apply(&h, |d| set_state(d, &a, "dormant")).await;
    let raw = send_raw(h.addr, &req(method, &card_path(&pa))).await;
    assert_eq!(raw, reference, "{method}: unknown owner");
    assert_eq!(
        h.upstream.count(),
        12,
        "{method}: only the twelve listed-owner reads"
    );
}

/// E3a.14: a card of exactly 64 KiB is served, by `GET` as a stated length
/// and as a chunked body.
#[tokio::test]
async fn e3a_14_a_card_of_exactly_64_kib_is_served() {
    let h = harness().await;
    let full = padded_card(&pk(&h.a), 65_536);
    h.upstream.set(Behaviour::Respond(card_ok(&full)));
    let r = send(h.addr, &get_req(&card_path(&pk(&h.a)), None)).await;
    assert_eq!(r.status, 200, "at the limit");
    assert_eq!(r.body.len(), 65_536, "whole body");
    h.upstream.set(Behaviour::Respond(upstream_answer(
        "HTTP/1.1 200 OK\r\ncontent-type: application/ld+json\r\ntransfer-encoding: chunked\r\n\r\n8000\r\n",
        &[&full[..32_768], b"\r\n8000\r\n", &full[32_768..], b"\r\n0\r\n\r\n"].concat(),
    )));
    let r = send(h.addr, &get_req(&card_path(&pk(&h.a)), None)).await;
    assert_eq!(r.status, 200, "chunked at the limit");
    assert_eq!(r.header("content-length"), Some("65536"), "re-framed");
    assert_eq!(r.body, full, "whole body");
    assert_eq!(r.header("etag"), None, "no etag sent, none invented");
}

/// E3a.14, D1: a `HEAD` is forwarded as a `GET` so that the card can be
/// judged; the answer states the length a `GET` has and carries no body. A
/// card over the limit, or naming someone else, is the same 404 as for a
/// `GET`.
#[tokio::test]
async fn e3a_14_head_states_the_length_without_a_body() {
    let h = harness().await;
    let card = a_card(&h);
    let target = card_path(&pk(&h.a));
    let raw = format!("HEAD {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    let bytes = send_raw(h.addr, raw.as_bytes()).await;
    let r = parse_reply(&bytes).expect("reply");
    assert_eq!(r.status, 200, "head");
    assert_eq!(
        r.header("content-length"),
        Some(card.len().to_string().as_str()),
        "length a GET has"
    );
    let end = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head end");
    assert_eq!(bytes.len(), end + 4, "no body");
    assert!(
        h.upstream
            .last()
            .head
            .starts_with(&format!("GET {target} HTTP/1.1\r\n")),
        "forwarded as GET"
    );
    let get = format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n");
    let get_bytes = send_raw(h.addr, get.as_bytes()).await;
    assert_eq!(
        head_of(&get_bytes),
        head_of(&bytes),
        "HEAD has the head a GET has"
    );
    // Over the limit, or naming someone else: the 404.
    for answer in [
        card_ok(&padded_card(&pk(&h.a), 65_537)),
        card_ok(&card_of(&pk(&h.b))),
        card_ok(b"{}"),
    ] {
        h.upstream.set(Behaviour::Respond(answer));
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 404, "refused for HEAD");
        let g = send(h.addr, get.as_bytes()).await;
        assert_eq!(g.status, 404, "and for GET");
    }
}

/// D1: a card that does not name exactly its owner is the gate's 404, byte
/// for byte the answer for a missing card, and is logged as
/// `profile_not_owner` where a missing or private card is
/// `profile_not_served`. A card that is not the standard one but names the
/// owner (a JSS-style profile with an absolute subject, a rich hand-written
/// one) is served.
#[tokio::test]
async fn d1_a_card_that_does_not_name_its_owner_is_the_same_404() {
    let h = harness().await;
    let (pa, pb) = (pk(&h.a), pk(&h.b));
    let missing = upstream_answer("HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n", b"");
    h.upstream.set(Behaviour::Respond(missing));
    let reference = send_raw(h.addr, &req("GET", &card_path(&pa))).await;
    assert_eq!(
        parse_reply(&reference).expect("reply").status,
        404,
        "missing"
    );
    assert_eq!(last_decision(&h), "profile_not_served", "decision");

    let card = |link: &str, extra: &str| {
        format!(
            r##"{{"@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "owl": "http://www.w3.org/2002/07/owl#"}},
              "@id": "#me", "@type": "foaf:Person", {extra} "owl:sameAs": {{"@id": "did:nostr:{link}"}}}}"##
        )
        .into_bytes()
    };
    for (what, body) in [
        ("someone else's card", card_of(&pb)),
        (
            "a second identity",
            card(
                &pa,
                &format!(r#""foaf:account": {{"@id": "did:nostr:{pb}"}},"#),
            ),
        ),
        (
            "another subject",
            String::from_utf8(card(&pa, ""))
                .expect("utf-8")
                .replace("\"#me\"", "\"#you\"")
                .into_bytes(),
        ),
        (
            "not JSON",
            b"@prefix foaf: <http://xmlns.com/foaf/0.1/> .".to_vec(),
        ),
    ] {
        h.upstream.set(Behaviour::Respond(card_ok(&body)));
        let raw = send_raw(h.addr, &req("GET", &card_path(&pa))).await;
        assert_eq!(raw, reference, "{what}: the same 404, byte for byte");
        assert_eq!(last_decision(&h), "profile_not_owner", "{what}: decision");
    }

    // Served: a rich card that names the owner, and a JSS-style profile whose
    // subject is the absolute WebID under the canonical origin.
    let webid = format!("{ORIGIN}/pods/{pa}/profile/card.jsonld#me");
    let jss = format!(
        r#"{{"@context": {{"foaf": "http://xmlns.com/foaf/0.1/", "schema": "http://schema.org/"}},
          "@id": "{webid}", "@type": ["foaf:Person", "schema:Person"], "foaf:name": "Ada",
          "schema:sameAs": {{"@id": "did:nostr:{pa}"}}}}"#
    )
    .into_bytes();
    let rich = card(
        &pa,
        r#""foaf:nick": "ada", "foaf:interest": ["chess", "rowing"], "foaf:age": 36,"#,
    );
    for (what, body) in [("a JSS-style card", jss), ("a rich card", rich)] {
        h.upstream.set(Behaviour::Respond(card_ok(&body)));
        let r = send(h.addr, &get_req(&card_path(&pa), None)).await;
        assert_eq!(r.status, 200, "{what}: served");
        assert_eq!(r.body, body, "{what}: the stored bytes");
        assert_eq!(last_decision(&h), "profile", "{what}: decision");
    }
}

/// E3a.14: the request reaches the pod server with no `Authorization`, no
/// conditional or range field, `Accept: application/ld+json` whatever the caller
/// sent, and only the fixed forwarded fields; nothing of the caller's
/// passes.
#[tokio::test]
async fn e3a_14_upstream_request_is_fixed() {
    let h = harness().await;
    let target = card_path(&pk(&h.a));
    let raw = format!(
        "GET {target} HTTP/1.1\r\nHost: {HOST}\r\nAccept: application/ld+json\r\nAccept: text/html\r\nIf-None-Match: \"89f0\"\r\nIf-Match: *\r\nRange: bytes=0-3\r\nIf-Modified-Since: Thu, 01 Jan 2026 00:00:00 GMT\r\nContent-Type: text/plain\r\nContent-Length: 0\r\nCookie: c=1\r\nOrigin: https://stratum.test\r\nUser-Agent: probe\r\nX-Forwarded-For: x\r\nConnection: close\r\n\r\n"
    );
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.status, 200, "served");
    let up = h.upstream.last();
    assert_eq!(
        up.head,
        format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nAccept: application/ld+json\r\nConnection: close\r\n\r\n"),
        "byte for byte"
    );
    assert!(up.body.is_empty(), "no body");
}

/// E3a.14: an upstream that cannot be reached, closes without answering or
/// breaks off mid-body is 503 `pod_unavailable`.
#[tokio::test]
async fn e3a_14_upstream_failure_is_503_pod_unavailable() {
    let h = harness().await;
    let target = card_path(&pk(&h.a));
    for behaviour in [
        Behaviour::Close,
        Behaviour::Respond(upstream_answer(
            "HTTP/1.1 200 OK\r\ncontent-type: application/ld+json\r\ncontent-length: 100\r\n\r\n",
            b"short",
        )),
        Behaviour::Respond(b"NOT HTTP\r\n\r\n".to_vec()),
    ] {
        h.upstream.set(behaviour);
        let r = send(h.addr, &get_req(&target, None)).await;
        assert_eq!(r.status, 503, "upstream failed");
        assert_eq!(r.error_code(), "pod_unavailable", "code");
    }
}

/// E3a.14: at most 32 unsigned reads are in flight; the 33rd is 503. They
/// take no write permit and no replay entry: the same request twice is
/// served twice, and a write runs beside them.
#[tokio::test]
async fn e3a_14_the_33rd_concurrent_unsigned_read_is_503() {
    let h = harness().await;
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), card_ok(&a_card(&h))));
    let target = card_path(&pk(&h.a));
    let mut tasks = Vec::new();
    for _ in 0..stratum_gate::MAX_PROFILE_READS {
        let addr = h.addr;
        let raw = get_req(&target, None);
        tasks.push(tokio::spawn(async move { send(addr, &raw).await.status }));
    }
    for _ in 0..300 {
        if h.upstream.count() == 32 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.upstream.count(), 32, "32 in flight");
    let r = send(h.addr, &get_req(&target, None)).await;
    assert_eq!(r.status, 503, "the 33rd");
    assert_eq!(r.error_code(), "gate_unavailable", "code");
    release.notify_waiters();
    for t in tasks {
        assert_eq!(t.await.expect("task"), 200, "the 32 complete");
    }
    h.upstream.set(Behaviour::Respond(card_ok(&a_card(&h))));
    let raw = get_req(&target, None);
    assert_eq!(send(h.addr, &raw).await.status, 200, "slots returned");
    assert_eq!(send(h.addr, &raw).await.status, 200, "no replay entry");
}

/// E3a.14: an exchange not finished within the deadline has its
/// connection closed with no answer, and its slot is returned.
#[tokio::test]
async fn e3a_14_an_exchange_over_the_deadline_is_closed() {
    let h = Harness::start_with(
        |o| o.with_profile_deadline(Duration::from_millis(500)),
        |_| {},
    )
    .await;
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), card_ok(&a_card(&h))));
    let target = card_path(&pk(&h.a));
    let at = tokio::time::Instant::now();
    let raw = send_raw(h.addr, &get_req(&target, None)).await;
    assert!(raw.is_empty(), "closed with no answer");
    assert!(at.elapsed() < Duration::from_secs(3), "at the deadline");
    assert!(
        h.log.text().contains(r#""decision":"profile_timeout""#),
        "logged"
    );
    h.upstream.set(Behaviour::Respond(card_ok(&a_card(&h))));
    release.notify_waiters();
    assert_eq!(
        send(h.addr, &get_req(&target, None)).await.status,
        200,
        "slot returned"
    );
}

/// Reads exactly one response from a kept-alive connection.
async fn read_one(stream: &mut TcpStream) -> Reply {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .map_or(0, |v| v.trim().parse::<usize>().expect("length"));
            if buf.len() >= end + 4 + length {
                return parse_reply(&buf[..end + 4 + length]).expect("reply");
            }
        }
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .expect("in time")
            .expect("read");
        assert!(n > 0, "connection closed early");
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// E3a.14, D17: on one connection, an unsigned profile read is followed by
/// requests that are each judged on their own: a signed request is
/// verified (and forwarded with its `Authorization`), a forged one is 401,
/// and an unsigned one for another path is 401.
#[tokio::test]
async fn e3a_14_later_requests_on_the_connection_are_judged_on_their_own() {
    let h = harness().await;
    let (pa, pb) = (pk(&h.a), pk(&h.b));
    let profile = format!("GET {} HTTP/1.1\r\nHost: {HOST}\r\n\r\n", card_path(&pa));
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    s.write_all(profile.as_bytes()).await.expect("write");
    let r = read_one(&mut s).await;
    assert_eq!(r.status, 200, "unsigned read");
    assert_eq!(r.header("connection"), None, "kept alive");
    let own = format!("/pods/{pa}/x");
    let auth = sign(&h.a, "GET", &own, None, h.now());
    let signed = format!("GET {own} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\n\r\n");
    s.write_all(signed.as_bytes()).await.expect("write");
    let r = read_one(&mut s).await;
    assert_eq!(r.status, 200, "signed request verified and forwarded");
    assert!(
        h.upstream
            .last()
            .head
            .contains(&format!("Authorization: {auth}\r\n")),
        "forwarded with its signature"
    );
    // Unsigned again, then a request signed for another path.
    s.write_all(profile.as_bytes()).await.expect("write");
    assert_eq!(read_one(&mut s).await.status, 200, "unsigned again");
    let wrong = sign(&h.a, "GET", &format!("/pods/{pb}/y"), None, h.now());
    let forged = format!(
        "GET /pods/{pb}/x HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {wrong}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(forged.as_bytes()).await.expect("write");
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut rest)).await;
    let r = parse_reply(&rest).expect("reply");
    assert_eq!(r.status, 401, "a bad signature after an unsigned read");
    // Unsigned after unsigned, for a neighbour.
    let mut s = TcpStream::connect(h.addr).await.expect("connect");
    let neighbour = format!(
        "GET /pods/{pa}/profile/other HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(profile.as_bytes()).await.expect("write");
    assert_eq!(read_one(&mut s).await.status, 200, "profile");
    s.write_all(neighbour.as_bytes()).await.expect("write");
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut rest)).await;
    let r = parse_reply(&rest).expect("reply");
    assert_eq!(r.status, 401, "the neighbour needs a signature");
    assert_eq!(h.upstream.count(), 4, "three profile reads and one signed");
}

/// E3a.13: every other unsigned request is refused exactly as in Step 2,
/// at the gate, whatever the pod server would serve. Each row is the raw
/// bytes of one request, with the status and code Step 2 gives it.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one row per case in the contract's list"
)]
async fn e3a_13_raw_byte_refusal_table() {
    let h = harness().await;
    let pa = pk(&h.a);
    let up = pa.to_uppercase();
    let get = |target: &str| {
        format!("GET {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
    };
    let method = |m: &str| {
        format!(
            "{m} /pods/{pa}/profile/card.jsonld HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    };
    let p = |rest: &str| format!("/pods/{pa}/profile/{rest}");
    let rows: Vec<(&str, String, u16, &str)> = vec![
        ("card.jsonld.acl", get(&p("card.jsonld.acl")), 401, "unauthorized"),
        ("card.jsonld/", get(&p("card.jsonld/")), 401, "unauthorized"),
        ("the older name", get(&p("card")), 401, "unauthorized"),
        ("the older name's ACL", get(&p("card.acl")), 401, "unauthorized"),
        ("card.json", get(&p("card.json")), 401, "unauthorized"),
        ("card.JSONLD", get(&p("card.JSONLD")), 401, "unauthorized"),
        ("card%2ejsonld", get(&p("card%2ejsonld")), 400, "bad_request"),
        ("Card.jsonld", get(&p("Card.jsonld")), 401, "unauthorized"),
        ("card.ACL", get(&p("card.jsonld.ACL")), 401, "unauthorized"),
        ("profile/", get(&format!("/pods/{pa}/profile/")), 401, "unauthorized"),
        ("profile", get(&format!("/pods/{pa}/profile")), 401, "unauthorized"),
        ("card.meta", get(&p("card.jsonld.meta")), 401, "unauthorized"),
        ("card.meta.json", get(&p("card.jsonld.meta.json")), 401, "unauthorized"),
        ("a neighbour", get(&p("other")), 401, "unauthorized"),
        ("the pod root", get(&format!("/pods/{pa}/")), 401, "unauthorized"),
        ("the root ACL", get(&format!("/pods/{pa}.acl")), 401, "unauthorized"),
        ("profile//card", get(&format!("/pods/{pa}/profile//card.jsonld")), 400, "bad_request"),
        ("profile/./card", get(&p("./card.jsonld")), 400, "bad_request"),
        ("profile/x/../card", get(&p("x/../card.jsonld")), 400, "bad_request"),
        ("profile/%2e/card", get(&p("%2e/card.jsonld")), 400, "bad_request"),
        ("card%00", get(&p("card.jsonld%00")), 400, "bad_request"),
        ("a fragment", get(&p("card.jsonld#me")), 400, "bad_request"),
        ("upper-case key", get(&format!("/pods/{up}/profile/card.jsonld")), 404, "not_found"),
        ("a bare ?", get(&p("card.jsonld?")), 401, "unauthorized"),
        ("a query", get(&p("card.jsonld?x=1")), 401, "unauthorized"),
        (
            "a body",
            format!(
                "GET {} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody",
                p("card.jsonld")
            ),
            400,
            "bad_request",
        ),
        (
            "an empty Authorization",
            format!(
                "GET {} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: \r\nConnection: close\r\n\r\n",
                p("card.jsonld")
            ),
            401,
            "unauthorized",
        ),
        (
            "a malformed Authorization",
            format!(
                "GET {} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: Nostr x\r\nConnection: close\r\n\r\n",
                p("card.jsonld")
            ),
            401,
            "unauthorized",
        ),
        (
            "a HEAD with an empty Authorization",
            format!(
                "HEAD {} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization:\r\nConnection: close\r\n\r\n",
                p("card.jsonld")
            ),
            401,
            "unauthorized",
        ),
        ("PUT", method("PUT"), 401, "unauthorized"),
        ("DELETE", method("DELETE"), 401, "unauthorized"),
        ("POST", method("POST"), 405, "method_not_allowed"),
        ("PATCH", method("PATCH"), 405, "method_not_allowed"),
        ("OPTIONS", method("OPTIONS"), 405, "method_not_allowed"),
        ("PROPFIND", method("PROPFIND"), 405, "method_not_allowed"),
        ("TRACE", method("TRACE"), 405, "method_not_allowed"),
        ("CONNECT", method("CONNECT"), 405, "method_not_allowed"),
        ("lower-case get", method("get"), 405, "method_not_allowed"),
        ("lower-case head", method("head"), 405, "method_not_allowed"),
    ];
    for (what, raw, status, code) in &rows {
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, *status, "{what}: status");
        if raw.starts_with("HEAD ") {
            // A `HEAD` refusal has no body to carry the code (review R16).
            assert!(r.body.is_empty(), "{what}: no body");
        } else {
            assert_eq!(r.error_code(), *code, "{what}: code");
        }
        if *status == 401 {
            assert_eq!(
                r.header("www-authenticate"),
                Some("Nostr"),
                "{what}: challenge"
            );
        }
    }
    assert_eq!(
        h.upstream.count(),
        0,
        "none of {} rows reached the pod server",
        rows.len()
    );
    // The control: the exact path is served by the same gate and upstream.
    assert_eq!(
        send(h.addr, get(&p("card.jsonld")).as_bytes()).await.status,
        200,
        "control"
    );
}

/// E3a.15 at the gate, D11: while B is suspended, B's unsigned profile is
/// served, B's other resources are refused unsigned (401) and signed
/// (403), and so is a signed request for the profile itself.
#[tokio::test]
async fn e3a_15_suspended_owner_keeps_only_the_unsigned_profile() {
    let h = harness().await;
    let b = pk(&h.b);
    apply(&h, |d| set_state(d, &b, "suspended")).await;
    let pb = pk(&h.b);
    h.upstream.set(Behaviour::Respond(card_ok(&card_of(&pb))));
    let r = send(h.addr, &get_req(&card_path(&pb), None)).await;
    assert_eq!(r.status, 200, "unsigned profile served");
    let r = send(h.addr, &get_req(&format!("/pods/{pb}/x"), None)).await;
    assert_eq!(r.status, 401, "another resource, unsigned");
    let r = send(h.addr, &h.signed_get(&h.b, &card_path(&pb))).await;
    assert_eq!(r.status, 403, "signed profile read by the owner");
    assert_eq!(r.error_code(), "suspended", "code");
    // Where the suspended member has no public card, the answer is 404.
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n".to_vec(),
    ));
    let r = send(h.addr, &get_req(&card_path(&pb), None)).await;
    assert_eq!(r.status, 404, "no public card");
    assert_eq!(h.upstream.count(), 2, "the two unsigned profile reads");
}

/// E2.16 kept: exactly one log line per unsigned profile request, whether
/// it is served, refused or closed at the deadline.
#[tokio::test]
async fn e3a_14_one_log_line_per_profile_request() {
    let h = Harness::start_with(
        |o| o.with_profile_deadline(Duration::from_millis(300)),
        |_| {},
    )
    .await;
    h.upstream.set(Behaviour::Respond(card_ok(&a_card(&h))));
    let lines = || h.log.text().lines().count();
    let served = get_req(&card_path(&pk(&h.a)), None);
    let before = lines();
    assert_eq!(send(h.addr, &served).await.status, 200, "served");
    assert_eq!(lines(), before + 1, "one line when served");
    let before = lines();
    let r = send(h.addr, &get_req(&card_path(&pk(&h.c)), None)).await;
    assert_eq!(r.status, 404, "stranger");
    assert_eq!(lines(), before + 1, "one line when refused");
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), card_ok(&a_card(&h))));
    let before = lines();
    assert!(send_raw(h.addr, &served).await.is_empty(), "closed");
    assert_eq!(lines(), before + 1, "one line when closed at the deadline");
    let text = h.log.text();
    let last: serde_json::Value =
        serde_json::from_str(text.lines().last().expect("line")).expect("json");
    assert_eq!(last["decision"], "profile_timeout", "decision");
    assert!(
        last["status"].is_null(),
        "no status when nothing was written"
    );
    release.notify_waiters();
}

/// Sends `raw` and reads until the gate closes, for up to 15 s; returns the
/// bytes and how long the connection lasted.
async fn send_timed(addr: std::net::SocketAddr, raw: Vec<u8>) -> (Vec<u8>, Duration) {
    let at = tokio::time::Instant::now();
    let mut s = TcpStream::connect(addr).await.expect("connect");
    s.write_all(&raw).await.expect("write");
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), s.read_to_end(&mut buf))
        .await
        .expect("closed within 15 s")
        .expect("read");
    (buf, at.elapsed())
}

/// E3a.14, review R48: with the default options, an exchange is closed
/// with no answer 10 s after the gate took it up, not sooner; and after 32
/// reads have all timed out, all 32 slots are back: 32 more are taken up
/// at once and the 33rd is 503.
#[tokio::test]
async fn e3a_14_default_deadline_is_10_s_and_every_slot_comes_back() {
    let h = harness().await;
    let target = card_path(&pk(&h.a));
    let first = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&first), card_ok(&a_card(&h))));
    let n = stratum_gate::MAX_PROFILE_READS;
    let timed: Vec<_> = (0..n)
        .map(|_| tokio::spawn(send_timed(h.addr, get_req(&target, None))))
        .collect();
    for t in timed {
        let (raw, lasted) = t.await.expect("task");
        assert!(raw.is_empty(), "closed with no answer");
        assert!(
            lasted >= Duration::from_millis(9_900),
            "not before the 10 s deadline: {lasted:?}"
        );
        assert!(
            lasted < Duration::from_millis(11_500),
            "at the 10 s deadline: {lasted:?}"
        );
    }
    assert_eq!(h.upstream.count(), n, "each was forwarded once");
    let second = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&second), card_ok(&a_card(&h))));
    let held: Vec<_> = (0..n)
        .map(|_| tokio::spawn(send_timed(h.addr, get_req(&target, None))))
        .collect();
    wait_upstream(&h, 2 * n).await;
    let r = send(h.addr, &get_req(&target, None)).await;
    assert_eq!(r.status, 503, "the 33rd, after the timeouts");
    assert_eq!(last_decision(&h), "profile_busy", "decision");
    second.notify_waiters();
    for t in held {
        let (raw, _) = t.await.expect("task");
        assert_eq!(
            parse_reply(&raw).expect("reply").status,
            200,
            "the 32 complete"
        );
    }
}

/// E3a.12 with browser origins listed: the 404 for a member whose card names
/// another key and the 404 for a key that is not a member are the same bytes,
/// status, fields (`Vary` and the CORS fields included) and body, for a
/// request with no `Origin`, a listed one and an unlisted one.
#[tokio::test]
async fn e3a_12_the_two_profile_404s_are_identical_with_browser_origins_listed() {
    const FORUM: &str = "https://forum.example";
    let h = Harness::start_with(|o| o, |d| d.browser_origins = Some(vec![FORUM.to_owned()])).await;
    let (pa, pb, pc) = (pk(&h.a), pk(&h.b), pk(&h.c));
    // The member's card names someone else's key.
    h.upstream.set(Behaviour::Respond(card_ok(&card_of(&pb))));
    let with = |target: &str, origin: Option<&str>| {
        let raw = String::from_utf8(get_req(target, None)).expect("utf-8");
        match origin {
            None => raw.into_bytes(),
            Some(origin) => {
                let (line, rest) = raw.split_once("\r\n").expect("request line");
                format!("{line}\r\nOrigin: {origin}\r\n{rest}").into_bytes()
            }
        }
    };
    for origin in [None, Some(FORUM), Some("https://stranger.example")] {
        let member = send_raw(h.addr, &with(&card_path(&pa), origin)).await;
        // An unlisted origin is refused before the route is known, for both.
        let (want_member, want_stranger) = if origin == Some("https://stranger.example") {
            ("origin_refused", "origin_refused")
        } else {
            ("profile_not_owner", "profile_owner_not_member")
        };
        assert_eq!(last_decision(&h), want_member, "origin {origin:?}");
        let stranger = send_raw(h.addr, &with(&card_path(&pc), origin)).await;
        assert_eq!(last_decision(&h), want_stranger, "origin {origin:?}");
        assert_eq!(
            String::from_utf8_lossy(&member),
            String::from_utf8_lossy(&stranger),
            "origin {origin:?}: the two 404s are the same bytes"
        );
        if origin != Some("https://stranger.example") {
            assert!(
                String::from_utf8_lossy(&member).contains("Vary: Origin"),
                "origin {origin:?}: both carry Vary"
            );
        }
    }
}

/// Review R12: the owner is judged against the directory held when the
/// answer is written, not the one held when the request arrived. An owner
/// removed while the exchange is in flight gets the same 404 as a
/// stranger, and the card is not relayed.
#[tokio::test]
async fn r12_owner_removed_during_the_exchange_is_404() {
    let h = harness().await;
    let (pa, pc) = (pk(&h.a), pk(&h.c));
    let reference = send_raw(h.addr, &get_req(&card_path(&pc), None)).await;
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), card_ok(&a_card(&h))));
    let addr = h.addr;
    let raw = get_req(&card_path(&pa), None);
    let read = tokio::spawn(async move { send_raw(addr, &raw).await });
    wait_upstream(&h, 1).await;
    let gone = pa.clone();
    apply(&h, |d| d.members.retain(|(pk, _)| *pk != gone)).await;
    release.notify_one();
    let raw = read.await.expect("task");
    assert_eq!(raw, reference, "the stranger's 404, byte for byte");
    assert_eq!(last_decision(&h), "profile_owner_not_member", "decision");
}

/// Review R12, R13: an expired lease serves nothing from a pod, the
/// profile included. A lease that runs out while the profile exchange is
/// in flight gets 503 `lease_expired`, and the card is not relayed.
#[tokio::test]
async fn r12_lease_running_out_during_the_exchange_is_503() {
    let h = harness().await;
    h.controller.stop().await;
    h.clock.advance(299);
    let release = Arc::new(Notify::new());
    h.upstream
        .set(Behaviour::Hold(Arc::clone(&release), card_ok(&a_card(&h))));
    let addr = h.addr;
    let raw = get_req(&card_path(&pk(&h.a)), None);
    let read = tokio::spawn(async move { send(addr, &raw).await });
    wait_upstream(&h, 1).await;
    h.clock.advance(1);
    release.notify_one();
    let r = read.await.expect("task");
    assert_eq!(r.status, 503, "lease ran out during the exchange");
    assert_eq!(last_decision(&h), "lease_expired", "decision");
}

/// Review R16: a refusal of a `HEAD` request carries the same status and
/// fields as the `GET` refusal, `Content-Length` included, and no body:
/// on the profile route (a stranger's card), for an unsigned neighbour
/// (401), for a malformed path (400) and on a signed route (403).
#[tokio::test]
async fn r16_refusals_of_head_carry_no_body() {
    let h = harness().await;
    let (pa, pb, pc) = (pk(&h.a), pk(&h.b), pk(&h.c));
    apply(&h, |d| set_state(d, &pb, "suspended")).await;
    let auth = |method: &str, target: &str| sign(&h.a, method, target, None, h.now());
    let suspended = format!("/pods/{pb}/x");
    let cases: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        (
            "a stranger's card",
            req("GET", &card_path(&pc)),
            req("HEAD", &card_path(&pc)),
        ),
        (
            "an unsigned neighbour",
            req("GET", &format!("/pods/{pa}/profile/other")),
            req("HEAD", &format!("/pods/{pa}/profile/other")),
        ),
        (
            "a malformed path",
            req("GET", &format!("/pods/{pa}/profile//card.jsonld")),
            req("HEAD", &format!("/pods/{pa}/profile//card.jsonld")),
        ),
        (
            "a suspended owner, signed",
            get_req(&suspended, Some(&auth("GET", &suspended))),
            format!(
                "HEAD {suspended} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nAuthorization: {}\r\n\r\n",
                auth("HEAD", &suspended)
            )
            .into_bytes(),
        ),
    ];
    for (what, get, head) in cases {
        let got = send_raw(h.addr, &get).await;
        let headed = send_raw(h.addr, &head).await;
        let r = parse_reply(&got).expect("reply");
        assert!(r.status >= 400, "{what}: a refusal");
        assert!(!r.body.is_empty(), "{what}: GET has the JSON body");
        assert_eq!(
            headed,
            head_of(&got),
            "{what}: HEAD has the GET refusal's head and no body"
        );
    }
    assert_eq!(h.upstream.count(), 0, "nothing forwarded");
}
