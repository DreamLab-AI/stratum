//! Round 3 review A1: reading a request before authentication is bounded in
//! time (a head deadline and a body deadline) and in concurrency (at most
//! `MAX_CONNECTIONS` connections served at once).

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use stratum_controller::{ManualClock, ServeOptions, MAX_CONNECTIONS};

use crate::common::{loopback0, Req, Server, Volume, T0};

/// The shortened deadlines these tests run with.
const HEAD: Duration = Duration::from_millis(600);
const BODY: Duration = Duration::from_millis(600);

/// How long the test client waits before declaring the server stuck; well
/// beyond the shortened deadlines.
const CLIENT_PATIENCE: Duration = Duration::from_secs(8);

fn server_with_short_deadlines(volume: &Volume) -> Server {
    Server::try_start_with(
        ServeOptions::new(&volume.state, volume.signer_admin())
            .with_listen(loopback0())
            .with_read_timeouts(HEAD, BODY),
        &ManualClock::new(T0),
    )
    .unwrap_or_else(|err| panic!("server start: {err:?}"))
}

fn connect(server: &Server) -> TcpStream {
    let stream = TcpStream::connect(server.addr).expect("connect");
    stream
        .set_read_timeout(Some(CLIENT_PATIENCE))
        .expect("read timeout");
    stream
}

/// Reads until the server closes the connection or the client's patience
/// runs out; returns what was read and whether the server closed.
fn read_until_closed(stream: &mut TcpStream) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return (out, true),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return (out, false)
            }
            // A reset is the server closing too.
            Err(_) => return (out, true),
        }
    }
}

/// A1: a connection that never finishes its request head is closed at the
/// head deadline. Before the fix hyper had no timer, so it waited forever.
#[test]
fn a1_incomplete_request_head_is_cut_off() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let mut stream = connect(&server);
    let started = Instant::now();
    stream
        .write_all(format!("GET /healthz HTTP/1.1\r\nHost: {}\r\n", server.addr).as_bytes())
        .expect("partial head");
    let (_, closed) = read_until_closed(&mut stream);
    let elapsed = started.elapsed();
    assert!(
        closed,
        "server closed the connection (waited {elapsed:?} of {CLIENT_PATIENCE:?})"
    );
    assert!(
        elapsed >= HEAD.saturating_sub(Duration::from_millis(100)),
        "not before the deadline: {elapsed:?}"
    );
}

/// A1: an idle connection that never sends a byte is closed too.
#[test]
fn a1_silent_connection_is_cut_off() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let mut stream = connect(&server);
    let (_, closed) = read_until_closed(&mut stream);
    assert!(closed, "silent connection closed at the head deadline");
}

/// A1: a body that stops arriving is answered 408 `request_timeout` at the
/// body deadline. Before the fix the read had no deadline.
#[test]
fn a1_incomplete_body_gets_request_timeout() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let mut stream = connect(&server);
    let head = format!(
        "POST /api/v1/config/preview HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
         Content-Length: 100\r\nConnection: close\r\n\r\n{{\"base_revision\"",
        server.addr
    );
    let started = Instant::now();
    stream.write_all(head.as_bytes()).expect("partial request");
    let (raw, closed) = read_until_closed(&mut stream);
    let elapsed = started.elapsed();
    let text = String::from_utf8_lossy(&raw);
    assert!(
        closed && text.starts_with("HTTP/1.1 408"),
        "408 within the client's patience ({elapsed:?}): {text}"
    );
    assert!(
        text.contains("\"request_timeout\""),
        "error code request_timeout: {text}"
    );
    assert!(
        text.to_ascii_lowercase()
            .contains("content-security-policy: default-src 'self'; frame-ancestors 'none'"),
        "the refusal carries the security headers: {text}"
    );
}

/// A1: a kept-alive connection serves several requests in turn; the head
/// deadline is restarted after each response, not counted from accept.
#[test]
fn a1_keep_alive_requests_each_get_a_fresh_head_deadline() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let mut stream = connect(&server);
    for round in 0..3 {
        // Spend most of a deadline idle each time: three rounds outlast one
        // deadline counted from accept.
        std::thread::sleep(HEAD / 2);
        stream
            .write_all(format!("GET /healthz HTTP/1.1\r\nHost: {}\r\n\r\n", server.addr).as_bytes())
            .expect("request");
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).expect("response");
        let text = String::from_utf8_lossy(&buf[..n]);
        assert!(
            text.starts_with("HTTP/1.1 200"),
            "round {round} served: {text}"
        );
    }
}

/// A1: with `MAX_CONNECTIONS` connections held open, a further client is
/// not served until one of them is released (here, by its head deadline).
/// Before the fix it was served at once, however many were held.
#[test]
fn a1_connections_beyond_the_limit_wait_for_a_free_slot() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let held: Vec<TcpStream> = (0..MAX_CONNECTIONS)
        .map(|_| {
            let mut stream = connect(&server);
            stream
                .write_all(b"GET /healthz HTTP/1.1\r\n")
                .expect("partial head");
            stream
        })
        .collect();
    let started = Instant::now();
    let resp = server.send(&Req::get("/healthz"));
    let elapsed = started.elapsed();
    assert_eq!(resp.status, 200, "served once a slot is free");
    assert!(
        elapsed >= HEAD / 2,
        "the extra client waited for a held connection to be released: {elapsed:?}"
    );
    drop(held);
}

/// A1: a kept-alive connection that goes quiet after a complete response is
/// closed at the head deadline, so 64 such connections cannot hold every
/// slot. (The deadline restarts when the response is ready; the pending
/// read must still be woken when it expires.)
#[test]
fn a1_kept_alive_connection_idle_after_a_response_is_cut_off() {
    let volume = Volume::new();
    let server = server_with_short_deadlines(&volume);
    let mut stream = connect(&server);
    stream
        .write_all(format!("GET /healthz HTTP/1.1\r\nHost: {}\r\n\r\n", server.addr).as_bytes())
        .expect("request");
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).expect("response");
    assert!(
        String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"),
        "served"
    );
    let started = Instant::now();
    let (rest, closed) = read_until_closed(&mut stream);
    let elapsed = started.elapsed();
    assert!(
        closed,
        "idle kept-alive connection closed (waited {elapsed:?} of {CLIENT_PATIENCE:?})"
    );
    assert!(rest.is_empty(), "nothing more was sent: {rest:?}");
    assert!(
        elapsed >= HEAD.saturating_sub(Duration::from_millis(200)),
        "not before the deadline: {elapsed:?}"
    );
}
