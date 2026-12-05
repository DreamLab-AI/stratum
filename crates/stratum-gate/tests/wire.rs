//! The reuse surface `stratum_gate::wire` seen from outside the crate, as
//! the pod proxy sees it (build plan Q2). Every item used here comes from
//! `stratum_gate::wire` alone: if one stops being public, or stops doing
//! the gate's job, this target fails.

use std::time::Duration;

use stratum_gate::wire::{
    exchange, parse_request_head, read_limited, relay, Clock as _, Conn, ConnectionEnd,
    GrammarError, HeadError, ManualClock, Outgoing, PodPath, Target, TokenBucket,
    DEFAULT_APP_KEYS_BURST, DEFAULT_APP_KEYS_RATE, DEFAULT_PRINCIPAL_BURST, DEFAULT_PRINCIPAL_RATE,
    MAX_HEAD_BYTES,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};
use tokio::time::Instant;

const STALL: Duration = Duration::from_secs(5);

fn soon() -> Instant {
    Instant::now() + STALL
}

/// A request on a Unix socket pair (the lease socket's transport) is read
/// with the gate's head limit, parsed by the gate's grammar, its body read
/// under a stall bound and a whole-body deadline, and answered.
#[tokio::test]
async fn q2_wire_reads_parses_and_answers_a_request_on_a_unix_socket() {
    let (mut job, proxy) = UnixStream::pair().expect("socket pair");
    let owner = "a".repeat(64);
    let request = format!(
        "PUT /pods/{owner}/reports/r.json HTTP/1.1\r\nHost: node\r\n\
         Authorization: Bearer {}\r\nContent-Type: application/json\r\n\
         Content-Length: 2\r\n\r\n{{}}",
        "0".repeat(64)
    );
    job.write_all(request.as_bytes()).await.expect("write");

    let mut conn = Conn::new(proxy);
    let raw = conn
        .read_head(MAX_HEAD_BYTES, soon())
        .await
        .expect("head arrives");
    let head = parse_request_head(&raw).expect("grammar accepts it");
    assert_eq!(head.method, "PUT", "method");
    assert_eq!(head.path(), format!("/pods/{owner}/reports/r.json"), "path");
    assert_eq!(head.query(), None, "no query");
    assert_eq!(head.get("content-type"), Some("application/json"), "field");
    assert_eq!(head.content_length, Some(2), "length");
    assert!(!head.close, "keep-alive by default");

    let path = PodPath::parse(head.path()).expect("a pod path");
    assert!(!path.is_acl(), "not an ACL");
    assert!(
        PodPath::parse(&format!("/pods/{owner}/reports/.acl"))
            .expect("pod path")
            .is_acl(),
        "the ACL test is reachable"
    );

    let n = usize::try_from(head.content_length.expect("length")).expect("fits");
    let body = conn
        .read_body_within(n, STALL, STALL)
        .await
        .expect("body arrives");
    assert_eq!(body, b"{}", "body");

    conn.write_all_within(
        b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
        STALL,
    )
    .await
    .expect("answer written");
    conn.shutdown(Duration::from_millis(200)).await;
    let mut answer = Vec::new();
    job.read_to_end(&mut answer).await.expect("read answer");
    assert!(answer.starts_with(b"HTTP/1.1 204 "), "answered");
}

/// The grammar refuses what the gate refuses, with the same reasons, both
/// in the parser and while the head is still being read.
#[tokio::test]
async fn q2_wire_refuses_a_head_that_breaks_the_grammar() {
    let cases: [(&[u8], GrammarError); 7] = [
        (
            b"GET http://node/x HTTP/1.1\r\nHost: n",
            GrammarError::TargetForm,
        ),
        (b"GET /x HTTP/1.0\r\nHost: n", GrammarError::Version),
        (
            b"GET /x HTTP/1.1\r\nHost: n\r\nHost: m",
            GrammarError::Duplicate,
        ),
        (
            b"PUT /x HTTP/1.1\r\nHost: n\r\nTransfer-Encoding: chunked",
            GrammarError::TransferEncoding,
        ),
        (
            b"PUT /x HTTP/1.1\r\nHost: n",
            GrammarError::PutWithoutLength,
        ),
        (
            b"GET /x HTTP/1.1\r\nHost: n\r\nContent-Length: 1",
            GrammarError::UnexpectedBody,
        ),
        (
            b"GET /x HTTP/1.1\r\nHost: n\r\n folded",
            GrammarError::Folded,
        ),
    ];
    for (raw, expected) in cases {
        assert_eq!(
            parse_request_head(raw).expect_err("refused"),
            expected,
            "{}",
            String::from_utf8_lossy(raw)
        );
    }

    // A bare line feed is refused as soon as it is read.
    let (mut job, proxy) = UnixStream::pair().expect("socket pair");
    job.write_all(b"GET /x HTTP/1.1\nHost: n\r\n\r\n")
        .await
        .expect("write");
    let mut conn = Conn::new(proxy);
    let refused = conn.read_head(MAX_HEAD_BYTES, soon()).await;
    assert!(
        matches!(refused, Err(HeadError::Grammar(GrammarError::BareLineFeed))),
        "{refused:?}"
    );

    // A head over the limit is refused without waiting for its end.
    let (mut job, proxy) = UnixStream::pair().expect("socket pair");
    let mut long = b"GET /x HTTP/1.1\r\nHost: n\r\nX: ".to_vec();
    long.resize(MAX_HEAD_BYTES + 64, b'a');
    job.write_all(&long).await.expect("write");
    let mut conn = Conn::new(proxy);
    let refused = conn.read_head(MAX_HEAD_BYTES, soon()).await;
    assert!(
        matches!(refused, Err(HeadError::Grammar(GrammarError::HeadTooLarge))),
        "{refused:?}"
    );
}

/// A body that stops arriving ends at the stall bound; one that trickles
/// ends at the whole-body deadline. Both are `TimedOut` (the gate's 408).
#[tokio::test]
async fn q2_wire_body_read_ends_at_its_stall_bound_and_deadline() {
    let (mut job, proxy) = UnixStream::pair().expect("socket pair");
    job.write_all(b"ab").await.expect("write");
    let mut conn = Conn::new(proxy);
    let err = conn
        .read_body_within(10, Duration::from_millis(100), STALL)
        .await
        .expect_err("stalls");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "stall: {err}");

    let (mut job, proxy) = UnixStream::pair().expect("socket pair");
    let trickle = tokio::spawn(async move {
        for _ in 0..40 {
            if job.write_all(b"x").await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let mut conn = Conn::new(proxy);
    let started = Instant::now();
    let err = conn
        .read_body_within(1000, Duration::from_millis(500), Duration::from_millis(200))
        .await
        .expect_err("misses its deadline");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "deadline: {err}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "ended at the deadline, not at the stall bound"
    );
    trickle.abort();
}

/// The proxy's two buckets (each application key, all application keys),
/// driven by a manual clock and taken all or nothing: a refusal takes no
/// token from either, and one second refills each by its rate.
#[test]
fn q2_wire_token_buckets_run_on_a_manual_clock() {
    let clock = ManualClock::new(1_000);
    let mut per_key = TokenBucket::new(
        DEFAULT_PRINCIPAL_RATE,
        DEFAULT_PRINCIPAL_BURST,
        clock.monotonic(),
    );
    let mut all_keys = TokenBucket::new(
        DEFAULT_APP_KEYS_RATE,
        DEFAULT_APP_KEYS_BURST,
        clock.monotonic(),
    );
    let mut take_both = |now: Duration| -> Result<(), u64> {
        let wait = per_key.wait_secs(now).max(all_keys.wait_secs(now));
        if wait > 0 {
            return Err(wait);
        }
        per_key.try_take(now).expect("checked");
        all_keys.try_take(now).expect("checked");
        Ok(())
    };

    let admitted = (0..50)
        .filter(|_| take_both(clock.monotonic()).is_ok())
        .count();
    assert_eq!(admitted, 20, "the burst of 20, then refused");
    assert_eq!(take_both(clock.monotonic()), Err(1), "Retry-After: 1");

    clock.advance(1);
    let admitted = (0..50)
        .filter(|_| take_both(clock.monotonic()).is_ok())
        .count();
    assert_eq!(admitted, 10, "one second returns 10 to the key's bucket");

    // A bucket read with an earlier time adds nothing.
    let mut bucket = TokenBucket::new(1, 1, Duration::from_secs(10));
    assert!(bucket.try_take(Duration::from_secs(10)).is_ok(), "full");
    assert_eq!(bucket.wait_secs(Duration::from_secs(5)), 1, "no refill");
}

/// One exchange with an upstream over TCP: the answer's head is filtered to
/// the fields a relay passes, framing is generated, and the dropped fields
/// never reach the caller even when not filtered first. A Unix target
/// connects the same way.
#[tokio::test]
async fn q2_wire_exchange_and_relay_pass_only_what_is_kept() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = upstream.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut stream, _) = upstream.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let mut seen = Vec::new();
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).await.expect("read");
                assert!(n > 0, "request head arrives");
                seen.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&seen).into_owned();
            assert!(
                text.starts_with("GET /pods/x/a.txt HTTP/1.1\r\nHost: node.example\r\n"),
                "request line and Host first: {text}"
            );
            assert!(text.contains("\r\nConnection: close\r\n"), "{text}");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nETag: \"1\"\r\n\
                      Set-Cookie: s=1\r\nX-Other: y\r\nContent-Length: 2\r\n\r\nhi",
                )
                .await
                .expect("answer");
        }
    });
    let request = Outgoing {
        method: "GET".to_owned(),
        target: "/pods/x/a.txt".to_owned(),
        headers: Vec::new(),
        host: "node.example".to_owned(),
        body: Vec::new(),
    };
    let target = Target::Tcp(addr.to_string());

    // Filtered to the proxy's list.
    let mut answer = exchange(&target, &request, STALL).await.expect("exchange");
    assert_eq!(answer.head.status, 200, "status");
    answer.head.headers.retain(|(name, _)| {
        ["content-type", "content-length", "etag", "retry-after"]
            .iter()
            .any(|keep| name.eq_ignore_ascii_case(keep))
    });
    let (caller, mut job) = UnixStream::pair().expect("socket pair");
    let mut caller = Conn::new(caller);
    relay(answer, &mut caller, ConnectionEnd::Close, STALL, STALL)
        .await
        .expect("relayed");
    drop(caller);
    let mut out = Vec::new();
    job.read_to_end(&mut out).await.expect("read");
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(out.starts_with("HTTP/1.1 200 OK\r\n"), "{out}");
    assert!(out.contains("\r\nContent-Type: text/plain\r\n"), "{out}");
    assert!(out.contains("\r\nETag: \"1\"\r\n"), "{out}");
    assert!(out.contains("\r\nContent-Length: 2\r\n"), "{out}");
    assert!(!out.contains("X-Other"), "filtered out: {out}");
    assert!(!out.contains("Set-Cookie"), "dropped: {out}");
    assert!(out.ends_with("\r\n\r\nhi"), "body: {out}");

    // Unfiltered: the gate's own rule passes X-Other and still drops
    // Set-Cookie.
    let answer = exchange(&target, &request, STALL).await.expect("exchange");
    let (caller, mut job) = UnixStream::pair().expect("socket pair");
    let mut caller = Conn::new(caller);
    relay(answer, &mut caller, ConnectionEnd::KeepAlive, STALL, STALL)
        .await
        .expect("relayed");
    drop(caller);
    let mut out = Vec::new();
    job.read_to_end(&mut out).await.expect("read");
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(out.contains("\r\nX-Other: y\r\n"), "passed: {out}");
    assert!(!out.contains("Set-Cookie"), "dropped: {out}");
    assert!(!out.contains("Connection: close"), "kept alive: {out}");

    // The body read into memory instead of relayed.
    let answer = exchange(&target, &request, STALL).await.expect("exchange");
    assert!(
        answer
            .head
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-other")),
        "upstream fields are visible before relaying"
    );
    let body = read_limited(answer, 16, STALL).await.expect("read");
    assert_eq!(body.as_deref(), Some(&b"hi"[..]), "body in memory");
    server.await.expect("server");

    // A Unix socket target: a missing socket is a connection failure.
    let missing = Target::Unix(std::env::temp_dir().join("stratum-wire-no-such.sock"));
    assert!(
        exchange(&missing, &request, STALL).await.is_err(),
        "no socket, no exchange"
    );
}
