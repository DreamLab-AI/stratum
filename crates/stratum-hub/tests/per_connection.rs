//! Per-connection servers: one child per connection, torn down with it.

mod common;

use std::time::Duration;

use common::{eventually, is_running, session_server, start};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;

struct Session {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
    leader: u32,
    background: u32,
}

async fn open(socket: &std::path::Path) -> Session {
    let stream = UnixStream::connect(socket).await.expect("connect");
    let (read, writer) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
        .await
        .expect("the session announces itself")
        .expect("read");
    let mut parts = line.split_whitespace();
    assert_eq!(parts.next(), Some("PIDS"), "{line:?}");
    let leader = parts
        .next()
        .and_then(|p| p.parse().ok())
        .expect("leader pid");
    let background = parts
        .next()
        .and_then(|p| p.parse().ok())
        .expect("background pid");
    Session {
        reader,
        writer,
        leader,
        background,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bytes_pipe_both_ways() {
    let hub = start("", &session_server("memory", "")).await;
    let mut session = open(&hub.socket("memory.sock")).await;
    session.writer.write_all(b"hello\n").await.expect("write");
    let mut line = String::new();
    session.reader.read_line(&mut line).await.expect("read");
    assert_eq!(line, "hello\n");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_client_ends_the_child_and_its_group() {
    let hub = start("", &session_server("memory", "")).await;
    let session = open(&hub.socket("memory.sock")).await;
    let (leader, background) = (session.leader, session.background);
    assert!(is_running(leader) && is_running(background));
    drop(session);
    assert!(
        eventually(Duration::from_secs(10), || !is_running(leader)).await,
        "the child ends when its client closes"
    );
    assert!(
        eventually(Duration::from_secs(10), || !is_running(background)).await,
        "so does a process it started in the same group"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_over_the_cap_is_closed_at_once() {
    let hub = start("", &session_server("memory", "max_connections = 1")).await;
    let socket = hub.socket("memory.sock");
    let first = open(&socket).await;

    let mut second = UnixStream::connect(&socket)
        .await
        .expect("the kernel accepts it");
    let mut buf = [0_u8; 16];
    let ended = tokio::time::timeout(Duration::from_secs(5), second.read(&mut buf))
        .await
        .expect("closed promptly, not left hanging");
    assert!(matches!(ended, Ok(0) | Err(_)), "{ended:?}");

    // The cap frees when the first session ends.
    let (leader, background) = (first.leader, first.background);
    drop(first);
    assert!(
        eventually(Duration::from_secs(10), || !is_running(leader)
            && !is_running(background))
        .await
    );
    let third = open(&socket).await;
    assert_ne!(third.leader, leader);
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sessions_are_isolated() {
    let hub = start("", &session_server("memory", "max_connections = 2")).await;
    let socket = hub.socket("memory.sock");
    let mut a = open(&socket).await;
    let mut b = open(&socket).await;
    assert_ne!(a.leader, b.leader, "different processes");
    a.writer.write_all(b"from-a\n").await.expect("write");
    b.writer.write_all(b"from-b\n").await.expect("write");
    let (mut la, mut lb) = (String::new(), String::new());
    a.reader.read_line(&mut la).await.expect("read");
    b.reader.read_line(&mut lb).await.expect("read");
    assert_eq!(
        (la.as_str(), lb.as_str()),
        ("from-a\n", "from-b\n"),
        "no crosstalk"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_ends_open_sessions() {
    let hub = start("", &session_server("memory", "")).await;
    let session = open(&hub.socket("memory.sock")).await;
    let (leader, background) = (session.leader, session.background);
    hub.hub.shutdown().await;
    assert!(
        !is_running(leader),
        "the child is gone when shutdown returns"
    );
    assert!(
        eventually(Duration::from_secs(5), || !is_running(background)).await,
        "and its group"
    );
    drop(session);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_socket_is_named_without_a_port_and_is_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let hub = start("", &session_server("memory", "")).await;
    let mode = std::fs::metadata(hub.socket("memory.sock"))
        .expect("socket")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(
        !hub.resident().exists(),
        "no resident listener without a resident server"
    );
    hub.hub.shutdown().await;
}

fn eof_reply_server(extra: &str) -> String {
    format!(
        "[[server]]\nname = \"late\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n\
         args = [\"{}\"]\n{extra}\n",
        common::fixture("eof_reply.sh")
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn output_written_after_the_client_half_closes_is_delivered() {
    let hub = start("", &eof_reply_server("")).await;
    let mut stream = UnixStream::connect(hub.socket("late.sock"))
        .await
        .expect("connect");
    stream.shutdown().await.expect("half-close");
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut out))
        .await
        .expect("the child finishes")
        .expect("read");
    assert_eq!(out, b"bye\n", "what the child wrote after end of input");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_session_is_closed_after_the_idle_timeout() {
    let hub = start("", &session_server("memory", "idle_timeout_secs = 1")).await;
    let mut session = open(&hub.socket("memory.sock")).await;
    let (leader, background) = (session.leader, session.background);
    let mut rest = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        session.reader.read_to_end(&mut rest),
    )
    .await
    .expect("the hub closes the idle connection")
    .expect("read");
    assert!(
        eventually(Duration::from_secs(10), || !is_running(leader)
            && !is_running(background))
        .await,
        "and stops the child"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_session_is_not_idle() {
    let hub = start("", &session_server("memory", "idle_timeout_secs = 2")).await;
    let mut session = open(&hub.socket("memory.sock")).await;
    for round in 0..4 {
        tokio::time::sleep(Duration::from_millis(900)).await;
        session.writer.write_all(b"ping\n").await.expect("write");
        let mut line = String::new();
        session.reader.read_line(&mut line).await.expect("read");
        assert_eq!(line, "ping\n", "round {round}");
    }
    hub.hub.shutdown().await;
}
