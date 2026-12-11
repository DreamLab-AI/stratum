//! SJ114: `LeaseClient::egress_connect` opens the lease's egress socket,
//! sends `CONNECT` and returns the tunnel on a 200; a refusal returns the
//! status and the reason.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::Duration;

use stratum_node_sdk::egress::{connect, EgressError};

/// Whether the stand-in echoes five bytes of the tunnel after its answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tunnel {
    Echo,
    None,
}

fn serve(
    answer: &'static [u8],
    tunnel: Tunnel,
) -> (tempfile::TempDir, PathBuf, std::thread::JoinHandle<String>) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("egress.sock");
    let listener = UnixListener::bind(&path).expect("bind");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("read");
            head.push(byte[0]);
        }
        stream.write_all(answer).expect("answer");
        if tunnel == Tunnel::Echo {
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).expect("tunnel bytes");
            stream.write_all(&buf).expect("echo");
        }
        String::from_utf8(head).expect("utf-8")
    });
    (dir, path, handle)
}

#[test]
fn sj114_a_200_returns_the_tunnel_with_nothing_of_it_read() {
    let (_dir, path, handle) = serve(
        b"HTTP/1.1 200 Connection Established\r\n\r\nearly",
        Tunnel::Echo,
    );
    let mut tunnel =
        connect(&path, "api.example.org", 443, Duration::from_secs(5)).expect("tunnel");
    // The bytes after the head are the tunnel's: none was consumed.
    let mut early = [0u8; 5];
    tunnel.read_exact(&mut early).expect("early");
    assert_eq!(&early, b"early");
    tunnel.write_all(b"hello").expect("write");
    let mut back = [0u8; 5];
    tunnel.read_exact(&mut back).expect("echo");
    assert_eq!(&back, b"hello");
    let sent = handle.join().expect("server");
    assert_eq!(
        sent,
        "CONNECT api.example.org:443 HTTP/1.1\r\nHost: api.example.org:443\r\n\r\n"
    );
    assert!(
        !sent.contains("Authorization"),
        "the socket takes no lease secret"
    );
}

#[test]
fn sj114_a_refusal_carries_its_status_and_reason() {
    let (_dir, path, handle) = serve(
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 11\r\n\r\nnot_listed\n",
        Tunnel::None,
    );
    match connect(&path, "evil.example.org", 443, Duration::from_secs(5)) {
        Err(EgressError::Refused { status, reason }) => {
            assert_eq!(status, 403);
            assert_eq!(reason, "not_listed");
        }
        other => panic!("{other:?}"),
    }
    handle.join().expect("server");
}

#[test]
fn sj114_a_host_that_could_break_the_request_is_refused_before_anything_is_sent() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("none.sock");
    for host in ["", "a b", "a\r\nX: y", "a:b", "a/b", "é.example.org"] {
        assert!(
            matches!(
                connect(&path, host, 443, Duration::from_secs(1)),
                Err(EgressError::BadDestination)
            ),
            "{host:?}"
        );
    }
    assert!(matches!(
        connect(&path, "a.example.org", 0, Duration::from_secs(1)),
        Err(EgressError::BadDestination)
    ));
    // A socket that is not there is an I/O error, not a refusal.
    assert!(matches!(
        connect(&path, "a.example.org", 443, Duration::from_secs(1)),
        Err(EgressError::Io(_))
    ));
}

#[test]
fn sj114_an_answer_that_is_not_http_is_malformed() {
    let (_dir, path, handle) = serve(b"garbage\r\n\r\n", Tunnel::None);
    assert!(matches!(
        connect(&path, "a.example.org", 443, Duration::from_secs(5)),
        Err(EgressError::Malformed)
    ));
    handle.join().expect("server");
}

/// SJ157: a LAN destination may be an IP literal: an IPv4 one goes into the
/// line as it is, an IPv6 one in brackets (the host is given without them);
/// nothing else with a colon, a bracket or a zone does.
#[test]
fn sj157_an_ip_literal_is_sent_in_the_form_the_service_reads() {
    for (host, line) in [
        (
            "192.168.10.7",
            "CONNECT 192.168.10.7:8080 HTTP/1.1\r\nHost: 192.168.10.7:8080\r\n\r\n",
        ),
        (
            "fd12:3456::7",
            "CONNECT [fd12:3456::7]:8080 HTTP/1.1\r\nHost: [fd12:3456::7]:8080\r\n\r\n",
        ),
    ] {
        let (_dir, path, handle) =
            serve(b"HTTP/1.1 200 Connection Established\r\n\r\n", Tunnel::None);
        connect(&path, host, 8080, Duration::from_secs(5)).expect("tunnel");
        assert_eq!(handle.join().expect("server"), line);
    }
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("none.sock");
    for host in [
        "[fd12:3456::7]",
        "fd12:3456::7%eth0",
        "fd12:3456::7\r\nX: y",
        "::g",
        "1:2",
    ] {
        assert!(
            matches!(
                connect(&path, host, 8080, Duration::from_secs(1)),
                Err(EgressError::BadDestination)
            ),
            "{host:?}"
        );
    }
}
