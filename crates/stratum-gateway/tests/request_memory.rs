//! Case G61 of `docs/expectations/step-4c-gateway.md`: no field of a request,
//! and no field of an upstream's answer, makes the gateway use more memory
//! than carrying a request of the same size does. The gateway runs as its
//! own process, so that its peak is its own.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use common::{member, raw, route, scratch, socket, ALICE};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The default `max_request_bytes`.
const BODY: usize = 4 * 1024 * 1024;
/// How many calls one member may have in flight at that size.
const CALLS: usize = 4;
/// How far a peak may differ from that of an ordinary call.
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
async fn answer(mut stream: TcpStream, body: Arc<str>) -> std::io::Result<()> {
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
    let kind = if body.starts_with("data:") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\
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

/// A `tools/call`; `id` and `arguments` are JSON text.
fn message(id: &str, arguments: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"loom.browse","arguments":{arguments}}}}}"#
    )
}

/// The most memory, in KiB, a new gateway used while one member sent it four
/// of `body` at `path` at once and the upstream answered `reply`; and what
/// the member got back.
async fn peak(at: &str, body: &str, reply: &str) -> (u64, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
    let reply: Arc<str> = reply.into();
    let upstream = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer(stream, Arc::clone(&reply)));
        }
    });
    let dir = scratch();
    let text = common::config_text(
        dir.path(),
        &format!(
            "\n{}{}{}",
            route("desk", "mcp", "local", &url, "tools = [\"loom.browse\"]"),
            route("chat", "openai", "local", &url, "models = [\"m\"]"),
            member(ALICE, &["desk", "chat"], ""),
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
        "POST {at} HTTP/1.1\r\nhost: g\r\ncontent-type: application/json\r\n\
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

const TOOLS: &str = "/mcp/desk";
const CHAT: &str = "/v1/chat/completions";
const FINE: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#;

/// What is sent, where to, what the upstream answers and what the member's
/// answer must hold.
type Case = (&'static str, &'static str, String, String, &'static str);

/// Each field of a tool request the gateway reads, made dear.
fn tool_requests(dear: &str) -> Vec<Case> {
    let long = format!("\"{}\"", "x".repeat(BODY - 512));
    let id = "id must be";
    vec![
        (
            "id, an array",
            TOOLS,
            message(dear, "{}"),
            FINE.to_owned(),
            id,
        ),
        (
            "id, an object",
            TOOLS,
            message(&format!(r#"{{"a":{dear}}}"#), "{}"),
            FINE.to_owned(),
            id,
        ),
        (
            "id, a long string",
            TOOLS,
            message(&long, "{}"),
            FINE.to_owned(),
            id,
        ),
        (
            "a batch",
            TOOLS,
            dear.to_owned(),
            FINE.to_owned(),
            "one JSON-RPC message",
        ),
        (
            "jsonrpc",
            TOOLS,
            format!(r#"{{"jsonrpc":{dear},"id":1,"method":"ping"}}"#),
            FINE.to_owned(),
            "jsonrpc must be",
        ),
        (
            "method",
            TOOLS,
            format!(r#"{{"jsonrpc":"2.0","id":1,"method":{dear}}}"#),
            FINE.to_owned(),
            "method must be",
        ),
        (
            "params",
            TOOLS,
            format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{dear}}}"#),
            FINE.to_owned(),
            "must be an object",
        ),
        (
            "params.name",
            TOOLS,
            format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":{dear}}}}}"#
            ),
            FINE.to_owned(),
            "params.name",
        ),
    ]
}

/// The same for a chat request.
fn chat_requests(dear: &str) -> Vec<Case> {
    vec![
        (
            "model",
            CHAT,
            format!(r#"{{"model":{dear}}}"#),
            FINE.to_owned(),
            "HTTP/1.1 400",
        ),
        (
            "max_tokens",
            CHAT,
            format!(r#"{{"model":"m","max_tokens":{dear}}}"#),
            FINE.to_owned(),
            "HTTP/1.1 400",
        ),
        (
            "tools",
            CHAT,
            format!(r#"{{"model":"m","messages":[],"tools":{dear}}}"#),
            FINE.to_owned(),
            "HTTP/1.1 200",
        ),
        (
            "stream_options",
            CHAT,
            format!(r#"{{"model":"m","messages":[],"stream_options":{dear}}}"#),
            FINE.to_owned(),
            "HTTP/1.1 200",
        ),
    ]
}

/// Each field of a tool server's answer.
fn tool_answers(dear: &str) -> Vec<Case> {
    let plain = message("1", "{}");
    vec![
        (
            "an answer's id",
            TOOLS,
            plain.clone(),
            format!(r#"{{"jsonrpc":"2.0","id":{dear},"result":{{}}}}"#),
            "HTTP/1.1 502",
        ),
        (
            "an answer's error",
            TOOLS,
            plain.clone(),
            format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32000,"message":"no","data":{dear}}}}}"#
            ),
            "HTTP/1.1 200",
        ),
        (
            "an answer's result",
            TOOLS,
            plain,
            format!(r#"{{"jsonrpc":"2.0","id":1,"result":{dear}}}"#),
            "HTTP/1.1 200",
        ),
    ]
}

/// A list of tools far longer than any server's, in items and in bytes.
fn tool_lists(dear: &str) -> Vec<Case> {
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let listed =
        |tools: &str| format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"tools":[{tools}]}}}}"#);
    let tool = r#"{"name":"loom.browse"}"#;
    vec![
        (
            "a list of tiny items",
            TOOLS,
            list.to_owned(),
            listed(&vec!["0"; BODY / 2 - 512].join(",")),
            "HTTP/1.1 502",
        ),
        (
            "a list of one tool many times",
            TOOLS,
            list.to_owned(),
            listed(&vec![tool; (BODY - 512) / (tool.len() + 1)].join(",")),
            "HTTP/1.1 502",
        ),
        (
            "a list of one long tool",
            TOOLS,
            list.to_owned(),
            listed(&format!(r#"{{"name":"loom.browse","inputSchema":{dear}}}"#)),
            "HTTP/1.1 502",
        ),
    ]
}

/// A chat upstream's answer, whole and streamed.
fn chat_answers(dear: &str) -> Vec<Case> {
    let ask = r#"{"model":"m","messages":[]}"#;
    let counts = r#""prompt_tokens":1,"completion_tokens":1"#;
    // Within `max_line_bytes`, so that each line is read.
    let line = self::dear(1024 * 1024 - 512);
    let line = format!("data: {{\"usage\":{{{counts}}},\"x\":{line}}}\n\n");
    vec![
        (
            "a chat answer",
            CHAT,
            ask.to_owned(),
            format!(r#"{{"choices":{dear},"usage":{{{counts}}}}}"#),
            "HTTP/1.1 200",
        ),
        (
            "a chat answer's usage",
            CHAT,
            ask.to_owned(),
            format!(r#"{{"choices":[],"usage":{{{counts},"x":{dear}}}}}"#),
            "HTTP/1.1 200",
        ),
        (
            "a chat stream's lines",
            CHAT,
            r#"{"model":"m","messages":[],"stream":true}"#.to_owned(),
            format!("{}data: [DONE]\n\n", line.repeat(3)),
            "[DONE]",
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn g61_no_field_costs_more_memory_than_a_request_of_its_size() {
    let dear = dear(BODY - 512);
    let (carried, answers) = peak(TOOLS, &message("1", &dear), FINE).await;
    assert!(
        answers.iter().all(|got| got.contains("\"result\"")),
        "the control is carried: {answers:?}"
    );
    println!("the control, 4 x 4 MiB: {carried} KiB");

    let mut cases = tool_requests(&dear);
    cases.extend(chat_requests(&dear));
    cases.extend(tool_answers(&dear));
    cases.extend(tool_lists(&dear));
    cases.extend(chat_answers(&dear));
    let mut wrong = Vec::new();
    for (what, at, body, reply, expected) in cases {
        let (used, answers) = peak(at, &body, &reply).await;
        println!("{what}: {used} KiB");
        if used > carried + SLACK_KIB {
            wrong.push(format!("{what}: {used} KiB"));
        }
        if let Some(got) = answers.iter().find(|got| !got.contains(expected)) {
            let start: String = got.chars().take(400).collect();
            wrong.push(format!("{what}: no {expected:?} in {start}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "against {carried} KiB for an ordinary call: {wrong:#?}"
    );
}
