//! The `stratum-signer` binary itself: killed after answering a disable
//! (E3b.2), its logs and answers searched for key material (E3b.30), its
//! open sockets (E3b.1, E3b.33's process half), its one-offs and `--help`.
//!
//! A SIGKILL leaves the page cache intact, so the restart here proves that
//! the record was written and renamed before the answer, not that the
//! fsyncs reached the disk; the fsync ordering is in the code and the
//! kill-point tests in `tests/keystore_v2.rs`.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{lease, owner, pod_url, ORIGIN};
use stratum_signer::client::{AdminClient, AppClient};
use stratum_signer::wire::{codes, CreateKeyRequest, KeyState};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-signer");

struct Signer {
    child: Child,
    admin: AdminClient,
    app: AppClient,
}

struct Dirs {
    _root: tempfile::TempDir,
    keys: PathBuf,
    secrets: PathBuf,
    admin: PathBuf,
    app: PathBuf,
}

fn dirs() -> Dirs {
    let root = tempfile::tempdir().expect("tempdir");
    let keys = root.path().join("keys");
    fs::create_dir(&keys).expect("keys");
    fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).expect("mode");
    for name in ["admin", "app"] {
        fs::create_dir(root.path().join(name)).expect("socket dir");
    }
    Dirs {
        admin: root.path().join("admin").join("signer-admin.sock"),
        app: root.path().join("app").join("signer-app.sock"),
        keys,
        secrets: root.path().join("secrets"),
        _root: root,
    }
}

fn spawn(dirs: &Dirs) -> Signer {
    let child = Command::new(BIN)
        .arg("serve")
        .arg("--keys")
        .arg(&dirs.keys)
        .arg("--secrets")
        .arg(&dirs.secrets)
        .arg("--admin-socket")
        .arg(&dirs.admin)
        .arg("--app-socket")
        .arg(&dirs.app)
        .env("RUST_LOG", "debug")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the signer");
    let admin = AdminClient::new(&dirs.admin).with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    while admin.list_keys().is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the signer did not come up"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Signer {
        child,
        admin,
        app: AppClient::new(&dirs.app).with_timeout(Duration::from_secs(5)),
    }
}

fn kill(mut signer: Signer) -> String {
    signer.child.kill().expect("SIGKILL");
    let output = signer.child.wait_with_output().expect("wait");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs()
}

#[test]
fn e3b_2_a_signer_killed_after_answering_a_disable_has_the_key_disabled_on_restart() {
    let dirs = dirs();
    let signer = spawn(&dirs);
    let alice = owner(1);
    let pk = signer
        .admin
        .create_key(&CreateKeyRequest {
            installation: "inst-a".to_owned(),
            owner: alice,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create")
        .pk;
    signer.admin.enable(&pk, 2).expect("enable");
    let boot = signer
        .admin
        .open_window(&pk, lease(1), now() + 300)
        .expect("window");
    let url = pod_url(&alice, "reports/");
    signer
        .app
        .sign(&pk, lease(1), "GET", &url, None)
        .expect("signs before");
    let answer = signer.admin.disable(&pk, 3).expect("disable");
    assert_eq!(
        (answer.state, answer.rev),
        (KeyState::Disabled, 3),
        "answered"
    );
    kill(signer);

    let signer = spawn(&dirs);
    let listed = signer.admin.list_keys().expect("list");
    assert_ne!(listed.boot, boot, "a new boot identifier");
    assert_eq!(
        (listed.keys[0].state, listed.keys[0].rev),
        (KeyState::Disabled, 3),
        "still disabled"
    );
    let refused = signer
        .app
        .sign(&pk, lease(1), "GET", &url, None)
        .expect_err("refused");
    assert_eq!(
        refused.code(),
        Some(codes::KEY_DISABLED),
        "the disabled key signs nothing"
    );
    // Re-enabled at a newer revision, it signs again only once its window is
    // reopened: windows did not survive the kill.
    signer.admin.enable(&pk, 4).expect("enable");
    let refused = signer
        .app
        .sign(&pk, lease(1), "GET", &url, None)
        .expect_err("refused");
    assert_eq!(
        refused.code(),
        Some(codes::NO_WINDOW),
        "no window after the restart"
    );
    signer
        .admin
        .open_window(&pk, lease(1), now() + 300)
        .expect("reopen");
    signer
        .app
        .sign(&pk, lease(1), "GET", &url, None)
        .expect("signs after reopening");
    kill(signer);
}

#[test]
fn e3b_30_logs_and_answers_of_the_binary_hold_no_key_material() {
    let dirs = dirs();
    let signer = spawn(&dirs);
    let alice = owner(1);
    let pk = signer
        .admin
        .create_key(&CreateKeyRequest {
            installation: "inst-a".to_owned(),
            owner: alice,
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create")
        .pk;
    signer.admin.enable(&pk, 2).expect("enable");
    // The needles are taken while every key exists: the node key and the
    // application key, whose record the destroy below removes.
    let secrets = common::secrets_in(&dirs.keys);
    assert_eq!(secrets.len(), 2, "the node key and the application key");
    signer
        .admin
        .open_window(&pk, lease(1), now() + 300)
        .expect("window");
    let mut answers = Vec::new();
    answers.push(format!(
        "{:?}",
        signer
            .app
            .sign(&pk, lease(1), "GET", &pod_url(&alice, "x"), None)
    ));
    answers.push(format!(
        "{:?}",
        signer
            .app
            .sign(&pk, lease(1), "GET", &pod_url(&owner(2), "x"), None)
    ));
    answers.push(format!("{:?}", signer.admin.enable(&pk, 1)));
    answers.push(format!("{:?}", signer.admin.export()));
    answers.push(format!("{:?}", signer.admin.list_keys()));
    signer.admin.disable(&pk, 3).expect("disable");
    signer.admin.destroy(&pk, 4).expect("destroy");
    let log = kill(signer);
    assert!(
        log.contains("signer serving"),
        "the log was captured: {log}"
    );
    for secret in &secrets {
        assert!(!log.contains(secret.as_str()), "the log holds key material");
        assert!(
            !log.to_lowercase().contains(secret.as_str()),
            "the log holds key material"
        );
        for answer in &answers {
            assert!(
                !answer.contains(secret.as_str()),
                "an answer holds key material"
            );
        }
    }
}

/// The socket inodes a process holds open.
fn socket_inodes(pid: u32) -> BTreeSet<String> {
    fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("fd list")
        .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
        .filter_map(|target| {
            let text = target.to_string_lossy().into_owned();
            text.strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                .map(str::to_owned)
        })
        .collect()
}

/// The inode column of a `/proc/<pid>/net/*` table.
fn table_inodes(path: &Path, column: usize) -> BTreeSet<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().nth(column).map(str::to_owned))
        .collect()
}

#[test]
fn e3b_1_the_signer_process_holds_only_unix_sockets() {
    let dirs = dirs();
    let signer = spawn(&dirs);
    let pid = signer.child.id();
    let net = PathBuf::from(format!("/proc/{pid}/net"));
    // The descriptor list and the kernel's table are two separate reads. The
    // connection `spawn` used to see the signer answer may be closed between
    // them, which leaves a descriptor that is in no table. Such a socket is
    // gone on the next look; one of another family stays, and fails here.
    let mut looks = 0;
    let held = loop {
        let held = socket_inodes(pid);
        let unix = table_inodes(&net.join("unix"), 6);
        let other: Vec<&String> = held.iter().filter(|inode| !unix.contains(*inode)).collect();
        if other.is_empty() {
            break held;
        }
        looks += 1;
        assert!(looks < 40, "sockets {other:?} are not Unix sockets");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        held.len() >= 2,
        "the two listening sockets are held: {held:?}"
    );
    for table in ["tcp", "tcp6", "udp", "udp6", "raw", "raw6"] {
        let inet = table_inodes(&net.join(table), 9);
        assert!(held.is_disjoint(&inet), "no {table} socket is held");
    }
    for path in [&dirs.admin, &dirs.app] {
        let mode = fs::metadata(path).expect("socket").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{} mode", path.display());
    }
    kill(signer);
}

#[test]
fn sigterm_stops_the_signer_cleanly() {
    let dirs = dirs();
    let signer = spawn(&dirs);
    let pid = rustix::process::Pid::from_raw(i32::try_from(signer.child.id()).expect("pid"))
        .expect("pid");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM");
    let mut child = signer.child;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "did not stop on SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "exit status {status}");
}

/// Kills and reaps its child when dropped, so a failed assertion in a test
/// never leaves a signer running.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The stop-signal handlers are installed before the first socket is bound,
/// so a SIGTERM sent the instant the socket file appears is held and the
/// signer stops cleanly (exit status 0, not death by the signal), removing
/// both of its sockets.
#[test]
fn sigterm_at_the_first_sign_of_a_socket_stops_the_signer_cleanly() {
    for _ in 0..5 {
        let dirs = dirs();
        let mut child = Reaped(
            Command::new(BIN)
                .arg("serve")
                .arg("--keys")
                .arg(&dirs.keys)
                .arg("--secrets")
                .arg(&dirs.secrets)
                .arg("--admin-socket")
                .arg(&dirs.admin)
                .arg("--app-socket")
                .arg(&dirs.app)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn the signer"),
        );
        let pid =
            rustix::process::Pid::from_raw(i32::try_from(child.0.id()).expect("pid")).expect("pid");
        let started = Instant::now();
        while !dirs.admin.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the signer did not bind"
            );
            std::thread::yield_now();
        }
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("SIGTERM");
        let status = loop {
            if let Some(status) = child.0.try_wait().expect("wait") {
                break status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "did not stop on SIGTERM"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "exit status {status}");
        assert!(!dirs.admin.exists(), "the admin socket was left behind");
        assert!(!dirs.app.exists(), "the application socket was left behind");
    }
}

#[test]
fn the_one_offs_set_recipients_and_move_a_keystore() {
    let dirs = dirs();
    let identity = common::fresh_identity();
    let recipient = identity.recipient().to_string();
    let set = Command::new(BIN)
        .args(["recipients", "--keys"])
        .arg(&dirs.keys)
        .args(["set", &recipient])
        .output()
        .expect("run");
    assert!(
        set.status.success(),
        "set: {}",
        String::from_utf8_lossy(&set.stderr)
    );
    let show = Command::new(BIN)
        .args(["recipients", "--keys"])
        .arg(&dirs.keys)
        .arg("show")
        .output()
        .expect("run");
    assert_eq!(
        String::from_utf8_lossy(&show.stdout),
        format!("{recipient}\n"),
        "shown"
    );
    let classical = Command::new(BIN)
        .args(["recipients", "--keys"])
        .arg(&dirs.keys)
        .args([
            "set",
            "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa",
        ])
        .output()
        .expect("run");
    assert!(
        !classical.status.success(),
        "a classical recipient is refused"
    );

    let state = dirs.keys.parent().expect("root").join("state");
    fs::create_dir(&state).expect("state");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).expect("mode");
    let node = stratum_signer::NodeSigner::create_or_load(&state)
        .expect("v1")
        .node_did();
    for run in 0..2 {
        let moved = Command::new(BIN)
            .arg("keymove")
            .arg("--state")
            .arg(&state)
            .arg("--keys")
            .arg(&dirs.keys)
            .output()
            .expect("run");
        assert!(
            moved.status.success(),
            "keymove run {run}: {}",
            String::from_utf8_lossy(&moved.stderr)
        );
        let out = String::from_utf8_lossy(&moved.stdout);
        assert!(out.contains(&node.to_string()), "names the key: {out}");
    }
    let signer = spawn(&dirs);
    assert_eq!(
        signer.admin.list_keys().expect("list").node,
        node,
        "the moved key is served"
    );
    let export = signer
        .admin
        .export()
        .expect("export to the recipient set by the one-off");
    assert_eq!(export.recipients, vec![recipient], "recipients");
    kill(signer);
}

#[test]
fn help_texts_describe_every_command() {
    for (args, needle) in [
        (vec!["--help"], "serve"),
        (vec!["serve", "--help"], "--admin-socket"),
        (vec!["recipients", "--help"], "age"),
        (vec!["keymove", "--help"], "--state"),
    ] {
        let output = Command::new(BIN).args(&args).output().expect("run");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{args:?} succeeds");
        assert!(text.contains(needle), "{args:?} mentions {needle}: {text}");
    }
}
