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

use base64::Engine as _;
use serde_json::{json, Value};
use stratum_node_core::{ExpectedRequest, NostrSecretKey, UnixTime};

use stratum_controller::ManualClock;

use crate::common::{captured, init_capture, tenant_a, tenant_b, Node, Start, ORIGIN};
use crate::slots::{approved, installed_on, member_action, slot, slot_node};
use crate::support::{pods_with_work, WorkNode};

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

/// The `reused` clause of PM31 (alpha.24): the attach answer carries the runner's `reused`. The
/// first attach starts the worker (`false`), the next finds it running
/// (`true`), and one after the runner replaced the worker (a drift in its
/// mounts, image or limits) is `false` again and then `true` once more.
#[test]
fn sessions_attach_answers_reused_false_then_true_and_false_again_after_a_replacement() {
    let work = attachable();
    let node = &work.node;
    let reused = |session: &str| {
        let mut answer = send(node, &attach_request(node, &tenant_a(), session));
        assert_eq!(answer.status, 200, "attach: {}", answer.head);
        answer.body_json()["reused"].clone()
    };

    assert_eq!(reused("main"), json!(false), "the first attach starts it");
    assert_eq!(reused("main"), json!(true), "the next finds it running");
    work.runner.replace_workspace_workers();
    assert_eq!(reused("main"), json!(false), "a replaced worker is new");
    assert_eq!(reused("main"), json!(true), "and then reused again");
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

/// Finding 1 of the alpha.22 external review, first start: with no ceiling
/// stored yet, the controller fences every session request signed no later
/// than its start plus the verifier's clock skew (60 s). A request inside the
/// fence is refused with 503 `busy` and a `Retry-After` on both routes; the
/// same member signing afresh one second past the fence is admitted.
#[test]
fn sessions_a_request_signed_inside_the_restart_fence_is_refused_with_retry_after() {
    let work = attachable();
    let node = &work.node;
    let key = tenant_a();
    let fence = crate::common::T0 + 60;

    node.clock.set(fence);
    let mut attach = send(node, &attach_request(node, &key, "main"));
    assert_eq!(attach.status, 503, "attach at the fence: {}", attach.head);
    assert_eq!(error_code(&mut attach), "busy");
    assert!(
        attach
            .head
            .to_ascii_lowercase()
            .contains("retry-after: 1\r\n"),
        "a Retry-After of the one second left: {}",
        attach.head
    );
    let stream = send(node, &stream_request(node, &key, &"ab".repeat(32)));
    assert_eq!(stream.status, 503, "stream at the fence: {}", stream.head);

    node.clock.set(fence + 1);
    let accepted = send(node, &attach_request(node, &key, "main"));
    assert_eq!(accepted.status, 200, "signed afresh: {}", accepted.head);
}

/// Stops `work`'s node, lets `tamper` change the state directory, and starts
/// it again on the same volume with its clock at `at`.
fn restarted_at(work: WorkNode, at: u64, tamper: impl FnOnce(&std::path::Path)) -> WorkNode {
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    node.stop();
    tamper(&volume.state);
    let pods = pods_with_work(&volume, pod.upstream());
    let mut start = Start::new(&volume, &pod);
    start.clock = ManualClock::new(at);
    let node = start.tune(move |options| options.with_pods(pods)).run();
    WorkNode {
        node,
        runner,
        pod,
        volume,
    }
}

/// Finding 1, review round 2: the fence is the highest `created_at` the
/// controller ever accepted, stored before the answer, not the start time. A
/// captured attach and stream pair is refused after a restart even when the
/// host clock restarts well BEHIND where it was, and comes back to the
/// captured request's second.
#[test]
fn sessions_an_accepted_request_is_refused_after_a_restart_even_if_the_clock_stepped_back() {
    let work = attachable();
    let key = tenant_a();
    let signed = crate::common::T0 + 1000;
    work.node.clock.set(signed);
    let attach = attach_request(&work.node, &key, "main");
    let mut accepted = send(&work.node, &attach);
    assert_eq!(accepted.status, 200, "{}", accepted.head);
    let token = accepted.body_json()["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    let stream = stream_request(&work.node, &key, &token);
    let open = send(&work.node, &stream);
    assert_eq!(open.status, 101, "{}", open.head);
    drop(open);

    // The restart finds the clock 300 s behind; it then catches up.
    let work = restarted_at(work, crate::common::T0 - 300, |_| {});
    let node = &work.node;
    node.clock.set(signed);
    let mut replay = send(node, &attach);
    assert_eq!(replay.status, 503, "the captured attach: {}", replay.head);
    assert_eq!(error_code(&mut replay), "busy");
    let replay = send(node, &stream);
    assert_eq!(replay.status, 503, "the captured stream: {}", replay.head);

    // A request signed afresh at the same second is inside the ceiling too;
    // one second later is admitted at once.
    let again = send(node, &attach_request(node, &key, "main"));
    assert_eq!(again.status, 503, "{}", again.head);
    node.clock.set(signed + 1);
    let fresh = send(node, &attach_request(node, &key, "main"));
    assert_eq!(fresh.status, 200, "{}", fresh.head);
}

/// A request newer than the stored ceiling is accepted at once after a
/// restart: there is no blanket wait of a minute.
#[test]
fn sessions_a_request_newer_than_the_stored_ceiling_is_accepted_at_once_after_a_restart() {
    let work = attachable();
    let key = tenant_a();
    work.node.clock.set(crate::common::T0 + 1000);
    let first = send(&work.node, &attach_request(&work.node, &key, "main"));
    assert_eq!(first.status, 200, "{}", first.head);

    let work = restarted_at(work, crate::common::T0 + 5000, |_| {});
    let fresh = send(&work.node, &attach_request(&work.node, &key, "main"));
    assert_eq!(fresh.status, 200, "no wait: {}", fresh.head);
}

/// A ceiling file that is missing, malformed, too open or a symbolic link
/// never means "no fence": the controller fences on its start time for that
/// start and writes the file afresh.
#[test]
fn sessions_an_unusable_ceiling_file_fences_on_the_start_time_and_is_rewritten() {
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    type Tamper = fn(&std::path::Path);
    let cases: [(&str, Tamper); 4] = [
        ("missing", |dir| {
            std::fs::remove_file(dir.join("session-ceiling")).expect("remove");
        }),
        ("malformed", |dir| {
            std::fs::write(dir.join("session-ceiling"), b"not a number").expect("write");
        }),
        ("too open", |dir| {
            std::fs::set_permissions(
                dir.join("session-ceiling"),
                std::fs::Permissions::from_mode(0o644),
            )
            .expect("mode");
        }),
        ("a symbolic link", |dir| {
            let real = dir.join("elsewhere");
            std::fs::rename(dir.join("session-ceiling"), &real).expect("move");
            symlink(&real, dir.join("session-ceiling")).expect("link");
        }),
    ];
    let key = tenant_a();
    let mut work = attachable();
    for (round, (name, tamper)) in cases.into_iter().enumerate() {
        let start = crate::common::T0 + 10_000 * (u64::try_from(round).expect("small") + 1);
        work = restarted_at(work, start, tamper);
        let node = &work.node;
        node.clock.set(start + 60);
        let refused = send(node, &attach_request(node, &key, "main"));
        assert_eq!(refused.status, 503, "{name}: {}", refused.head);
        node.clock.set(start + 61);
        let accepted = send(node, &attach_request(node, &key, "main"));
        assert_eq!(accepted.status, 200, "{name}: {}", accepted.head);
        let path = work.volume.state.join("session-ceiling");
        assert!(
            !std::fs::symlink_metadata(&path)
                .expect("the file exists again")
                .file_type()
                .is_symlink(),
            "{name}: rewritten as a plain file"
        );
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(
            text,
            format!("{}\n", (start + 61).div_ceil(10) * 10),
            "{name}"
        );
    }
}

/// A request is refused, not accepted, when the ceiling cannot be made
/// durable, and is accepted once it can.
#[test]
fn sessions_a_request_is_refused_when_the_ceiling_cannot_be_written() {
    let key = tenant_a();
    let start = crate::common::T0 + 500;
    let work = restarted_at(attachable(), start, |dir| {
        // A directory where the file belongs: the replacement fails even for
        // the superuser.
        std::fs::remove_file(dir.join("session-ceiling")).expect("remove");
        std::fs::create_dir(dir.join("session-ceiling")).expect("block");
    });
    let node = &work.node;
    node.clock.set(start + 61);
    let refused = send(node, &attach_request(node, &key, "main"));
    assert_eq!(refused.status, 500, "{}", refused.head);
    let stream = send(node, &stream_request(node, &key, &"ab".repeat(32)));
    assert_eq!(stream.status, 500, "{}", stream.head);

    std::fs::remove_dir(work.volume.state.join("session-ceiling")).expect("unblock");
    let accepted = send(node, &attach_request(node, &key, "main"));
    assert_eq!(accepted.status, 200, "{}", accepted.head);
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

/// Starts a thread that writes masked WebSocket binary frames to `stream`
/// until the write fails, as a terminal pasting without end would. The
/// controller stops reading once its write to the runner blocks, so the
/// thread blocks too, and ends when the controller drops the connection.
fn type_without_end(stream: &UnixStream) -> std::thread::JoinHandle<()> {
    let mut writer = stream.try_clone().expect("clone the stream");
    std::thread::spawn(move || {
        let frame = stratum_node_core::ws::encode_frame(
            stratum_node_core::ws::Opcode::Binary,
            &[b'x'; 16 * 1024],
            Some([1, 2, 3, 4]),
        );
        while writer.write_all(&frame).is_ok() {}
    })
}

/// Finding 9 (alpha.22 external review): a runner whose PTY takes no input
/// leaves the controller's write to it pending. A suspension cancels that
/// write at once, and the client is closed promptly although the closing EOF
/// can never be delivered (the runner does not read).
#[test]
fn sessions_a_revocation_cancels_a_blocked_write_to_the_runner_and_closes_the_client() {
    let work = attachable();
    let node = &work.node;
    work.runner.stall_pty_input();
    let token = ticket(node, &tenant_a(), "main");
    let mut open = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(open.status, 101, "{}", open.head);
    let typing = type_without_end(&open.stream);
    // Long enough for the socket to the runner to fill and the write to block.
    std::thread::sleep(Duration::from_millis(1500));

    let r = member_action(node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    assert!(
        closes_within(&mut open, Duration::from_secs(6)),
        "the revocation reached the bridge while its write to the runner was blocked"
    );
    typing
        .join()
        .expect("the typing thread ends with the connection");
}

/// Finding 9: with no revocation at all, a runner that takes no input does
/// not hold the stream for ever: the blocked write times out after 10 s and
/// the client is closed.
#[test]
fn sessions_a_runner_that_takes_no_input_ends_the_stream_when_the_write_times_out() {
    let work = attachable();
    let node = &work.node;
    work.runner.stall_pty_input();
    let token = ticket(node, &tenant_a(), "main");
    let mut open = send(node, &stream_request(node, &tenant_a(), &token));
    assert_eq!(open.status, 101, "{}", open.head);
    let typing = type_without_end(&open.stream);
    assert!(
        !closes_within(&mut open, Duration::from_secs(5)),
        "the bridge waits for the runner before its write times out"
    );
    assert!(
        closes_within(&mut open, Duration::from_secs(20)),
        "the blocked write to the runner timed out and the stream ended"
    );
    typing
        .join()
        .expect("the typing thread ends with the connection");
}

// ------------------------------------------------- receipts in the log

/// What `stratumd` has logged in this test binary, from the harness's
/// process-wide capture (the lines come from the node's own threads): the
/// levels `stratumd` writes, INFO and above, without colour codes. The
/// harness captures down to TRACE, with the test clients in the same process.
/// [`init_capture`] must have run before the node started.
fn logged() -> String {
    let raw = String::from_utf8(captured()).expect("utf-8");
    let mut plain = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|&c| c == 'm');
        } else {
            plain.push(c);
        }
    }
    let written: Vec<&str> = plain
        .lines()
        .filter(|line| {
            [" INFO ", " WARN ", " ERROR "]
                .iter()
                .any(|level| line.contains(level))
        })
        .collect();
    written.join("\n")
}

/// The logged lines that hold `message` and name `event`.
fn logged_lines(message: &str, event: &str) -> Vec<String> {
    let field = format!("event={event}");
    logged()
        .lines()
        .filter(|line| line.contains(message) && line.contains(&field))
        .map(str::to_owned)
        .collect()
}

/// Waits for the one logged line that holds `message` and names `event`.
fn logged_line(message: &str, event: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found = logged_lines(message, event);
        if let [line] = found.as_slice() {
            return line.clone();
        }
        assert!(
            found.is_empty() && Instant::now() < deadline,
            "one '{message}' line naming {event}: {found:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

const ISSUED: &str = "issued workspace attach ticket";
const CLOSED: &str = "workspace session stream closed";
const BROWSER_ORIGIN_HEADER: &str = "x-stratum-browser-session-origin";

/// The signed event in the `Authorization` value `request` carries.
fn event_of(request: &Raw) -> Value {
    let text = String::from_utf8_lossy(&request.0);
    let token = text
        .lines()
        .find_map(|line| line.strip_prefix("Authorization: Nostr "))
        .expect("a signed request");
    let json = base64::engine::general_purpose::STANDARD
        .decode(token)
        .expect("base64");
    serde_json::from_slice(&json).expect("event")
}

fn id_of(event: &Value) -> String {
    event["id"].as_str().expect("an ID").to_owned()
}

/// The log holds neither the signature of `event` nor any of its tag values.
/// The `method` tag is left out: the request line logs the method itself.
/// (A session request's content is empty.)
fn assert_holds_no_part_of(text: &str, event: &Value) {
    let sig = event["sig"].as_str().expect("a signature");
    assert!(!text.contains(sig), "no signature in the log");
    for tag in event["tags"].as_array().expect("tags") {
        if tag[0] == "method" {
            continue;
        }
        let value = tag[1].as_str().expect("a value");
        assert!(!text.contains(value), "no {} tag in the log", tag[0]);
    }
}

/// The names of the fields after `message` on a session line. No value on
/// these lines holds a space.
fn fields<'a>(line: &'a str, message: &str) -> Vec<&'a str> {
    let (_, after) = line.split_once(message).expect("the message");
    after
        .split_whitespace()
        .map(|field| field.split_once('=').map_or(field, |(name, _)| name))
        .collect()
}

/// Tenant A's attach as the gate forwards one from a browser on `origin`
/// (`None`: from the CLI): its ticket, event ID and event.
fn attached(node: &Node, origin: Option<&str>) -> (String, String, Value) {
    let request = attach_request(node, &tenant_a(), "main");
    let event = event_of(&request);
    let request = match origin {
        Some(origin) => {
            let text = String::from_utf8(request.0).expect("utf-8");
            Raw(text
                .replacen(
                    "\r\n\r\n",
                    &format!("\r\n{BROWSER_ORIGIN_HEADER}: {origin}\r\n\r\n"),
                    1,
                )
                .into_bytes())
        }
        None => request,
    };
    let mut answer = send(node, &request);
    assert_eq!(answer.status, 200, "attach: {}", answer.head);
    let ticket = answer.body_json()["ticket"]
        .as_str()
        .expect("a ticket")
        .to_owned();
    (ticket, id_of(&event), event)
}

/// The browser's upgrade: the ticket in the subprotocol, no `Authorization`.
fn browser_stream_request(origin: &str, ticket: &str) -> Raw {
    Raw(format!(
        "GET {STREAM} HTTP/1.1\r\nHost: stratum.example\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {WS_KEY}\r\n\
         Sec-WebSocket-Protocol: stratum.attach.v1, stratum.ticket.{ticket}\r\n\
         {BROWSER_ORIGIN_HEADER}: {origin}\r\n\r\n"
    )
    .into_bytes())
}

#[test]
fn sessions_the_browser_stream_lines_name_the_attach_event() {
    init_capture();
    let work = attachable();
    let node = &work.node;
    let member = format!("member=did:nostr:{}", tenant_a().public().to_hex());

    let (token, id, event) = attached(node, Some(ORIGIN));
    let issued = logged_line(ISSUED, &id);
    assert!(issued.contains(&member), "{issued}");
    assert_eq!(
        fields(&issued, ISSUED),
        ["member", "slot", "session", "event"],
        "{issued}"
    );

    let accepted = send(node, &browser_stream_request(ORIGIN, &token));
    assert_eq!(accepted.status, 101, "{}", accepted.head);
    drop(accepted);
    let closed = logged_line(CLOSED, &id);
    assert!(closed.contains(&member), "{closed}");
    assert_eq!(
        fields(&closed, CLOSED),
        ["member", "slot", "session", "event", "reason"],
        "{closed}"
    );

    let text = logged();
    assert!(!text.contains(&token), "no ticket in the log");
    assert_holds_no_part_of(&text, &event);
    assert!(!text.contains("Nostr "), "no Authorization value");
}

/// The CLI signs its upgrade too. The closing line still names the attach,
/// which is the event that chose the session.
#[test]
fn sessions_the_signed_stream_closes_naming_the_attach_event() {
    init_capture();
    let work = attachable();
    let node = &work.node;

    let (token, id, _) = attached(node, None);
    let request = stream_request(node, &tenant_a(), &token);
    let stream_event = event_of(&request);
    let accepted = send(node, &request);
    assert_eq!(accepted.status, 101, "{}", accepted.head);
    drop(accepted);
    logged_line(CLOSED, &id);

    let text = logged();
    assert!(
        !text.contains(&id_of(&stream_event)),
        "the line names the attach, not the upgrade"
    );
    assert_holds_no_part_of(&text, &stream_event);
    assert!(!text.contains(&token), "no ticket in the log");
}

#[test]
fn sessions_a_refused_stream_writes_no_stream_line() {
    init_capture();
    let work = attachable();
    let node = &work.node;

    // An origin the node does not list.
    let (token, id, _) = attached(node, Some(ORIGIN));
    let refused = send(
        node,
        &browser_stream_request("https://other.example", &token),
    );
    assert_eq!(refused.status, 403, "{}", refused.head);
    assert!(logged_lines(CLOSED, &id).is_empty(), "no stream, no line");

    // A used ticket: the one line is the accepted stream's.
    let accepted = send(node, &browser_stream_request(ORIGIN, &token));
    assert_eq!(accepted.status, 101, "{}", accepted.head);
    let again = send(node, &browser_stream_request(ORIGIN, &token));
    assert_eq!(again.status, 401, "{}", again.head);
    drop(accepted);
    logged_line(CLOSED, &id);

    // A ticket the CLI minted, on the browser path.
    let (token, id, _) = attached(node, None);
    let refused = send(node, &browser_stream_request(ORIGIN, &token));
    assert_eq!(refused.status, 403, "{}", refused.head);
    std::thread::sleep(Duration::from_millis(200));
    assert!(logged_lines(CLOSED, &id).is_empty(), "no stream, no line");
}
