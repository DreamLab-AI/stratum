//! `stratum-rvf serve`, through the built binary and a real Unix socket.
//!
//! Each test starts its own server over a fresh root and talks to it in
//! JSON-RPC lines. Nothing is mocked: the packs and verifications are the
//! real ones, and the confinement tests check the file system afterwards.

#![expect(
    clippy::needless_pass_by_value,
    reason = "the test client takes json! literals by value, for readable call sites"
)]

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Running {
    child: Child,
    // Held for its Drop: the temporary directories live as long as the server.
    _outer: tempfile::TempDir,
    root: PathBuf,
    socket: PathBuf,
    outside: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start() -> Running {
    let outer = tempfile::tempdir().expect("tempdir");
    let base = outer.path().canonicalize().expect("canonical");
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir(&root).expect("root");
    fs::create_dir(&outside).expect("outside");
    let socket = base.join("rvf.sock");
    let child = Command::new(env!("CARGO_BIN_EXE_stratum-rvf"))
        .args(["serve", "--socket"])
        .arg(&socket)
        .arg("--root")
        .arg(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawned");
    let started = Instant::now();
    while UnixStream::connect(&socket).is_err() {
        assert!(started.elapsed() < Duration::from_secs(20), "no socket");
        std::thread::sleep(Duration::from_millis(20));
    }
    Running {
        child,
        _outer: outer,
        root,
        socket,
        outside,
    }
}

struct Client {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next: u64,
}

impl Client {
    fn connect(server: &Running) -> Self {
        let stream = UnixStream::connect(&server.socket).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .expect("timeout");
        let reader = BufReader::new(stream.try_clone().expect("clone"));
        Self {
            stream,
            reader,
            next: 1,
        }
    }

    fn send_raw(&mut self, line: &str) {
        self.stream.write_all(line.as_bytes()).expect("write");
        self.stream.write_all(b"\n").expect("write");
    }

    fn read(&mut self) -> Option<Value> {
        let mut line = String::new();
        // A server that closes with unread input resets the connection; that
        // is a closed connection for these tests.
        let n = match self.reader.read_line(&mut line) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => 0,
            Err(e) => panic!("read failed: {e}"),
        };
        (n > 0).then(|| serde_json::from_str(&line).expect("one JSON line"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send_raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        let reply = self.read().expect("a reply");
        assert_eq!(reply["id"], id, "reply to this request");
        reply
    }

    /// A tool call: the structured body and whether `isError` was set.
    fn call(&mut self, tool: &str, arguments: Value) -> (Value, bool) {
        let reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &reply["result"];
        let body = result["structuredContent"].clone();
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().expect("text"))
                .expect("json");
        assert_eq!(text, body, "the text is the structured body");
        let is_error = result["isError"] == true;
        assert_eq!(body["success"], !is_error, "success and isError agree");
        (body, is_error)
    }
}

fn write_records(dir: &Path, name: &str, count: usize) {
    let mut text = String::new();
    for i in 0..count {
        writeln!(
            text,
            "{{\"namespace\":\"n\",\"key\":\"k{i}\",\"value\":{{\"i\":{i}}}}}"
        )
        .expect("string write");
    }
    fs::write(dir.join(name), text).expect("input written");
}

#[test]
fn the_handshake_the_tool_list_and_notifications_follow_the_memory_servers_wire() {
    let server = start();
    let mut client = Client::connect(&server);
    let init = client.request("initialize", json!({"protocolVersion": "2025-03-26"}));
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "stratum-rvf");
    let unknown = client.request("initialize", json!({"protocolVersion": "1999-01-01"}));
    assert_eq!(unknown["result"]["protocolVersion"], "2025-06-18");

    // A notification gets no reply: the next line read answers the ping.
    client.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(client.request("ping", json!({}))["result"], json!({}));

    let list = client.request("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["rvf_pack", "rvf_verify"]);

    let missing = client.request("no/such/method", json!({}));
    assert_eq!(missing["error"]["code"], -32601);
    client.send_raw("{not json");
    let parse = client.read().expect("a parse error reply");
    assert_eq!(parse["error"]["code"], -32700);
}

#[test]
fn pack_then_verify_through_the_socket_and_a_damaged_store_is_refused() {
    let server = start();
    let mut client = Client::connect(&server);
    fs::create_dir(server.root.join("out")).expect("dir");
    write_records(&server.root, "in.jsonl", 3);

    let (packed, is_error) =
        client.call("rvf_pack", json!({"input": "in.jsonl", "out": "out/a.rvf"}));
    assert!(!is_error, "{packed}");
    assert_eq!(packed["record_count"], 3);
    assert_eq!(packed["store"], "out/a.rvf");
    assert_eq!(packed["pin"], "out/a.rvf.pin");
    assert!(
        !packed
            .to_string()
            .contains(server.root.to_str().expect("utf-8")),
        "the root's path is never returned"
    );

    let (verified, is_error) = client.call("rvf_verify", json!({"store": "out/a.rvf"}));
    assert!(!is_error, "{verified}");
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["attested"], false);

    // Packing again without force is a usage refusal; with force it succeeds.
    let (again, is_error) =
        client.call("rvf_pack", json!({"input": "in.jsonl", "out": "out/a.rvf"}));
    assert!(is_error);
    assert_eq!(again["exit_code"], 64, "{again}");
    let (forced, is_error) = client.call(
        "rvf_pack",
        json!({"input": "in.jsonl", "out": "out/a.rvf", "force": true}),
    );
    assert!(!is_error, "{forced}");

    // Damage a byte the signature does not cover: the digest sees it.
    let store = server.root.join("out/a.rvf");
    let mut bytes = fs::read(&store).expect("read");
    bytes[0] ^= 1;
    fs::write(&store, bytes).expect("write");
    let (refused, is_error) = client.call("rvf_verify", json!({"store": "out/a.rvf"}));
    assert!(is_error);
    assert_eq!(refused["exit_code"], 65, "{refused}");
    assert_eq!(refused["refusal"], "rvf_digest_mismatch");
    assert!(
        !refused
            .to_string()
            .contains(server.root.to_str().expect("utf-8")),
        "an error message does not name the root"
    );
}

#[test]
fn more_than_the_record_cap_is_refused_and_nothing_is_written() {
    let server = start();
    let mut client = Client::connect(&server);
    write_records(&server.root, "big.jsonl", 1_001);
    let (body, is_error) = client.call("rvf_pack", json!({"input": "big.jsonl", "out": "big.rvf"}));
    assert!(is_error);
    assert_eq!(body["exit_code"], 74, "{body}");
    assert_eq!(body["refusal"], "rvf_input_refused");
    assert!(!server.root.join("big.rvf").exists());
    assert!(!server.root.join("big.rvf.pin").exists());
    assert!(!server.root.join("big.rvf.partial").exists());
}

fn assert_path_refused(client: &mut Client, tool: &str, args: Value) {
    let shown = args.to_string();
    let (body, is_error) = client.call(tool, args);
    assert!(is_error, "{shown} was not refused: {body}");
    assert_eq!(body["refusal"], "rvf_path_refused", "{shown}: {body}");
}

#[test]
fn paths_outside_the_root_are_refused_for_every_argument() {
    let server = start();
    let mut client = Client::connect(&server);
    write_records(&server.root, "in.jsonl", 1);
    write_records(&server.outside, "secret.jsonl", 1);
    let outside = server.outside.to_str().expect("utf-8").to_owned();

    // `..`, however it stays or leaves.
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "../outside/secret.jsonl", "out": "x.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "in.jsonl", "out": "../escape.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "in.jsonl", "out": "x.rvf", "pin": "../escape.pin"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "./in.jsonl/../in.jsonl", "out": "x.rvf"}),
    );
    assert_path_refused(&mut client, "rvf_verify", json!({"store": "../x.rvf"}));
    assert_path_refused(
        &mut client,
        "rvf_verify",
        json!({"store": "in.jsonl", "pin": "../x.pin"}),
    );

    // Absolute paths outside the root.
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": format!("{outside}/secret.jsonl"), "out": "x.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "in.jsonl", "out": format!("{outside}/escape.rvf")}),
    );
    assert_path_refused(&mut client, "rvf_verify", json!({"store": "/etc/passwd"}));

    for name in ["escape.rvf", "escape.rvf.pin", "escape.pin"] {
        assert!(
            !server.outside.join(name).exists(),
            "{name} was written outside"
        );
    }
    assert!(!server.root.join("x.rvf").exists());
}

#[test]
fn a_symlink_cannot_lead_out_of_the_root() {
    let server = start();
    let mut client = Client::connect(&server);
    write_records(&server.root, "in.jsonl", 1);
    write_records(&server.outside, "secret.jsonl", 1);
    symlink(
        server.outside.join("secret.jsonl"),
        server.root.join("link.jsonl"),
    )
    .expect("file link");
    symlink(&server.outside, server.root.join("door")).expect("dir link");

    // A link to a file outside, read as input; a link to a directory outside,
    // read through and written through.
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "link.jsonl", "out": "x.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "door/secret.jsonl", "out": "x.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_pack",
        json!({"input": "in.jsonl", "out": "door/escape.rvf"}),
    );
    assert_path_refused(
        &mut client,
        "rvf_verify",
        json!({"store": "door/secret.jsonl"}),
    );

    // An output that is itself a link to a file outside is never written through.
    fs::write(server.outside.join("victim"), "keep").expect("victim");
    symlink(server.outside.join("victim"), server.root.join("out.rvf")).expect("out link");
    let (body, is_error) = client.call(
        "rvf_pack",
        json!({"input": "in.jsonl", "out": "out.rvf", "force": true}),
    );
    assert!(is_error, "{body}");
    assert_eq!(body["refusal"], "rvf_path_refused");
    assert_eq!(
        fs::read_to_string(server.outside.join("victim")).expect("read"),
        "keep"
    );

    // A link left at a temporary name is not written through either.
    symlink(
        server.outside.join("victim"),
        server.root.join("ok.rvf.pin.partial"),
    )
    .expect("partial link");
    let (body, is_error) = client.call("rvf_pack", json!({"input": "in.jsonl", "out": "ok.rvf"}));
    assert!(!is_error, "{body}");
    assert_eq!(
        fs::read_to_string(server.outside.join("victim")).expect("read"),
        "keep"
    );
    assert!(!server.outside.join("escape.rvf").exists());
}

#[test]
fn bad_arguments_and_unknown_tools_are_tool_errors_not_crashes() {
    let server = start();
    let mut client = Client::connect(&server);
    for (tool, args) in [
        ("rvf_pack", json!({"input": "in.jsonl"})),
        (
            "rvf_pack",
            json!({"input": "a", "out": "b", "network": true}),
        ),
        ("rvf_verify", json!({})),
        ("rvf_verify", json!({"store": 7})),
        ("nope", json!({})),
    ] {
        let (body, is_error) = client.call(tool, args.clone());
        assert!(is_error, "{tool} {args}: {body}");
        assert_eq!(body["exit_code"], 64);
    }
    // Still alive.
    assert_eq!(client.request("ping", json!({}))["result"], json!({}));
}

#[test]
fn the_socket_is_mode_0600_and_an_oversize_line_ends_the_connection() {
    let server = start();
    let mode = fs::metadata(&server.socket)
        .expect("socket")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "socket mode");
    // The socket answers from the moment it is renamed into place; the empty
    // staging directory is removed just after that.
    let started = Instant::now();
    loop {
        let staging: Vec<_> = fs::read_dir(server.socket.parent().expect("parent"))
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".stratum-rvf-staging"))
            .collect();
        if staging.is_empty() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "staging directory left: {staging:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut client = Client::connect(&server);
    let huge = "x".repeat(200 * 1024);
    // The server replies and closes before it reads the rest, so the write
    // itself may fail; the reply is what matters.
    let _ = client.stream.write_all(huge.as_bytes());
    let reply = client.read().expect("an error reply");
    assert_eq!(reply["error"]["code"], -32600);
    assert!(client.read().is_none(), "the connection is closed");

    // A fresh connection still works.
    let mut again = Client::connect(&server);
    assert_eq!(again.request("ping", json!({}))["result"], json!({}));
}

#[test]
fn a_socket_inside_the_root_or_a_missing_root_stops_the_start() {
    let outer = tempfile::tempdir().expect("tempdir");
    let root = outer.path().join("root");
    fs::create_dir(&root).expect("root");
    let run = |socket: &Path, root: &Path| {
        Command::new(env!("CARGO_BIN_EXE_stratum-rvf"))
            .args(["serve", "--socket"])
            .arg(socket)
            .arg("--root")
            .arg(root)
            .stdin(Stdio::null())
            .output()
            .expect("ran")
    };
    let inside = run(&root.join("s.sock"), &root);
    assert_eq!(inside.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&inside.stderr).contains("inside the root"));
    assert!(!root.join("s.sock").exists());
    let missing = run(&outer.path().join("s.sock"), &outer.path().join("absent"));
    assert_eq!(missing.status.code(), Some(1));
    assert!(!outer.path().join("s.sock").exists());
    // A path that is not a socket is never replaced.
    fs::write(outer.path().join("file.sock"), "x").expect("file");
    let clash = run(&outer.path().join("file.sock"), &root);
    assert_eq!(clash.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(outer.path().join("file.sock")).expect("read"),
        "x"
    );
}
