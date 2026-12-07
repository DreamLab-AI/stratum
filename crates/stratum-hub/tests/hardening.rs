//! Findings of the security review of the hub, each as a test that fails on
//! the code it was written against: cancellation, restarts, the method
//! allowlist, protocol details and stop order.

mod common;

use std::path::Path;
use std::time::Duration;

use common::{call, eventually, fake_resident, http, is_running, rpc, start, text, Running};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::UnixStream;

fn initialize(id: i64, version: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "initialize",
        "params": {"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}
    })
}

async fn child_pid(socket: &Path) -> Option<u32> {
    rpc(socket, "fake", &call(1, "pid")).await.json()["result"]["pid"]
        .as_u64()
        .and_then(|p| u32::try_from(p).ok())
}

fn pids_in(dir: &Path) -> Vec<u32> {
    std::fs::read_dir(dir)
        .expect("read piddir")
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

/// Sends a request on a raw connection and returns the stream without
/// reading, so the test can close it at a chosen moment.
async fn send_only(socket: &Path, message: &Value) -> UnixStream {
    let body = message.to_string();
    let head = format!(
        "POST /fake/mcp HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut stream = UnixStream::connect(socket).await.expect("connect");
    stream.write_all(head.as_bytes()).await.expect("head");
    stream.write_all(body.as_bytes()).await.expect("body");
    stream
}

async fn cancels_seen(socket: &Path) -> String {
    text(&rpc(socket, "fake", &call(77, "cancels")).await)
}

// #1

#[tokio::test(flavor = "multi_thread")]
async fn a_request_dropped_during_a_start_does_not_orphan_a_child() {
    let pids = tempfile::tempdir().expect("piddir");
    let control = tempfile::tempdir().expect("control");
    let delay = control.path().join("delay");
    let extra = format!(
        "env = {{ FAKE_PIDDIR = {:?}, FAKE_INIT_DELAY_FILE = {:?} }}",
        pids.path().display().to_string(),
        delay.display().to_string()
    );
    let hub = start("", &fake_resident("fake", &extra)).await;
    let socket = hub.resident();
    assert!(
        eventually(Duration::from_secs(10), || pids_in(pids.path()).len() == 1).await,
        "the warm-up child starts"
    );
    let first = child_pid(&socket).await.expect("first child answers");

    // Kill it, wait out any back-off, make the next start slow, and let a
    // request trigger that start, then walk away from it.
    std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .expect("kill");
    assert!(eventually(Duration::from_secs(5), || !is_running(first)).await);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    std::fs::write(&delay, "2").expect("delay");
    let stream = send_only(&socket, &call(1, "pid")).await;
    assert!(
        eventually(Duration::from_secs(5), || pids_in(pids.path()).len() == 2).await,
        "the request started a replacement: {:?}",
        pids_in(pids.path())
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(stream);
    tokio::time::sleep(Duration::from_secs(3)).await;

    let second = child_pid(&socket).await.expect("a child answers");
    let live: Vec<u32> = pids_in(pids.path())
        .into_iter()
        .filter(|p| is_running(*p))
        .collect();
    assert_eq!(
        live,
        vec![second],
        "exactly one child, and it is the one serving"
    );

    hub.hub.shutdown().await;
    let left: Vec<u32> = pids_in(pids.path())
        .into_iter()
        .filter(|p| is_running(*p))
        .collect();
    assert!(left.is_empty(), "a clean stop leaves none: {left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_during_a_start_stops_the_child_that_is_coming_up() {
    let pids = tempfile::tempdir().expect("piddir");
    let control = tempfile::tempdir().expect("control");
    let delay = control.path().join("delay");
    let extra = format!(
        "env = {{ FAKE_PIDDIR = {:?}, FAKE_INIT_DELAY_FILE = {:?} }}",
        pids.path().display().to_string(),
        delay.display().to_string()
    );
    let hub = start("", &fake_resident("fake", &extra)).await;
    let socket = hub.resident();
    assert!(
        eventually(Duration::from_secs(10), || pids_in(pids.path()).len() == 1).await,
        "the warm-up child starts"
    );
    let first = child_pid(&socket).await.expect("first child answers");
    std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .expect("kill");
    assert!(eventually(Duration::from_secs(5), || !is_running(first)).await);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    std::fs::write(&delay, "5").expect("delay");
    let stream = send_only(&socket, &call(1, "pid")).await;
    assert!(
        eventually(Duration::from_secs(5), || pids_in(pids.path()).len() == 2).await,
        "the replacement is starting: {:?}",
        pids_in(pids.path())
    );
    drop(stream);
    // The new child is still inside its initialise delay.
    hub.hub.shutdown().await;
    let left: Vec<u32> = pids_in(pids.path())
        .into_iter()
        .filter(|p| is_running(*p))
        .collect();
    assert!(left.is_empty(), "a child mid-start is reaped: {left:?}");
}

// #2

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_out_request_is_cancelled_in_the_child_under_the_hub_id() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let answer = rpc(&socket, "fake", &call(9, "hang")).await.json();
    assert_eq!(answer["error"]["message"], "server timed out");
    assert!(eventually(Duration::from_secs(3), || true).await, "settle");
    assert_eq!(cancels_seen(&socket).await, "1", "the child was told");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_disconnects_mid_request_is_cancelled_in_the_child() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    let stream = send_only(&socket, &call(9, "hang")).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    drop(stream);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(cancels_seen(&socket).await, "1");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_stops_dispatching_once_its_deadline_has_passed() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let batch = json!([call(1, "hang"), call(2, "pong"), call(3, "pong")]);
    let answers = rpc(&socket, "fake", &batch).await.json();
    let answers = answers.as_array().expect("array");
    assert_eq!(answers.len(), 3);
    for answer in answers {
        assert_eq!(answer["error"]["message"], "server timed out", "{answer}");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        cancels_seen(&socket).await,
        "1",
        "only the first item was ever sent"
    );
    hub.hub.shutdown().await;
}

// #3

#[tokio::test(flavor = "multi_thread")]
async fn timeouts_alone_do_not_restart_a_child_that_answers_a_ping() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let first = child_pid(&socket).await.expect("pid");
    for id in 1..=3 {
        let answer = rpc(&socket, "fake", &call(id, "hang")).await.json();
        assert_eq!(answer["error"]["message"], "server timed out");
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(child_pid(&socket).await, Some(first), "the same child");
    let health = http(&socket, "GET", "/healthz", b"").await.json();
    assert_eq!(health["servers"][0]["restarts"], 0, "{health}");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_stops_answering_pings_is_restarted() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let first = child_pid(&socket).await.expect("pid");
    for id in 1..=3 {
        let _ = rpc(&socket, "fake", &call(id, "wedge")).await;
    }
    let mut next = None;
    for _ in 0..200 {
        if let Some(pid) = child_pid(&socket).await {
            next = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_ne!(next.expect("served again"), first);
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_crashes_after_init_is_restarted_with_back_off() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    let first = child_pid(&socket).await.expect("pid");
    let died = rpc(&socket, "fake", &call(2, "die")).await.json();
    assert!(died["error"].is_object(), "{died}");
    let at_once = rpc(&socket, "fake", &call(3, "pong")).await.json();
    assert_eq!(
        at_once["error"]["message"], "server unavailable",
        "no instant restart: {at_once}"
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let later = rpc(&socket, "fake", &call(4, "pid")).await.json();
    assert_ne!(later["result"]["pid"].as_u64(), Some(u64::from(first)));
    hub.hub.shutdown().await;
}

// #4, #7d

#[tokio::test(flavor = "multi_thread")]
async fn only_allowlisted_methods_reach_the_child() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 2\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    for method in [
        "notifications/cancelled",
        "notifications/roots/list_changed",
        "logging/setLevel",
        "resources/subscribe",
        "resources/unsubscribe",
        "sampling/createMessage",
        "roots/list",
        "shutdown",
    ] {
        let message = json!({
            "jsonrpc": "2.0", "id": 5, "method": method, "params": {"requestId": 1, "uri": "x", "level": "debug"}
        });
        let answer = rpc(&socket, "fake", &message).await.json();
        assert_eq!(answer["id"], 5, "{method}");
        assert_eq!(answer["error"]["code"], -32601, "{method}: {answer}");
    }
    assert_eq!(cancels_seen(&socket).await, "0", "none reached the child");
    let ping = rpc(
        &socket,
        "fake",
        &json!({"jsonrpc": "2.0", "id": 6, "method": "ping"}),
    )
    .await
    .json();
    assert_eq!(ping["result"], json!({}), "ping is allowed");
    hub.hub.shutdown().await;
}

// #5

#[tokio::test(flavor = "multi_thread")]
async fn the_default_body_limit_is_one_mebibyte() {
    let hub = start("", &fake_resident("fake", "")).await;
    let big = vec![b' '; 1024 * 1024 + 1];
    let answer = http(&hub.resident(), "POST", "/fake/mcp", &big).await;
    assert_eq!(answer.status, 413);
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_body_does_not_hold_an_in_flight_slot() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nmax_in_flight = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let mut slow = UnixStream::connect(&socket).await.expect("connect");
    slow.write_all(
        b"POST /fake/mcp HTTP/1.1\r\nHost: h\r\nConnection: close\r\nContent-Length: 100\r\n\r\n{",
    )
    .await
    .expect("head");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let quick = rpc(&socket, "fake", &call(1, "pong")).await;
    assert_eq!(quick.status, 200, "{quick:?}");
    assert_eq!(text(&quick), "pong");
    drop(slow);
    hub.hub.shutdown().await;
}

// #7

#[tokio::test(flavor = "multi_thread")]
async fn a_client_newer_than_the_child_is_told_the_childs_version() {
    let hub = start(
        "",
        &fake_resident("fake", "env = { FAKE_PROTOCOL = \"2024-11-05\" }"),
    )
    .await;
    let answer = rpc(&hub.resident(), "fake", &initialize(1, "2025-06-18"))
        .await
        .json();
    assert_eq!(
        answer["result"]["protocolVersion"], "2024-11-05",
        "{answer}"
    );
    let older = rpc(&hub.resident(), "fake", &initialize(2, "2024-11-05"))
        .await
        .json();
    assert_eq!(older["result"]["protocolVersion"], "2024-11-05");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hub_advertises_no_capability_it_cannot_deliver() {
    let hub = start("", &fake_resident("fake", "")).await;
    let answer = rpc(&hub.resident(), "fake", &initialize(1, "2025-06-18"))
        .await
        .json();
    let caps = &answer["result"]["capabilities"];
    assert!(caps.get("logging").is_none(), "{caps}");
    assert!(caps["tools"].get("listChanged").is_none(), "{caps}");
    assert!(caps["resources"].get("subscribe").is_none(), "{caps}");
    assert!(caps["resources"].get("listChanged").is_none(), "{caps}");
    assert!(caps.get("tools").is_some(), "what it can serve stays");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_ping_is_answered_with_an_empty_result() {
    let hub = start("", &fake_resident("fake", "")).await;
    let answer = rpc(&hub.resident(), "fake", &call(1, "askping")).await;
    assert_eq!(text(&answer), "ok");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hub_sends_initialized_to_the_child_once() {
    let hub = start("", &fake_resident("fake", "")).await;
    let answer = rpc(&hub.resident(), "fake", &call(1, "inits")).await;
    assert_eq!(text(&answer), "1");
    hub.hub.shutdown().await;
}

// #8b

#[tokio::test(flavor = "multi_thread")]
async fn a_resident_stop_closes_stdin_before_it_signals() {
    let control = tempfile::tempdir().expect("control");
    let marker = control.path().join("saw-eof");
    let extra = format!(
        "env = {{ FAKE_EOF_MARKER = {:?} }}",
        marker.display().to_string()
    );
    let hub: Running = start("", &fake_resident("fake", &extra)).await;
    let socket = hub.resident();
    assert!(child_pid(&socket).await.is_some());
    hub.hub.shutdown().await;
    assert!(marker.exists(), "the child read end of input and finished");
}
