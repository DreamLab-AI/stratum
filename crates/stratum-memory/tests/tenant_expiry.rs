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
    let mut process = Server(
        Command::new(bin)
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
