//! Test support: a scripted memory server on a Unix socket, and a runner
//! for the `stratum-floor` binary.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};
use tempfile::TempDir;

/// How the fake server answers `memory_store`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Stores, and answers as `stratum-memory` does.
    Honest,
    /// Refuses as a read-only `stratum-memory` does: `success: false`.
    Refuses,
    /// Answers `{"stored": true}` with no `success` member, and stores.
    NoSuccessMember,
    /// Answers with a JSON-RPC error.
    RpcError,
    /// Answers the handshake and then never answers a tool call.
    Silent,
    /// Closes the connection on a tool call.
    Closes,
    /// Says `success: true` and stores nothing.
    Forgets,
    /// Says `success: true` and stores the value with its ends trimmed.
    Alters,
    /// Answers with prose and no structured body.
    Prose,
    /// Refuses a value that contains this text and stores any other.
    RefusesWordsWith(&'static str),
}

/// A fake memory server. Its threads end with the test process.
pub(crate) struct FakeMemory {
    pub(crate) socket: PathBuf,
    mode: Arc<Mutex<Mode>>,
    rows: Arc<Mutex<BTreeMap<String, String>>>,
    store_calls: Arc<AtomicUsize>,
    _dir: TempDir,
}

impl FakeMemory {
    pub(crate) fn start(mode: Mode) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("memory.sock");
        let listener = UnixListener::bind(&socket).expect("bind");
        let mode = Arc::new(Mutex::new(mode));
        let rows = Arc::new(Mutex::new(BTreeMap::new()));
        let store_calls = Arc::new(AtomicUsize::new(0));
        let shared = (
            Arc::clone(&mode),
            Arc::clone(&rows),
            Arc::clone(&store_calls),
        );
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (mode, rows, calls) = (
                    Arc::clone(&shared.0),
                    Arc::clone(&shared.1),
                    Arc::clone(&shared.2),
                );
                thread::spawn(move || serve(&stream, &mode, &rows, &calls));
            }
        });
        Self {
            socket,
            mode,
            rows,
            store_calls,
            _dir: dir,
        }
    }

    pub(crate) fn set_mode(&self, mode: Mode) {
        *self.mode.lock().expect("mode lock poisoned") = mode;
    }

    /// Every stored `key -> value` in namespace `floor-records`.
    pub(crate) fn rows(&self) -> BTreeMap<String, String> {
        self.rows.lock().expect("rows lock poisoned").clone()
    }

    /// How many `memory_store` calls arrived.
    pub(crate) fn store_calls(&self) -> usize {
        self.store_calls.load(Ordering::SeqCst)
    }
}

/// A tool result as `stratum-memory` shapes it.
fn tool_ok(body: &Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": body.to_string() }],
        "structuredContent": body,
    })
}

/// A failed tool result as `stratum-memory` shapes it.
fn tool_failed(body: &Value) -> Value {
    let mut result = tool_ok(body);
    result["isError"] = Value::Bool(true);
    result
}

/// What the server does with one tool call.
enum Answer {
    /// The `result` member of the reply.
    Result(Value),
    /// The `error` member of the reply.
    Error(Value),
    /// No reply.
    Nothing,
    /// Close the connection.
    Close,
}

fn serve(
    stream: &UnixStream,
    mode: &Mutex<Mode>,
    rows: &Mutex<BTreeMap<String, String>>,
    calls: &AtomicUsize,
) {
    let mut writer = stream.try_clone().expect("clone");
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let mode = *mode.lock().expect("mode lock poisoned");
        let answer = match request["method"].as_str().unwrap_or("") {
            "initialize" => Answer::Result(json!({
                "protocolVersion": "2024-11-05", "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake-memory", "version": "0"}
            })),
            "tools/call" => {
                let name = request["params"]["name"].as_str().unwrap_or("");
                if name == "memory_store" {
                    calls.fetch_add(1, Ordering::SeqCst);
                }
                call_tool(name, &request["params"]["arguments"], mode, rows)
            }
            _ => Answer::Error(json!({"code": -32601, "message": "method not found"})),
        };
        let reply = match answer {
            Answer::Result(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Answer::Error(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
            Answer::Nothing => continue,
            Answer::Close => return,
        };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

fn call_tool(
    name: &str,
    args: &Value,
    mode: Mode,
    rows: &Mutex<BTreeMap<String, String>>,
) -> Answer {
    assert_eq!(
        args["namespace"], "floor-records",
        "the recorder writes one namespace"
    );
    let key = args["key"].as_str().unwrap_or("").to_owned();
    let value = args["value"].as_str().unwrap_or("");
    let mut rows = rows.lock().expect("rows lock poisoned");
    let result = match (name, mode) {
        (_, Mode::Silent) => return Answer::Nothing,
        (_, Mode::Closes) => return Answer::Close,
        ("memory_store", Mode::RpcError) => {
            return Answer::Error(json!({"code": -32000, "message": "backend unavailable"}));
        }
        ("memory_store", Mode::Refuses) => tool_failed(&json!({
            "success": false, "refused": true,
            "error": "memory_store refused: the shared agentbox schema is read-only in this server (decision D16)."
        })),
        ("memory_store", Mode::RefusesWordsWith(text)) if value.contains(text) => {
            tool_failed(&json!({"success": false, "error": "value rejected"}))
        }
        ("memory_store", Mode::Prose) => json!({"content": [{"type": "text", "text": "stored"}]}),
        ("memory_store", Mode::Forgets) => tool_ok(&json!({"stored": true, "success": true})),
        ("memory_store", _) => {
            let kept = if mode == Mode::Alters {
                value.trim()
            } else {
                value
            };
            rows.insert(key, kept.to_owned());
            if mode == Mode::NoSuccessMember {
                tool_ok(&json!({"stored": true}))
            } else {
                tool_ok(&json!({"stored": true, "success": true}))
            }
        }
        ("memory_retrieve", _) => match rows.get(&key) {
            Some(value) => {
                tool_ok(&json!({"found": true, "key": key, "value": value, "success": true}))
            }
            None => tool_ok(&json!({"found": false, "key": key, "success": true})),
        },
        ("memory_list", _) => {
            let entries: Vec<Value> = rows
                .iter()
                .rev()
                .map(|(k, v)| json!({"namespace": "floor-records", "key": k, "value": v}))
                .collect();
            tool_ok(&json!({"count": entries.len(), "entries": entries, "success": true}))
        }
        _ => tool_failed(&json!({"success": false, "error": "unknown tool"})),
    };
    Answer::Result(result)
}

/// A `stratum-floor` command with the spool and socket given, the store
/// wait shortened, and no setting inherited from the environment.
pub(crate) fn floor(dir: &Path, socket: &Path, args: &[&str]) -> Command {
    floor_waiting(dir, socket, args, 1500)
}

/// As [`floor`], with the store wait in milliseconds chosen.
pub(crate) fn floor_waiting(dir: &Path, socket: &Path, args: &[&str], store_ms: u64) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-floor"));
    command
        .env_remove("STRATUM_FLOOR_DIR")
        .env_remove("STRATUM_MEMORY_SOCKET")
        .env_remove("STRATUM_FLOOR_STORE_TIMEOUT_MS")
        .args(args)
        .arg("--dir")
        .arg(dir)
        .arg("--socket")
        .arg(socket)
        .args(["--store-timeout-ms", &store_ms.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Runs `command` with `input` on standard input and waits for it.
pub(crate) fn run(mut command: Command, input: &str) -> Output {
    let mut child = command.spawn().expect("spawn stratum-floor");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait")
}

pub(crate) fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

pub(crate) fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("utf-8 stderr")
}
