//! Resident servers over HTTP on a Unix socket, against a real hub and a
//! small fake stdio MCP server.

mod common;

use std::time::{Duration, Instant};

use common::{call, eventually, fake_resident, http, is_running, raw, rpc, start, text};
use serde_json::json;

fn initialize(id: i64) -> serde_json::Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "initialize",
        "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn initialize_list_and_call_round_trip() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();

    let init = rpc(&socket, "fake", &initialize(7)).await;
    assert_eq!(init.status, 200, "{init:?}");
    assert!(
        init.head.to_ascii_lowercase().contains("mcp-session-id"),
        "{}",
        init.head
    );
    let init = init.json();
    assert_eq!(init["id"], 7);
    assert_eq!(init["result"]["serverInfo"]["name"], "fake");
    assert_eq!(
        init["result"]["protocolVersion"], "2025-03-26",
        "the client's version is echoed"
    );

    let initialized = rpc(
        &socket,
        "fake",
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(initialized.status, 202, "a notification is accepted");

    let list = rpc(
        &socket,
        "fake",
        &json!({"jsonrpc": "2.0", "id": "abc", "method": "tools/list"}),
    )
    .await;
    assert_eq!(list.json()["id"], "abc", "the client's id comes back");
    assert_eq!(list.json()["result"]["tools"][0]["name"], "pong");

    let pong = rpc(&socket, "fake", &call(3, "pong")).await;
    assert_eq!(pong.json()["id"], 3);
    assert_eq!(text(&pong), "pong");

    let batch = rpc(&socket, "fake", &json!([call(1, "pong"), call(2, "pong")])).await;
    assert_eq!(batch.json().as_array().expect("array").len(), 2);
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_with_the_same_id_each_get_their_own_answer() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    let started = Instant::now();
    let slow = {
        let socket = socket.clone();
        tokio::spawn(async move {
            let answer = rpc(&socket, "fake", &call(1, "slow")).await;
            (answer, started.elapsed())
        })
    };
    // Let the slow call reach the child first.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let quick = {
        let socket = socket.clone();
        tokio::spawn(async move {
            let answer = rpc(&socket, "fake", &call(1, "pong")).await;
            (answer, started.elapsed())
        })
    };
    let (slow, slow_at) = slow.await.expect("slow task");
    let (quick, quick_at) = quick.await.expect("quick task");
    assert_eq!(slow.json()["id"], 1);
    assert_eq!(quick.json()["id"], 1);
    assert_eq!(text(&slow), "slow", "no answer crossed over");
    assert_eq!(text(&quick), "pong", "no answer crossed over");
    assert!(quick_at < slow_at, "the quick answer overtook the slow one");
    hub.hub.shutdown().await;
}

async fn child_pid(socket: &std::path::Path) -> Option<u32> {
    let answer = rpc(socket, "fake", &call(1, "pid")).await;
    answer.json()["result"]["pid"]
        .as_u64()
        .and_then(|p| u32::try_from(p).ok())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_killed_child_is_restarted_and_the_next_call_succeeds() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    let first = child_pid(&socket).await.expect("a pid");
    assert!(is_running(first));

    std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .expect("kill");

    let mut second = None;
    for _ in 0..200 {
        if let Some(pid) = child_pid(&socket).await {
            if pid != first {
                second = Some(pid);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = second.expect("a new child answered");
    assert!(is_running(second));
    let health = http(&socket, "GET", "/healthz", b"").await.json();
    assert_eq!(health["servers"][0]["restarts"], 1, "{health}");
    assert_eq!(health["servers"][0]["running"], true);
    hub.hub.shutdown().await;
    assert!(
        eventually(Duration::from_secs(5), || !is_running(second)).await,
        "the child ends with the hub"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn client_notifications_never_reach_the_shared_child() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    // A client names request id 1 in the hub's id space: forwarded, it would
    // cancel whichever client's call holds that id.
    for method in [
        "notifications/cancelled",
        "notifications/roots/list_changed",
    ] {
        let note = json!({"jsonrpc": "2.0", "method": method, "params": {"requestId": 1}});
        assert_eq!(rpc(&socket, "fake", &note).await.status, 202, "{method}");
    }
    // The same methods with an id are requests, which the allowlist refuses.
    for method in [
        "notifications/cancelled",
        "notifications/roots/list_changed",
    ] {
        let with_id = json!({
            "jsonrpc": "2.0", "id": 1, "method": method, "params": {"requestId": 1}
        });
        let answer = rpc(&socket, "fake", &with_id).await.json();
        assert_eq!(answer["error"]["code"], -32601, "{method}: {answer}");
    }
    let seen = rpc(&socket, "fake", &call(1, "cancels")).await;
    assert_eq!(text(&seen), "0", "the child saw no cancellation");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_and_malformed_names_are_404() {
    let hub = start("", &fake_resident("fake", "")).await;
    let socket = hub.resident();
    for path in [
        "/nope/mcp",
        "/Fake/mcp",
        "/../mcp",
        "/fake/mcp/extra",
        "/fake",
        "/",
    ] {
        let answer = http(&socket, "POST", path, b"{}").await;
        assert_eq!(answer.status, 404, "{path}");
    }
    assert_eq!(http(&socket, "GET", "/fake/mcp", b"").await.status, 405);
    assert_eq!(http(&socket, "DELETE", "/fake/mcp", b"").await.status, 200);
    assert_eq!(http(&socket, "DELETE", "/nope/mcp", b"").await.status, 404);
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_body_is_refused() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nmax_body_bytes = 1024\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();

    let big = vec![b' '; 5000];
    let declared = http(&socket, "POST", "/fake/mcp", &big).await;
    assert_eq!(declared.status, 413, "Content-Length over the limit");

    let head = b"POST /fake/mcp HTTP/1.1\r\nHost: h\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n";
    let mut chunked = format!("{:x}\r\n", big.len()).into_bytes();
    chunked.extend_from_slice(&big);
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let streamed = raw(&socket, head, &chunked).await;
    assert_eq!(streamed.status, 413, "a chunked body over the limit");

    let small = rpc(&socket, "fake", &call(1, "pong")).await;
    assert_eq!(text(&small), "pong", "the hub still serves");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_never_answers_gives_a_timeout_error_not_a_hang() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nrequest_timeout_secs = 1\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let started = Instant::now();
    let answer = rpc(&socket, "fake", &call(9, "hang")).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let body = answer.json();
    assert_eq!(body["id"], 9);
    assert_eq!(body["error"]["message"], "server timed out", "{body}");
    let after = rpc(&socket, "fake", &call(2, "pong")).await;
    assert_eq!(
        text(&after),
        "pong",
        "a silent request does not wedge the child"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_over_the_limit_restarts_the_child() {
    let hub = start(
        "",
        &format!(
            "{}\n[limits]\nmax_line_bytes = 4096\nrequest_timeout_secs = 5\n",
            fake_resident("fake", "")
        ),
    )
    .await;
    let socket = hub.resident();
    let first = child_pid(&socket).await.expect("pid");
    let flooded = rpc(&socket, "fake", &call(1, "flood")).await;
    assert!(flooded.json()["error"].is_object(), "{:?}", flooded.json());
    let mut next = None;
    for _ in 0..100 {
        if let Some(pid) = child_pid(&socket).await {
            next = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_ne!(next.expect("served again"), first, "a fresh child");
    assert!(
        eventually(Duration::from_secs(5), || !is_running(first)).await,
        "the old child is gone"
    );
    let health = http(&socket, "GET", "/healthz", b"").await.json();
    assert_eq!(
        health["servers"][0]["last_error"], "line_too_long",
        "{health}"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_child_environment_is_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env_file = dir.path().join("fake.env");
    std::fs::write(&env_file, "HUB_TEST_FROM_FILE=file\n").expect("write");
    std::fs::set_permissions(
        &env_file,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .expect("chmod");
    let extra = format!(
        "env = {{ HUB_TEST_FROM_TABLE = \"table\" }}\nenv_file = {:?}\n",
        env_file.display().to_string()
    );
    // Cargo sets this in the test process; it must not reach the child.
    assert!(
        std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
        "precondition"
    );
    let hub = start("", &fake_resident("fake", &extra)).await;
    let answer = rpc(&hub.resident(), "fake", &call(1, "env")).await.json();
    let names = answer["result"]["names"]
        .as_str()
        .expect("names")
        .to_owned();
    let names: Vec<&str> = names.split(',').collect();
    assert!(!names.contains(&"CARGO_MANIFEST_DIR"), "{names:?}");
    for name in &names {
        assert!(
            [
                "PATH",
                "HOME",
                "LANG",
                "HUB_TEST_FROM_TABLE",
                "HUB_TEST_FROM_FILE",
                "PWD",
                "SHLVL",
                "_",
                "OLDPWD"
            ]
            .contains(name),
            "unexpected variable {name} in {names:?}"
        );
    }
    for wanted in ["PATH", "HOME", "HUB_TEST_FROM_TABLE", "HUB_TEST_FROM_FILE"] {
        assert!(names.contains(&wanted), "{wanted} missing from {names:?}");
    }
    assert_eq!(answer["result"]["lookup"], "table|file");
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn healthz_reports_state_and_nothing_secret() {
    let hub = start(
        "",
        &fake_resident("fake", "env = { API_KEY = \"hunter2\" }"),
    )
    .await;
    let answer = http(&hub.resident(), "GET", "/healthz", b"").await;
    assert_eq!(answer.status, 200);
    let text = String::from_utf8_lossy(&answer.body).into_owned();
    assert!(
        !text.contains("hunter2") && !text.contains("fake_mcp.sh") && !text.contains("API_KEY"),
        "{text}"
    );
    let server = &answer.json()["servers"][0];
    assert_eq!(server["name"], "fake");
    assert!(
        server.get("restarts").is_some() && server.get("last_error").is_some(),
        "{server}"
    );
    hub.hub.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_resident_socket_is_private_and_staging_is_gone() {
    use std::os::unix::fs::PermissionsExt as _;
    let hub = start("", &fake_resident("fake", "")).await;
    let mode = std::fs::metadata(hub.resident())
        .expect("socket")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    assert!(
        !hub.dir.path().join(".hub-staging").exists(),
        "the staging directory is removed"
    );
    let socket = hub.resident();
    let dir = hub.dir.path().to_owned();
    hub.hub.shutdown().await;
    assert!(!socket.exists(), "the socket is removed at shutdown");
    drop(dir);
}
