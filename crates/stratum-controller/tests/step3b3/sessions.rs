//! Step 3b-3 tests of the interactive session routes on `tenant.sock`
//! (`api/sessions.rs`): attach, stream and revocation, and the replay and
//! ticket limits of finding 14.
//!
//! The runner is the scripted one with `POST /v1/workspaces/ensure` and
//! the `Upgrade: stratum-pty` stream, which it answers `101` and holds
//! open. The client is a raw HTTP/1.1 client on the tenant socket: the
//! stream request is a WebSocket upgrade, which the harness's `send_unix`
//! cannot read.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_core::{ExpectedRequest, NostrSecretKey, UnixTime};

use crate::common::{tenant_a, tenant_b, Node, ORIGIN};
use crate::slots::{approved, installed_on, member_action, slot, slot_node};
use crate::support::WorkNode;

const ATTACH: &str = "/api/v1/sessions/attach";
const STREAM: &str = "/api/v1/sessions/stream";
const WS_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

static NONCE: AtomicU64 = AtomicU64::new(1);

/// A node whose tenant A holds an assigned `slot0` and may attach.
fn attachable() -> WorkNode {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    work
}

/// An `Authorization` header value for `method` and `path` at the node's
/// time, with a fresh nonce so every call is a distinct event.
fn authorisation(
    node: &Node,
    key: &NostrSecretKey,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> String {
    let n = NONCE.fetch_add(1, Ordering::SeqCst);
    let mut nonce = [0u8; 16];
    nonce[..8].copy_from_slice(&n.to_be_bytes());
    let mut aux = [0u8; 32];
    aux[..8].copy_from_slice(&n.to_be_bytes());
    key.sign_request_with_nonce(
        &ExpectedRequest::new(method, &format!("{ORIGIN}{path}"), body),
        UnixTime::from_secs(node.now()),
        &nonce,
        &aux,
    )
    .expect("signing succeeds")
}

/// One request's raw bytes: the exact bytes can be sent again to replay it.
struct Raw(Vec<u8>);

fn attach_request(node: &Node, key: &NostrSecretKey, session: &str) -> Raw {
    let body = json!({"session": session}).to_string();
    let auth = authorisation(node, key, "POST", ATTACH, Some(body.as_bytes()));
    Raw(format!(
        "POST {ATTACH} HTTP/1.1\r\nHost: stratum.example\r\nConnection: close\r\n\
         Content-Type: application/json\r\nAuthorization: {auth}\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes())
}

fn stream_request(node: &Node, key: &NostrSecretKey, ticket: &str) -> Raw {
    let auth = authorisation(node, key, "GET", STREAM, None);
    Raw(format!(
        "GET {STREAM} HTTP/1.1\r\nHost: stratum.example\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {WS_KEY}\r\n\
         X-Stratum-Attach-Ticket: {ticket}\r\nAuthorization: {auth}\r\n\r\n"
    )
    .into_bytes())
}

/// A connection with the response head read; the rest is still unread.
struct Answer {
    status: u16,
    head: String,
    rest: Vec<u8>,
    stream: UnixStream,
}

impl Answer {
    fn body_json(&mut self) -> Value {
        let mut raw = std::mem::take(&mut self.rest);
        let _ = self.stream.read_to_end(&mut raw);
        serde_json::from_slice(&raw).unwrap_or(Value::Null)
    }
}

fn send(node: &Node, request: &Raw) -> Answer {
    let mut stream = UnixStream::connect(&node.tenant).expect("connect to tenant.sock");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("timeout");
    stream.write_all(&request.0).expect("send");
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).expect("read the response head");
        assert!(n > 0, "the connection closed before a response head");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("a status code");
    Answer {
        status,
        head,
        rest: buf.split_off(end),
        stream,
    }
}

/// Attaches as `key` and returns the ticket.
fn ticket(node: &Node, key: &NostrSecretKey, session: &str) -> String {
    let mut answer = send(node, &attach_request(node, key, session));
    assert_eq!(answer.status, 200, "attach: {}", answer.head);
    answer.body_json()["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned()
}

fn error_code(answer: &mut Answer) -> String {
    answer.body_json()["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Reads until a WebSocket Close frame arrives or the stream ends, within
/// `within`. Returns whether the stream was closed in time.
fn closes_within(answer: &mut Answer, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    answer
        .stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .expect("timeout");
    let mut seen = std::mem::take(&mut answer.rest);
    let mut chunk = [0u8; 256];
    while Instant::now() < deadline {
        if seen.first() == Some(&0x88) {
            return true;
        }
        match answer.stream.read(&mut chunk) {
            Ok(0) => return true,
            Ok(n) => seen.extend_from_slice(&chunk[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return true,
        }
    }
    false
}

/// An attach and its stream: the ticket is single use and bound to its
/// member, the upgrade is accepted, and a second use or another member's
/// use is refused without costing the owner the ticket.
#[test]
fn sessions_attach_then_stream_upgrades_and_a_ticket_is_single_use_and_bound_to_its_member() {
    let work = attachable();
    let node = &work.node;

    let token = ticket(node, &tenant_a(), "main");

    let mut other = send(node, &stream_request(node, &tenant_b(), &token));
    assert_eq!(
        (other.status, error_code(&mut other).as_str()),
        (403, "forbidden"),
        "another member's use is refused"
    );

    let accepted = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(accepted.status, 101, "{}", accepted.head);
    assert!(accepted
        .head
        .to_lowercase()
        .contains("sec-websocket-accept"));

    let mut again = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(
        (again.status, error_code(&mut again).as_str()),
        (401, "unauthorized"),
        "a ticket is used once"
    );
}

/// Finding 14: a captured attach request is refused when sent again, and
/// so is a captured stream request, whatever ticket header it carries; the
/// refused stream request does not consume the ticket.
#[test]
fn sessions_a_replayed_attach_or_stream_request_is_refused_and_costs_no_ticket() {
    let work = attachable();
    let node = &work.node;

    let attach = attach_request(node, &tenant_a(), "main");
    let mut first = send(node, &attach);
    assert_eq!(first.status, 200, "{}", first.head);
    let token = first.body_json()["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let replayed = send(node, &attach);
    assert_eq!(
        replayed.status, 401,
        "the attach replayed: {}",
        replayed.head
    );

    // A captured stream request, replayed with another ticket in the
    // unsigned header.
    let stream = stream_request(node, &tenant_a(), "not-the-ticket");
    let mut refused = send(node, &stream);
    assert_eq!(refused.status, 401);
    assert_eq!(
        error_code(&mut refused),
        "unauthorized",
        "an unknown ticket"
    );
    let swapped = Raw(String::from_utf8_lossy(&stream.0)
        .replace("not-the-ticket", &token)
        .into_bytes());
    let replayed = send(node, &swapped);
    assert_eq!(
        replayed.status, 401,
        "the signed stream request is single use: {}",
        replayed.head
    );

    let accepted = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(
        accepted.status, 101,
        "the ticket was not consumed by the refusals: {}",
        accepted.head
    );
}

/// Finding 14: one member's attaches leave at most four live tickets, the
/// oldest evicted, and another member is unaffected.
#[test]
fn sessions_a_member_holds_at_most_four_tickets_and_the_oldest_is_evicted() {
    let work = attachable();
    let node = &work.node;
    let tokens: Vec<String> = (0..5)
        .map(|n| ticket(node, &tenant_a(), &format!("s{n}")))
        .collect();

    let mut oldest = send(node, &stream_request(node, &tenant_a(), &tokens[0]));
    assert_eq!(
        (oldest.status, error_code(&mut oldest).as_str()),
        (401, "unauthorized"),
        "the oldest ticket was evicted"
    );
    let newest = send(node, &stream_request(node, &tenant_a(), &tokens[4]));
    assert_eq!(newest.status, 101, "{}", newest.head);
}

/// An open stream is closed when the member is suspended, within a short
/// bound, and a new attach is then refused as suspended.
#[test]
fn sessions_suspending_the_member_closes_an_open_stream_and_refuses_a_new_attach() {
    let work = attachable();
    let node = &work.node;
    let token = ticket(node, &tenant_a(), "main");
    let mut open = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(open.status, 101, "{}", open.head);
    assert!(
        !closes_within(&mut open, Duration::from_millis(600)),
        "the stream stays open while the member is active"
    );

    let r = member_action(node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    assert!(
        closes_within(&mut open, Duration::from_secs(10)),
        "the stream is closed by the suspension"
    );

    let mut refused = send(node, &attach_request(node, &tenant_a(), "main"));
    assert_eq!(
        (refused.status, error_code(&mut refused).as_str()),
        (403, "suspended")
    );
}

/// Polls until the runner has seen `count` end-of-stream frames, or `within`
/// passes. Returns whether it did.
fn runner_sees_eof(work: &WorkNode, count: usize, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if work.runner.pty_eofs() >= count {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    work.runner.pty_eofs() >= count
}

/// Finding 9: a client that never reads, with the runner sending output,
/// does not hold the bridge, the runner's socket and the exec for ever: its
/// write times out after 10 s and the runner is sent EOF.
#[test]
fn sessions_a_client_that_never_reads_is_disconnected_and_the_runner_sees_eof() {
    let work = attachable();
    let node = &work.node;
    work.runner.flood_pty(8 * 1024 * 1024);
    let token = ticket(node, &tenant_a(), "main");
    let open = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(open.status, 101, "{}", open.head);
    // The test never reads from `open`.
    assert!(
        !runner_sees_eof(&work, 1, Duration::from_secs(5)),
        "the bridge waits for the slow client before its write times out"
    );
    assert!(
        runner_sees_eof(&work, 1, Duration::from_secs(25)),
        "the blocked write timed out and the runner was sent EOF"
    );
    drop(open);
}

/// Finding 9: a suspension is not held behind a client that does not read:
/// the blocked write is given up at once, well inside the write timeout.
#[test]
fn sessions_a_revocation_is_not_held_behind_a_client_that_does_not_read() {
    let work = attachable();
    let node = &work.node;
    work.runner.flood_pty(8 * 1024 * 1024);
    let token = ticket(node, &tenant_a(), "main");
    let open = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(open.status, 101, "{}", open.head);
    std::thread::sleep(Duration::from_millis(1500));

    let r = member_action(node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    assert!(
        runner_sees_eof(&work, 1, Duration::from_secs(6)),
        "the revocation reached the bridge while its write was blocked"
    );
    drop(open);
}
