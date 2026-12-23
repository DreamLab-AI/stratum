//! Case G60 of `docs/expectations/step-4c-gateway.md`: holding a tool call
//! to its class takes no more memory than carrying one that needs no
//! decision, whatever the caller puts in it. The gateway runs as its own
//! process, so that its peak is its own.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use common::{member, raw, route, scratch, socket, ALICE};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The default `max_request_bytes`.
const BODY: usize = 4 * 1024 * 1024;
/// How many calls one member may have in flight at that size.
const CALLS: usize = 4;
/// How far a peak may differ from that of a call that needs no decision.
const SLACK_KIB: u64 = 32 * 1024;

/// Ends the gateway when a test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Reads one request to its end, keeping none of it, and answers it.
async fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head).to_lowercase();
    let mut left: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|length| length.trim().parse().ok())
        .expect("a length");
    let mut piece = vec![0; 64 * 1024];
    while left > 0 {
        left -= stream.read(&mut piece).await?.min(left);
    }
    let body = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#;
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).await
}

/// JSON text of `size` bytes or a little less that costs the most memory for
/// its length when it is built into a tree.
fn dear(size: usize) -> String {
    let items = vec![r#"{"":0}"#; (size - 2) / 7];
    format!("[{}]", items.join(","))
}

/// A `tools/call` of `tool`; `id` and `rest` are JSON text.
fn message(tool: &str, id: &str, rest: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}",{rest}}}}}"#
    )
}

/// The most memory, in KiB, a new gateway used while one member sent it four
/// of `body` at once; and the answers.
async fn peak(table: &str, body: &str) -> (u64, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
    let upstream = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream));
        }
    });
    let dir = scratch();
    let text = common::config_text(
        dir.path(),
        &format!(
            "\n[tool_decisions]\n{table}\n{}{}",
            route(
                "desk",
                "mcp",
                "local",
                &url,
                "tools = [\"wallet.pay\", \"loom.browse\"]"
            ),
            member(ALICE, &["desk"], ""),
        ),
    );
    let config = dir.path().join("gateway.toml");
    std::fs::write(&config, text).expect("config");
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let gateway = Running(
        Command::new(env!("CARGO_BIN_EXE_stratum-gateway"))
            .args(["serve", "--config"])
            .arg(&config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the binary runs"),
    );
    let path = socket(dir.path(), ALICE);
    common::eventually("the gateway serves", || async {
        tokio::net::UnixStream::connect(&path).await.is_ok()
    })
    .await;

    let request = format!(
        "POST /mcp/desk HTTP/1.1\r\nhost: g\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let calls: Vec<_> = (0..CALLS)
        .map(|_| {
            let (path, request) = (path.clone(), request.clone());
            tokio::spawn(async move { raw(&path, request.as_bytes()).await })
        })
        .collect();
    let mut answers = Vec::new();
    for call in calls {
        answers.push(call.await.expect("a call"));
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let status = std::fs::read_to_string(format!("/proc/{}/status", gateway.0.id()))
        .expect("the gateway is still running");
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.trim().strip_suffix(" kB"))
        .and_then(|kib| kib.trim().parse().ok())
        .expect("a peak");
    upstream.abort();
    (peak, answers)
}

#[tokio::test(flavor = "multi_thread")]
async fn g60_a_call_that_needs_a_decision_costs_no_more_memory_than_one_that_does_not() {
    let approver = stratum_node_core::NostrSecretKey::from_hex(&"01".repeat(32)).expect("a key");
    let enforce = format!(
        "mode = \"enforce\"\napprovers = [\"{}\"]",
        approver.public().to_hex()
    );
    let room = BODY - 512;
    let arguments = |size: usize| format!(r#""arguments":{}"#, dear(size));
    let cited = |size: usize| {
        format!(
            r#""arguments":{{}},"_meta":{{"stratum/decision":{}}}"#,
            dear(size)
        )
    };
    let events = format!(
        r#""arguments":{{}},"_meta":{{"stratum/decision":{{"request":{},"response":0}}}}"#,
        dear(room - 64)
    );

    let (carried, answers) = peak("", &message("loom.browse", "1", &arguments(room))).await;
    assert!(
        answers.iter().all(|got| got.contains("\"result\"")),
        "the control is carried: {answers:?}"
    );
    println!("read-only, 4 x 4 MiB: {carried} KiB");

    for (what, table, body, expected) in [
        (
            "reported",
            "",
            message("wallet.pay", "1", &arguments(room)),
            "\"result\"",
        ),
        (
            "enforced",
            &enforce,
            message("wallet.pay", "1", &arguments(room)),
            "arguments_too_long",
        ),
        (
            "enforced, the longest arguments read",
            &enforce,
            message("wallet.pay", "1", &arguments(64 * 1024)),
            "no_decision",
        ),
        (
            "a long citation, reported",
            "",
            message("wallet.pay", "1", &cited(room)),
            "\"result\"",
        ),
        (
            "a long citation, enforced",
            &enforce,
            message("wallet.pay", "1", &events),
            "malformed",
        ),
        (
            "a long id",
            "",
            message("loom.browse", &dear(room), "\"arguments\":{}"),
            "id must be",
        ),
    ] {
        let (used, answers) = peak(table, &body).await;
        println!("{what}: {used} KiB");
        assert!(
            answers.iter().all(|got| got.contains(expected)),
            "{what}: {answers:?}"
        );
        assert!(
            used <= carried + SLACK_KIB,
            "{what}: {used} KiB, against {carried} KiB for a read-only call"
        );
    }
}
