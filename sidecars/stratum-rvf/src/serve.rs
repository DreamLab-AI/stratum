//! `serve`: an MCP server over a Unix socket, offering `rvf_pack` and
//! `rvf_verify` on files inside one root directory.
//!
//! The wire is the one `stratum-memory` speaks: JSON-RPC 2.0, one message per
//! line, `initialize`, `ping`, `tools/list` and `tools/call`, a notification
//! (a message without an `id`) never answered, and a tool result that carries
//! its body as both `structuredContent` and JSON text, with `success` in the
//! body and `isError` set on a failure. No MCP library is used, as there is
//! none in the workspace that the hub's servers share.
//!
//! What the server does and does not do:
//!
//! * every path argument is confined to the root ([`crate::confine`]);
//! * there is no network code: the only listener is the Unix socket, which is
//!   made mode 0600 before it appears under its name;
//! * a request line over [`MAX_REQUEST_BYTES`] closes the connection, at most
//!   [`MAX_CONNECTIONS`] connections are served at once, and an idle
//!   connection is closed after [`IDLE_SECONDS`];
//! * packs run one at a time, because a pack writes beside its destination
//!   under fixed temporary names;
//! * the record cap ([`crate::MAX_RECORDS`]) is the library's, and applies
//!   here as it does at the command line.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, FileTypeExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::confine::{ConfineError, Root};
use crate::exit;
use crate::{pack, verify, Overwrite, Pin};

/// The longest request line accepted, in bytes. The arguments are paths.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// The most connections served at once; one over the cap is closed at once.
pub const MAX_CONNECTIONS: usize = 8;
/// A connection that sends nothing for this long is closed.
pub const IDLE_SECONDS: u64 = 600;
/// The largest input file `rvf_pack` reads, in bytes.
pub const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;

const SERVER_NAME: &str = "stratum-rvf";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The revision this server speaks, and the newest it will name.
const PROTOCOL_VERSION: &str = "2025-06-18";
/// The revisions the hub also knows, so a client pinned to one is not told another.
const KNOWN_PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The socket path is unusable.
    #[error("socket {path}: {reason}")]
    Socket {
        /// The path as given.
        path: String,
        /// What is wrong with it.
        reason: String,
    },
}

/// The state every connection shares: the root and the pack lock.
#[derive(Debug)]
pub struct Server {
    root: Root,
    pack_lock: Mutex<()>,
}

impl Server {
    /// A server confined to `root`.
    #[must_use]
    pub fn new(root: Root) -> Self {
        Self {
            root,
            pack_lock: Mutex::new(()),
        }
    }

    /// Answers one request line: `None` for a notification, which gets no reply.
    #[must_use]
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let request: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(e) => {
                return Some(error_reply(
                    &Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ))
            }
        };
        let id = request.get("id").cloned()?;
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let params = request.get("params");
        Some(match method {
            "initialize" => initialize_reply(&id, params),
            "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            "tools/list" => {
                json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tool_definitions()}})
            }
            "tools/call" => {
                let name = params
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = params
                    .and_then(|p| p.get("arguments"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                json!({"jsonrpc": "2.0", "id": id, "result": self.call_tool(name, args)})
            }
            _ => error_reply(&id, -32601, &format!("method not found: {method}")),
        })
    }

    fn call_tool(&self, name: &str, args: Value) -> Value {
        let outcome = match name {
            "rvf_pack" => serde_json::from_value::<PackArgs>(args)
                .map_err(|e| Failure::usage(format!("bad arguments: {e}")))
                .and_then(|a| self.pack(&a)),
            "rvf_verify" => serde_json::from_value::<VerifyArgs>(args)
                .map_err(|e| Failure::usage(format!("bad arguments: {e}")))
                .and_then(|a| self.verify(&a)),
            other => Err(Failure::usage(format!("unknown tool: {other}"))),
        };
        self.tool_result(outcome)
    }

    fn pack(&self, args: &PackArgs) -> Result<Value, Failure> {
        let input = self.root.existing_file(&args.input)?;
        let out = self.root.new_file(&args.out)?;
        let pin_arg = args
            .pin
            .clone()
            .unwrap_or_else(|| format!("{}.pin", args.out));
        let pin = self.root.new_file(&pin_arg)?;
        let size = fs::metadata(&input)
            .map_err(|e| Failure::local(format!("cannot read the input: {e}")))?
            .len();
        if size > MAX_INPUT_BYTES {
            return Err(Failure::refusal(
                "rvf_input_refused",
                exit::INPUT_REFUSED,
                format!("the input is {size} bytes; the limit is {MAX_INPUT_BYTES}"),
            ));
        }
        let file = File::open(&input)
            .map_err(|e| Failure::local(format!("cannot read the input: {e}")))?;
        let overwrite = if args.force {
            Overwrite::Replace
        } else {
            Overwrite::Refuse
        };
        // One pack at a time: they share temporary names beside the output.
        let _guard = self
            .pack_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let packed = pack(BufReader::new(file), &out, &pin, overwrite).map_err(|e| {
            let r = exit::for_pack(&e);
            Failure::refusal(r.code, r.exit, e.to_string())
        })?;
        Ok(json!({
            "store": self.relative(&out),
            "pin": self.relative(&pin),
            "record_count": packed.pin.record_count,
            "epoch": packed.pin.epoch,
            "file_sha256": packed.pin.file_sha256,
            "public_key": packed.pin.public_key,
            "pin_record": pin_value(&packed.pin),
        }))
    }

    fn verify(&self, args: &VerifyArgs) -> Result<Value, Failure> {
        let store = self.root.existing_file(&args.store)?;
        let pin_arg = args
            .pin
            .clone()
            .unwrap_or_else(|| format!("{}.pin", args.store));
        let pin = self.root.existing_file(&pin_arg)?;
        let verified = verify(&store, &pin).map_err(|e| {
            let r = exit::for_verify(&e);
            Failure::refusal(r.code, r.exit, e.to_string())
        })?;
        Ok(json!({
            "verified": true,
            "store": self.relative(&store),
            "pin_record": pin_value(&verified.pin),
            "attested": false,
        }))
    }

    /// A path as the caller named it: relative to the root.
    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(self.root.path())
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// The MCP tool result for an outcome. A message never names the root.
    fn tool_result(&self, outcome: Result<Value, Failure>) -> Value {
        let (body, is_error) = match outcome {
            Ok(Value::Object(mut map)) => {
                map.insert("success".to_owned(), Value::Bool(true));
                (Value::Object(map), false)
            }
            Ok(other) => (json!({"success": true, "result": other}), false),
            Err(failure) => {
                let root = format!("{}/", self.root.path().display());
                let mut body = json!({
                    "success": false,
                    "error": failure.message.replace(&root, ""),
                    "exit_code": failure.exit,
                });
                if let Some(code) = failure.code {
                    body["refusal"] = json!(code);
                }
                (body, true)
            }
        };
        let text = serde_json::to_string_pretty(&body).unwrap_or_default();
        let mut result = json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": body,
        });
        if is_error {
            result["isError"] = Value::Bool(true);
        }
        result
    }
}

/// Arguments of `rvf_pack`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackArgs {
    input: String,
    out: String,
    #[serde(default)]
    pin: Option<String>,
    #[serde(default)]
    force: bool,
}

/// Arguments of `rvf_verify`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyArgs {
    store: String,
    #[serde(default)]
    pin: Option<String>,
}

/// A failed tool call: a message, an exit code and, for a refusal, its name.
#[derive(Debug)]
struct Failure {
    message: String,
    exit: u8,
    code: Option<&'static str>,
}

impl Failure {
    fn usage(message: String) -> Self {
        Self {
            message,
            exit: exit::USAGE,
            code: Some("rvf_usage"),
        }
    }
    fn local(message: String) -> Self {
        Self {
            message,
            exit: exit::LOCAL,
            code: Some("rvf_local"),
        }
    }
    fn refusal(code: &'static str, exit: u8, message: String) -> Self {
        Self {
            message,
            exit,
            code: Some(code),
        }
    }
}

impl From<ConfineError> for Failure {
    fn from(error: ConfineError) -> Self {
        Self {
            message: error.to_string(),
            exit: exit::USAGE,
            code: Some("rvf_path_refused"),
        }
    }
}

fn pin_value(pin: &Pin) -> Value {
    serde_json::to_value(pin).unwrap_or_default()
}

fn error_reply(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn initialize_reply(id: &Value, params: Option<&Value>) -> Value {
    let requested = params
        .and_then(|p| p.get("protocolVersion"))
        .and_then(Value::as_str);
    // Versions are dates, so text order is time order.
    let version = requested
        .filter(|v| KNOWN_PROTOCOL_VERSIONS.contains(v) && *v <= PROTOCOL_VERSION)
        .unwrap_or(PROTOCOL_VERSION);
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
        }
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "rvf_pack",
            "description": "Pack a JSON-lines file of {namespace, key, value} records into a signed RVF store and a pin record. At most 1,000 records. Every path is relative to the server's root; nothing outside it is reachable. A one-use signing key is made and discarded.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": {"type": "string", "description": "JSON-lines file to read."},
                    "out": {"type": "string", "description": "Store file to write."},
                    "pin": {"type": "string", "description": "Pin record to write (default: out plus .pin)."},
                    "force": {"type": "boolean", "default": false, "description": "Replace the store and pin record if they exist."}
                },
                "required": ["input", "out"],
                "additionalProperties": false
            }
        },
        {
            "name": "rvf_verify",
            "description": "Verify a store against its pin record: signature, signer, epoch, tail, keys, witness head, record count and SHA-256. Integrity against the pin record only: nothing shows who made the pin record.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "store": {"type": "string", "description": "Store file to check."},
                    "pin": {"type": "string", "description": "Pin record (default: store plus .pin)."}
                },
                "required": ["store"],
                "additionalProperties": false
            }
        }
    ])
}

/// Binds the socket at `socket`, mode 0600, and returns the listener.
///
/// The socket is bound inside a private staging directory (mode 0700) beside
/// its destination, given its mode there and renamed into place, so it never
/// exists under its name with any other permissions. A stale socket at the
/// destination is replaced; a live one, or any other kind of file, stops the
/// start. The socket must not lie inside `root`, or `rvf_pack --force` could
/// be pointed at it.
///
/// # Errors
///
/// [`ServeError::Socket`] when the path is unusable.
pub fn bind(socket: &Path, root: &Root) -> Result<UnixListener, ServeError> {
    let fail = |reason: String| ServeError::Socket {
        path: socket.display().to_string(),
        reason,
    };
    let name = socket
        .file_name()
        .ok_or_else(|| fail("no file name".to_owned()))?;
    let parent = socket
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|e| fail(format!("the directory: {e}")))?;
    if root.contains(&parent) {
        return Err(fail("must not be inside the root".to_owned()));
    }
    let target = parent.join(name);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_socket() => {
            if UnixStream::connect(&target).is_ok() {
                return Err(fail("something is already listening there".to_owned()));
            }
            fs::remove_file(&target).map_err(|e| fail(format!("stale socket: {e}")))?;
        }
        Ok(_) => return Err(fail("exists and is not a socket".to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e.to_string())),
    }
    let staging: PathBuf = parent.join(format!(".stratum-rvf-staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging)
        .map_err(|e| fail(format!("staging directory: {e}")))?;
    let staged = staging.join("s");
    let placed = (|| -> io::Result<UnixListener> {
        let listener = UnixListener::bind(&staged)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))?;
        fs::rename(&staged, &target)?;
        Ok(listener)
    })();
    let _ = fs::remove_dir_all(&staging);
    placed.map_err(|e| fail(e.to_string()))
}

/// Serves connections on `listener` until it fails, a thread per connection.
///
/// # Errors
///
/// The error that ended the accept loop.
pub fn run(listener: &UnixListener, server: &Arc<Server>) -> io::Result<()> {
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = stream?;
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            continue; // dropped: closed at once
        }
        let server = Arc::clone(server);
        let counter = Arc::clone(&active);
        let spawned = std::thread::Builder::new()
            .name("stratum-rvf-connection".to_owned())
            .spawn(move || {
                let _ = serve_connection(&stream, &server);
                counter.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
    Ok(())
}

/// Reads request lines from `stream` and writes one reply line to each.
///
/// # Errors
///
/// An I/O error of the stream; an oversize line ends the connection after an
/// error reply.
pub fn serve_connection(stream: &UnixStream, server: &Server) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(IDLE_SECONDS)))?;
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let limit = u64::try_from(MAX_REQUEST_BYTES).unwrap_or(u64::MAX) + 1;
        let read = reader.by_ref().take(limit).read_until(b'\n', &mut buf)?;
        if read == 0 {
            return Ok(());
        }
        if buf.len() > MAX_REQUEST_BYTES && buf.last() != Some(&b'\n') {
            let reply = error_reply(&Value::Null, -32600, "request line too long");
            write_line(&mut writer, &reply)?;
            return Ok(());
        }
        let Ok(text) = std::str::from_utf8(&buf) else {
            write_line(
                &mut writer,
                &error_reply(&Value::Null, -32700, "parse error: not UTF-8"),
            )?;
            continue;
        };
        let line = text.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(line) {
            write_line(&mut writer, &reply)?;
        }
    }
}

fn write_line(writer: &mut &UnixStream, value: &Value) -> io::Result<()> {
    let mut line = serde_json::to_string(value).map_err(io::Error::other)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()
}
