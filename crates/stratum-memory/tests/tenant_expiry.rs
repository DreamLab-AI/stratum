//! Disposable tenant database. All memory operations go through the MCP sockets.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::Duration,
};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Database<'a>(&'a Path);
impl Drop for Database<'_> {
    fn drop(&mut self) {
        let _ = Command::new("pg_ctl")
            .current_dir(self.0)
            .args(["-D", "data", "-m", "immediate", "-w", "stop"])
            .status();
    }
}

fn server(root: &Path, bin: &Path) -> Server {
    configured_server(root, bin, &[])
}

fn configured_server(root: &Path, bin: &Path, extra: &[&str]) -> Server {
    let mut process = Server(
        Command::new(bin)
            .args(extra)
            .env_clear()
            .current_dir(root)
            .arg("--pg-host")
            .arg(root)
            .args([
                "--pg-db",
                "postgres",
                "--pg-user",
                "synthetic",
                "--pg-password-file",
                "pass",
                "--socket",
                "member/mcp",
                "--grant-socket",
                "grant/mcp",
                "--mode",
                "600",
            ])
            .stdout(Stdio::null())
            .spawn()
            .expect("memory server"),
    );
    for _ in 0..200 {
        assert!(
            process.0.try_wait().expect("poll").is_none(),
            "server exited"
        );
        if UnixStream::connect(root.join("grant/mcp")).is_ok() {
            return process;
        }
        sleep(Duration::from_millis(25));
    }
    panic!("missing grant socket")
}

fn rpc(path: &Path, name: &str, args: &Value) -> Value {
    let mut stream = UnixStream::connect(path).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    writeln!(stream,"{}",json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).expect("send");
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).expect("reply");
    let mut reply: Value = serde_json::from_str(&line).expect("JSON reply");
    reply["result"]["structuredContent"].take()
}

fn call(path: &Path, name: &str, args: &Value) -> Value {
    let body = rpc(path, name, args);
    assert_eq!(body["success"], true, "{body}");
    body
}

fn database(root: &Path) -> Database<'_> {
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private mode");
    fs::write(root.join("pass"), "synthetic").expect("dummy credential");
    fs::set_permissions(root.join("pass"), fs::Permissions::from_mode(0o600))
        .expect("private mode");
    for name in ["member", "grant"] {
        fs::create_dir(root.join(name)).expect("socket directory");
    }
    assert!(
        Command::new("initdb")
            .current_dir(root)
            .args([
                "-D",
                "data",
                "-U",
                "synthetic",
                "--auth-local=trust",
                "--auth-host=reject",
                "--no-locale",
                "-E",
                "UTF8"
            ])
            .stdout(Stdio::null())
            .status()
            .expect("initdb")
            .success(),
        "failed to initialise disposable database"
    );
    assert!(
        Command::new("pg_ctl")
            .current_dir(root)
            .args(["-D", "data", "-l", "pg.log", "-o"])
            .arg(format!("-k {} -c listen_addresses=''", root.display()))
            .args(["-w", "start"])
            .status()
            .expect("pg_ctl")
            .success(),
        "failed to start private PostgreSQL instance"
    );
    Database(root)
}

#[test]
#[ignore = "requires initdb and pg_ctl on PATH, run as a non-root user"]
fn tenant_deadlines_survive_restart_and_apply_to_both_sockets() {
    let tmp = tempfile::tempdir_in("/tmp").expect("private root");
    let root = tmp.path();
    let _db = database(root);

    let member = root.join("member/mcp");
    let grant = root.join("grant/mcp");
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-memory"));
    {
        let previous = std::env::var_os("STRATUM_TEST_PREVIOUS_MEMORY");
        let _old = server(root, previous.as_deref().map_or(bin, Path::new));
        call(
            &member,
            "memory_store",
            &json!({"key":"persistent","value":"retained"}),
        );
    }
    let lookup = json!({"namespace":"notes","key":"short"});
    let search = json!({"namespace":"notes","query":"ephemeral"});
    {
        let _new = server(root, bin);
        let refused = rpc(
            &member,
            "memory_store",
            &json!({"key":"persistent","value":"overwritten","ttl":0}),
        );
        assert_eq!(refused["success"], false);
        assert_eq!(
            call(&member, "memory_retrieve", &json!({"key":"persistent"}))["value"],
            "retained"
        );
        call(
            &member,
            "memory_store",
            &json!({"namespace":"notes","key":"short","value":"ephemeral","ttl":2}),
        );
        call(
            &member,
            "memory_store",
            &json!({"key":"replaced","value":"temporary","ttl_seconds":1}),
        );
        call(
            &member,
            "memory_store",
            &json!({"key":"replaced","value":"durable"}),
        );
        for socket in [&member, &grant] {
            assert_eq!(call(socket, "memory_retrieve", &lookup)["found"], true);
            assert_eq!(call(socket, "memory_search", &search)["count"], 1);
        }
    }
    sleep(Duration::from_millis(2100));
    let _new = server(root, bin);
    for socket in [&member, &grant] {
        assert_eq!(call(socket, "memory_retrieve", &lookup)["found"], false);
        assert_eq!(call(socket, "memory_search", &search)["count"], 0);
    }
    assert_eq!(
        call(&member, "memory_search", &json!({"query":"ephemeral"}))["count"],
        0
    );
    assert_eq!(
        call(&member, "memory_list", &json!({"namespace":"notes"}))["count"],
        0
    );
    assert_eq!(call(&member, "memory_list", &json!({}))["count"], 2);
    assert_eq!(call(&member, "memory_health", &json!({}))["entries"], 2);
    assert_eq!(
        call(&member, "memory_retrieve", &json!({"key":"replaced"}))["value"],
        "durable"
    );
    call(
        &member,
        "memory_store",
        &json!({"namespace":"notes","key":"short","value":"revived"}),
    );
    assert_eq!(call(&grant, "memory_retrieve", &lookup)["value"], "revived");
}

struct Embedder {
    url: String,
    pairs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    changed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Embedder {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(self.url.trim_start_matches("http://"));
        self.handle
            .take()
            .expect("thread")
            .join()
            .expect("embedder");
    }
}

fn embedder() -> Embedder {
    use std::{
        io::Read,
        net::TcpListener,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let changed = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let pairs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = Arc::clone(&pairs);
    let stop = Arc::clone(&done);
    let swap = Arc::clone(&changed);
    let handle = std::thread::spawn(move || {
        for connection in listener.incoming() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut stream = connection.expect("connection");
            let mut reader = BufReader::new(&stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                assert_ne!(
                    reader.read_line(&mut line).expect("header"),
                    0,
                    "truncated request"
                );
                if line == "\r\n" {
                    break;
                }
                if let Some(size) = line.strip_prefix("Content-Length: ") {
                    len = size.trim().parse().expect("length");
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).expect("request");
            let req: Value = serde_json::from_slice(&body).expect("json");
            let input = &req["input"];
            if input.is_array() {
                calls.fetch_add(1, Ordering::Relaxed);
                if input[1] == "slow" {
                    sleep(Duration::from_millis(1100));
                }
            }
            let texts = input
                .as_array()
                .map_or_else(|| std::slice::from_ref(input), Vec::as_slice);
            let data: Vec<Value> = texts
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let pair = if swap.load(Ordering::Relaxed)
                        || matches!(t.as_str(), Some("ship" | "release"))
                    {
                        [0., 1.]
                    } else {
                        [1., 0.]
                    };
                    json!({"index":i,"embedding":pair.repeat(192)})
                })
                .collect();
            let json = json!({"data":data}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{json}",
                json.len()
            )
            .expect("reply");
        }
    });
    Embedder {
        pairs,
        url,
        changed,
        done,
        handle: Some(handle),
    }
}

#[test]
#[ignore = "requires initdb and pg_ctl on PATH, run as a non-root user"]
fn tenant_vectors_survive_mixed_writers_and_stay_inside_grant() {
    let tmp = tempfile::tempdir_in("/tmp").expect("private root");
    let root = tmp.path();
    let _db = database(root);
    let member = root.join("member/mcp");
    let grant = root.join("grant/mcp");
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-memory"));
    let endpoint = embedder();
    let vectors = |mode: &str| {
        configured_server(
            root,
            bin,
            &[
                "--tenant-vectors",
                mode,
                "--embed-url",
                &endpoint.url,
                "--embed-fingerprint",
                "emb1-384-cfcd5063880d0b44",
            ],
        )
    };
    let note = json!({"namespace":"notes","key":"a","value":"release"});
    let query = json!({"namespace":"notes","query":"ship"});
    let changed = json!({"namespace":"notes","key":"a","value":"parking"});
    {
        let _server = server(root, bin);
        call(&member, "memory_store", &note);
    }
    {
        let _server = vectors("new");
        assert_eq!(call(&member, "memory_search", &query)["count"], 0);
        assert_eq!(
            call(&member, "memory_search", &json!({"query":"release"}))["count"],
            1
        );
        call(
            &member,
            "memory_store",
            &json!({"namespace":"private","key":"hidden","value":"release"}),
        );
        assert_eq!(call(&grant, "memory_search", &query)["count"], 0);
    }
    {
        let _server = vectors("backfill");
        assert_eq!(
            call(&member, "memory_health", &json!({}))["tenant_indexed"],
            2
        );
        assert_eq!(
            call(&member, "memory_search", &json!({"query":"ship"}))["count"],
            2
        );
        let result = call(&grant, "memory_search", &query);
        assert_eq!(result["count"], 1);
        assert_eq!(result["results"][0]["key"], "a");
        endpoint
            .changed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(rpc(&member, "memory_store", &changed)["success"], false);
        assert_eq!(rpc(&grant, "memory_search", &query)["success"], false);
        endpoint
            .changed
            .store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(call(&grant, "memory_search", &query)["count"], 1);
    }
    {
        let _server = server(root, bin);
        call(&member, "memory_store", &changed);
    }
    {
        let _server = vectors("new");
        assert_eq!(
            call(&member, "memory_health", &json!({}))["tenant_indexed"],
            1
        );
        assert_eq!(call(&grant, "memory_search", &query)["count"], 0);
        call(
            &member,
            "memory_store",
            &json!({"namespace":"notes","key":"a","value":"release","ttl":1}),
        );
        assert_eq!(call(&grant, "memory_search", &query)["count"], 1);
        sleep(Duration::from_millis(1100));
        assert_eq!(call(&grant, "memory_search", &query)["count"], 0);
    }
}

#[test]
#[ignore = "requires initdb and pg_ctl on PATH, run as a non-root user"]
fn backfill_pages_skip_completed_and_expired_values() {
    use std::sync::atomic::Ordering;
    let tmp = tempfile::tempdir_in("/tmp").expect("private root");
    let root = tmp.path();
    let _db = database(root);
    let member = root.join("member/mcp");
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-memory"));
    let endpoint = embedder();
    {
        let _server = server(root, bin);
        for i in 0..35 {
            call(
                &member,
                "memory_store",
                &json!({"namespace":format!("group{}", i%2),"key":format!("entry{i}"),"value":"release"}),
            );
        }
        call(&member, "memory_store", &json!({"key":"a","value":"slow"}));
        call(
            &member,
            "memory_store",
            &json!({"key":"expired","value":"never send","ttl":1}),
        );
    }
    for _ in 0..2 {
        let _server = configured_server(
            root,
            bin,
            &[
                "--tenant-vectors",
                "backfill",
                "--embed-url",
                &endpoint.url,
                "--embed-fingerprint",
                "emb1-384-cfcd5063880d0b44",
            ],
        );
        assert_eq!(
            call(&member, "memory_health", &json!({}))["tenant_indexed"],
            36
        );
        assert_eq!(
            endpoint.pairs.load(Ordering::Relaxed),
            36,
            "one request per live value across both starts"
        );
    }
}

#[test]
#[ignore = "requires initdb and pg_ctl on PATH, run as a non-root user"]
fn compact_search_refuses_empty_and_tenant_layouts() {
    let tmp = tempfile::tempdir_in("/tmp").expect("private root");
    let root = tmp.path();
    let _db = database(root);
    let bin = Path::new(env!("CARGO_BIN_EXE_stratum-memory"));
    let refuse = || {
        let out = Command::new(bin)
            .env_clear()
            .current_dir(root)
            .arg("--pg-host")
            .arg(root)
            .args([
                "--pg-db",
                "postgres",
                "--pg-user",
                "synthetic",
                "--pg-password-file",
                "pass",
                "--socket",
                "member/compact",
                "--mode",
                "600",
                "--compact-search",
            ])
            .output()
            .expect("server");
        assert!(!out.status.success(), "unexpected compact reader");
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("requires the existing shared memory layout"),
            "wrong failure: {out:?}"
        );
        assert!(
            !root.join("member/compact").exists(),
            "socket must never be bound"
        );
    };
    refuse();
    let _tenant = server(root, bin);
    let member = root.join("member/mcp");
    call(
        &member,
        "memory_store",
        &json!({"key":"k","value":"personal"}),
    );
    refuse();
    assert_eq!(
        call(&member, "memory_retrieve", &json!({"key":"k"}))["value"],
        "personal"
    );
}
