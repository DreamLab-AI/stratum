//! The SDK against the pod proxy's answers as the proxy writes them: its
//! own refusals (`stratum-pod-proxy`'s `respond.rs`, byte for byte), sent
//! straight after the request head and before any body is read, and a pod
//! server's answer relayed with the gate's re-framing (`Content-Length`
//! when known, `Transfer-Encoding: chunked` otherwise, `Connection: close`
//! always).

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use stratum_node_sdk::client::{JobError, LeaseClient};
use stratum_node_sdk::clock::ManualClock;
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::http::{Method, Request};

const OWNER: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const SECRET: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";
const T0: u64 = 1_800_000_000;

/// What the fake proxy does with one connection, after reading the head.
#[derive(Debug, Clone)]
enum Act {
    /// Answer at once without reading any body, then close: how the proxy
    /// refuses on the head (401, 403, 413, 429, 503 `busy`, …).
    RefuseOnHead(Vec<u8>),
    /// Read the declared body, then answer and close.
    AfterBody(Vec<u8>),
}

/// The proxy's own refusal, as `Refusal::encode` writes it.
fn refusal(status: u16, reason: &str, code: &str, message: &str, retry: Option<u64>) -> Vec<u8> {
    let body = format!(r#"{{"error":{{"code":"{code}","message":"{message}"}}}}"#);
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(secs) = retry {
        let _ = write!(out, "Retry-After: {secs}\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out.push_str(&body);
    out.into_bytes()
}

/// A relayed answer with an unknown upstream length, as the gate's `relay`
/// re-frames it: allow-listed fields, then chunked framing, then
/// `Connection: close`, each upstream piece one chunk.
fn chunked(status: u16, reason: &str, headers: &[(&str, &str)], pieces: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(b"Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    for piece in pieces {
        out.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

struct FakeProxy {
    path: PathBuf,
    heads: Arc<Mutex<Vec<String>>>,
    thread: Option<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl FakeProxy {
    /// Serves one connection per act, in order, then stops.
    fn start(acts: Vec<Act>) -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("pod.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let heads = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heads);
        let thread = std::thread::spawn(move || {
            for act in acts {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut byte = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => buf.push(byte[0]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                log.lock().expect("log").push(head);
                match act {
                    Act::RefuseOnHead(answer) => {
                        let _ = stream.write_all(&answer);
                        // Dropped with the body unread, as after the
                        // proxy's bounded linger.
                    }
                    Act::AfterBody(answer) => {
                        let mut body = vec![0u8; length];
                        let _ = stream.read_exact(&mut body);
                        let _ = stream.write_all(&answer);
                    }
                }
            }
        });
        Self {
            path,
            heads,
            thread: Some(thread),
            _dir: dir,
        }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().expect("log").clone()
    }
}

impl Drop for FakeProxy {
    fn drop(&mut self) {
        // The thread ends after its last act; a test that sent fewer
        // requests leaves it parked in `accept`, so do not join then.
        if let Some(thread) = self.thread.take() {
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

fn client(proxy: &FakeProxy, clock: &ManualClock) -> LeaseClient {
    let env = JobEnvironment::from_lookup(|name| match name {
        "STRATUM_LEASE_SECRET" => Some(SECRET.to_owned()),
        "STRATUM_LEASE_DEADLINE" => Some((T0 + 3600).to_string()),
        "STRATUM_POD" => Some(format!("/pods/{OWNER}/")),
        "STRATUM_INSTALLATION" => Some("0b".repeat(16)),
        "STRATUM_PERIOD" => Some("4".to_owned()),
        _ => None,
    })
    .expect("environment");
    LeaseClient::new(&proxy.path, env)
        .with_clock(clock.clone())
        .with_timeout(Duration::from_secs(10))
}

/// A `PUT` far larger than the proxy's 1 MiB linger and the socket buffers.
fn big_put() -> Request {
    Request::new(Method::Put, &format!("/pods/{OWNER}/reports/big.bin"))
        .expect("request")
        .body_with_type("application/octet-stream", vec![b'x'; 8 * 1024 * 1024])
}

fn get() -> Request {
    Request::new(Method::Get, &format!("/pods/{OWNER}/reports/r.json")).expect("request")
}

#[test]
fn e3b_19_a_413_sent_before_a_large_body_reaches_the_caller_unretried() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let answer = refusal(
        413,
        "Payload Too Large",
        "payload_too_large",
        "the request body is too large",
        None,
    );
    let proxy = FakeProxy::start(vec![
        Act::RefuseOnHead(answer.clone()),
        Act::RefuseOnHead(answer),
    ]);
    let got = client(&proxy, &clock).send(&big_put()).expect("an answer");
    assert_eq!(got.status(), 413);
    assert_eq!(got.error_code().as_deref(), Some("payload_too_large"));
    assert_eq!(proxy.heads().len(), 1, "no retry");
    assert_eq!(clock.sleeps(), Vec::<Duration>::new());
}

#[test]
fn e3b_19_a_401_or_403_sent_before_a_large_body_ends_the_job() {
    for (answer, code) in [
        (
            refusal(
                401,
                "Unauthorized",
                "unauthorized",
                "a valid lease secret is required",
                None,
            ),
            "unauthorized",
        ),
        (
            refusal(
                403,
                "Forbidden",
                "lease_revoked",
                "the lease is not current",
                None,
            ),
            "lease_revoked",
        ),
        (
            refusal(
                403,
                "Forbidden",
                "outside_grant",
                "the path is outside the grant",
                None,
            ),
            "outside_grant",
        ),
    ] {
        let clock = ManualClock::at(Duration::from_secs(T0));
        let proxy = FakeProxy::start(vec![
            Act::RefuseOnHead(answer.clone()),
            Act::RefuseOnHead(answer),
        ]);
        match client(&proxy, &clock).send(&big_put()) {
            Err(JobError::Refused { status, code: got }) => {
                assert_eq!(got.as_deref(), Some(code));
                assert!(status == 401 || status == 403);
            }
            other => panic!("{code}: {other:?}"),
        }
        assert_eq!(proxy.heads().len(), 1, "{code}: no retry");
    }
}

#[test]
fn e3b_19_busy_sent_before_a_large_body_is_retried_after_the_table() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let proxy = FakeProxy::start(vec![
        Act::RefuseOnHead(refusal(
            503,
            "Service Unavailable",
            "busy",
            "the proxy is at its limits",
            Some(1),
        )),
        Act::AfterBody(
            b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ),
    ]);
    let got = client(&proxy, &clock).send(&big_put()).expect("an answer");
    assert_eq!(got.status(), 201);
    assert_eq!(
        clock.sleeps(),
        vec![Duration::from_secs(2)],
        "max(2, Retry-After 1)"
    );
    assert_eq!(proxy.heads().len(), 2);
}

#[test]
fn e3b_19_a_chunked_relay_is_decoded() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let proxy = FakeProxy::start(vec![Act::AfterBody(chunked(
        200,
        "OK",
        &[("content-type", "application/json"), ("etag", "\"e1\"")],
        &[b"{\"a\":", b"1}"],
    ))]);
    let got = client(&proxy, &clock).send(&get()).expect("an answer");
    assert_eq!(got.status(), 200);
    assert_eq!(got.body(), b"{\"a\":1}");
    assert_eq!(got.header("etag"), Some("\"e1\""));
}

#[test]
fn e3b_19_an_empty_chunked_403_from_the_pod_server_is_not_granted() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let proxy = FakeProxy::start(vec![
        Act::AfterBody(chunked(403, "Forbidden", &[], &[])),
        Act::AfterBody(chunked(403, "Forbidden", &[], &[])),
    ]);
    assert!(matches!(
        client(&proxy, &clock).send(&get()),
        Err(JobError::NotGranted)
    ));
    assert_eq!(proxy.heads().len(), 1, "no retry");
}

#[test]
fn e3b_19_the_proxys_retryable_refusals_and_their_retry_after() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let unavailable = "Service Unavailable";
    let proxy = FakeProxy::start(vec![
        Act::RefuseOnHead(refusal(503, unavailable, "lease_expired", "m", Some(2))),
        Act::RefuseOnHead(refusal(503, unavailable, "lease_starting", "m", Some(2))),
        Act::RefuseOnHead(refusal(503, unavailable, "pod_auth_refused", "m", Some(5))),
        Act::RefuseOnHead(refusal(502, "Bad Gateway", "bad_gateway", "m", None)),
        Act::RefuseOnHead(refusal(
            504,
            "Gateway Timeout",
            "gateway_timeout",
            "m",
            None,
        )),
        Act::RefuseOnHead(refusal(
            429,
            "Too Many Requests",
            "rate_limited",
            "m",
            Some(45),
        )),
        Act::AfterBody(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ),
    ]);
    let got = client(&proxy, &clock).send(&get()).expect("an answer");
    assert_eq!(got.body(), b"ok");
    let secs: Vec<u64> = clock.sleeps().iter().map(Duration::as_secs).collect();
    assert_eq!(secs, vec![2, 4, 8, 16, 30, 45]);
    let heads = proxy.heads();
    assert_eq!(heads.len(), 7, "one request per connection");
    for head in &heads {
        assert!(
            head.contains(&format!("\r\nAuthorization: Bearer {SECRET}\r\n")),
            "the secret as the proxy reads it"
        );
        assert!(head.contains("\r\nConnection: close\r\n"));
    }
}

#[test]
fn e3b_19_a_refusal_to_head_states_a_length_but_has_no_body() {
    let clock = ManualClock::at(Duration::from_secs(T0));
    let mut starting = refusal(503, "Service Unavailable", "lease_starting", "m", Some(2));
    let at = starting
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head end");
    starting.truncate(at + 4);
    let mut revoked = refusal(403, "Forbidden", "lease_revoked", "m", None);
    let at = revoked
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head end");
    revoked.truncate(at + 4);
    let proxy = FakeProxy::start(vec![
        Act::RefuseOnHead(starting),
        Act::RefuseOnHead(revoked),
    ]);
    let head = Request::new(Method::Head, &format!("/pods/{OWNER}/reports/r.json")).expect("r");
    assert!(matches!(
        client(&proxy, &clock).send(&head),
        Err(JobError::Refused { status: 403, .. })
    ));
    assert_eq!(clock.sleeps(), vec![Duration::from_secs(2)]);
}
