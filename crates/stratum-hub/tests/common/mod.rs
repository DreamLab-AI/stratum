//! Helpers shared by the integration tests: a running hub on a temporary
//! socket directory, a minimal HTTP/1.1 client over a Unix socket, and
//! process checks.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "each test binary uses part of the harness"
)]
#![allow(
    clippy::unused_async,
    reason = "starting the hub needs a running Tokio runtime, which only an async caller has"
)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use stratum_hub::{Config, Hub, HubHandle};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

/// The absolute path of a file under `tests/fixtures`.
pub fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// A hub running on a private socket directory.
pub struct Running {
    pub dir: tempfile::TempDir,
    pub hub: HubHandle,
}

impl Running {
    pub fn socket(&self, file: &str) -> PathBuf {
        self.dir.path().join(file)
    }

    pub fn resident(&self) -> PathBuf {
        self.socket("stratum-hub-9720.sock")
    }
}

/// Starts a hub from `servers` (the `[[server]]` tables) and `top` (extra
/// top-level text placed before them, including any `[limits]` table, which
/// must therefore come last in `top`).
pub async fn start(top: &str, servers: &str) -> Running {
    let dir = tempfile::tempdir().expect("tempdir");
    let text = format!(
        "socket_dir = {:?}\n{top}\n{servers}",
        dir.path().display().to_string()
    );
    let config = Config::parse(&text).unwrap_or_else(|e| panic!("config: {e}\n{text}"));
    let hub = Hub::start(&config).expect("hub starts");
    Running { dir, hub }
}

/// A resident `[[server]]` running the fake MCP server.
pub fn fake_resident(name: &str, extra: &str) -> String {
    format!(
        "[[server]]\nname = \"{name}\"\nkind = \"resident\"\ncommand = \"/bin/sh\"\n\
         args = [\"{}\"]\n{extra}\n",
        fixture("fake_mcp.sh")
    )
}

/// A per-connection `[[server]]` running `session.sh`.
pub fn session_server(name: &str, extra: &str) -> String {
    format!(
        "[[server]]\nname = \"{name}\"\nkind = \"per_connection\"\ncommand = \"/bin/sh\"\n\
         args = [\"{}\"]\n{extra}\n",
        fixture("session.sh")
    )
}

/// One HTTP exchange's answer.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", String::from_utf8_lossy(&self.body)))
    }
}

/// Sends one request on a fresh connection and reads the answer to the end.
pub async fn http(socket: &Path, method: &str, path: &str, body: &[u8]) -> Answer {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: stratum-hub\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    raw(socket, head.as_bytes(), body).await
}

/// Sends `head` then `body` exactly as given.
pub async fn raw(socket: &Path, head: &[u8], body: &[u8]) -> Answer {
    let mut stream = UnixStream::connect(socket).await.expect("connect");
    stream.write_all(head).await.expect("write head");
    // The hub may refuse a large body before reading it; a write error then
    // is not a failure of the test.
    let _ = stream.write_all(body).await;
    let mut all = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut all)).await;
    parse(&all)
}

fn parse(all: &[u8]) -> Answer {
    let split = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no HTTP head in {:?}", String::from_utf8_lossy(all)));
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status code");
    let mut body = all[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body);
    }
    Answer { status, head, body }
}

fn dechunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size =
            usize::from_str_radix(std::str::from_utf8(&rest[..eol]).unwrap_or("0").trim(), 16)
                .unwrap_or(0);
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&rest[eol + 2..eol + 2 + size]);
        rest = &rest[eol + 2 + size + 2..];
    }
}

/// POSTs a JSON-RPC value to `/<name>/mcp`.
pub async fn rpc(socket: &Path, name: &str, message: &Value) -> Answer {
    http(
        socket,
        "POST",
        &format!("/{name}/mcp"),
        message.to_string().as_bytes(),
    )
    .await
}

/// A `tools/call` request.
pub fn call(id: i64, tool: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": {"name": tool, "arguments": {}}
    })
}

/// The text of a tool result.
pub fn text(answer: &Answer) -> String {
    answer.json()["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {:?}", answer.json()))
        .to_owned()
}

/// True while a process exists and is not a zombie.
pub fn is_running(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.trim().chars().next());
    !matches!(state, Some('Z' | 'X') | None)
}

/// Polls `condition` until it holds or `limit` passes.
pub async fn eventually(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    condition()
}
