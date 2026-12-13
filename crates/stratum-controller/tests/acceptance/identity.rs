//! E1.11: node key custody across restarts and concurrent starts.

use std::sync::Barrier;

use stratum_controller::{BootError, ManualClock};

use crate::common::{bind, listing, read_token, Server, TestSigner, Volume, T0};

fn without_sidecars(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter(|n| !n.ends_with("-wal") && !n.ends_with("-shm"))
        .collect()
}

/// E1.11: the key is 0600 (held in the signer's v2 keystore) and the DID
/// survives controller and signer restarts.
#[test]
fn e1_11_restart_keeps_the_node_did() {
    use std::os::unix::fs::PermissionsExt as _;
    let (mut volume, server) = Server::fresh();
    let did = server.node_did;
    let key_path = volume.signer.keys.join(did.to_hex());
    let key_bytes = std::fs::read(&key_path).expect("key");
    let mode = std::fs::metadata(&key_path)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "key mode");
    assert!(
        !volume.state.join("node-key").exists(),
        "state dir holds no node-key"
    );
    let clock = server.clock.clone();
    server.stop();
    volume.signer.restart();
    let server = Server::start(&volume.state, volume.signer_admin(), &clock);
    assert_eq!(server.node_did, did, "same DID after restart");
    assert_eq!(
        server.get("/readyz").json()["node_did"],
        did.to_string(),
        "readyz DID"
    );
    assert_eq!(
        std::fs::read(&key_path).expect("key"),
        key_bytes,
        "key unchanged"
    );
}

/// E1.11 with review S02: on a first start (the store names no node yet)
/// an unavailable signer refuses the start and nothing is created in the
/// state directory. Once the store names the node, the controller starts
/// without the signer and `/readyz` answers 503 `degraded` with
/// `signer.reachable = false` (E3b.35a); it recovers when the signer
/// answers again.
#[test]
fn e1_11_removed_key_refuses_start_and_creates_nothing() {
    // First start: no store, signer down.
    let mut volume = Volume::new();
    volume.signer.stop();
    let result = Server::try_start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
    assert!(
        matches!(result, Err(BootError::Signer(_))),
        "first start refused with unavailable signer: {:?}",
        result.err()
    );
    let created = if volume.state.exists() {
        without_sidecars(listing(&volume.state))
            .into_iter()
            .filter(|n| n != "stratum.db")
            .collect()
    } else {
        Vec::new()
    };
    assert!(
        created.is_empty(),
        "first start: nothing but the empty store created: {created:?}"
    );
    assert!(
        !volume.state.join("node-key").exists(),
        "no key generated in state"
    );

    // The store names the node: start degraded, recover later.
    for bound in [false, true] {
        let (mut volume, server) = Server::fresh();
        if bound {
            bind(&server, &volume);
        }
        let did = server.node_did;
        server.stop();
        volume.signer.stop();
        let server = Server::try_start(&volume.state, volume.signer_admin(), &ManualClock::new(T0))
            .unwrap_or_else(|err| panic!("bound={bound}: starts degraded: {err:?}"));
        assert_eq!(server.node_did, did, "bound={bound}: the stored node");
        let ready = server.get("/readyz");
        assert_eq!(ready.status, 503, "bound={bound}: {}", ready.text());
        let body = ready.json();
        assert_eq!(body["status"], "degraded", "bound={bound}");
        assert_eq!(body["signer"]["reachable"], false, "bound={bound}");
        assert_eq!(body["node_did"], did.to_string(), "bound={bound}");
        assert!(
            !volume.state.join("node-key").exists(),
            "bound={bound}: no key generated in state"
        );
        volume.signer.restart();
        let ready = server.get("/readyz");
        assert_eq!(
            ready.json()["signer"]["reachable"],
            true,
            "bound={bound}: {}",
            ready.text()
        );
        if bound {
            assert_eq!(
                ready.status,
                200,
                "bound={bound}: recovered: {}",
                ready.text()
            );
        }
        server.stop();
    }
}

/// E1.11: a signer holding a different node key refuses the start and leaves
/// the state directory untouched.
#[test]
fn e1_11_swapped_key_refuses_start() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    server.stop();
    let other_signer = TestSigner::start(
        volume.dir.path().join("other-keys"),
        volume.dir.path().join("other-admin.sock"),
        volume.dir.path().join("other-app.sock"),
    );
    let before = without_sidecars(listing(&volume.state));
    let result = Server::try_start(
        &volume.state,
        &other_signer.admin_sock,
        &ManualClock::new(T0),
    );
    assert!(
        matches!(result, Err(BootError::NodeDidConflict { .. })),
        "refused with another key: {:?}",
        result.err()
    );
    assert_eq!(
        without_sidecars(listing(&volume.state)),
        before,
        "nothing created"
    );
}

/// E1.11: two controllers started together on one fresh volume end with
/// one key, one DID and one bootstrap token. Since Step 3a the state
/// directory's lock (E3a.18) decides the race: exactly one starts, the other
/// is refused before touching anything, and once the first stops the other
/// starts on the same key.
#[test]
fn e1_11_concurrent_start_agrees_on_one_key() {
    for round in 0..5 {
        let volume = Volume::new();
        let barrier = Barrier::new(2);
        let (a, b) = std::thread::scope(|scope| {
            let start = || {
                barrier.wait();
                Server::try_start(&volume.state, volume.signer_admin(), &ManualClock::new(T0))
            };
            let ta = scope.spawn(start);
            let tb = scope.spawn(start);
            (ta.join().expect("a"), tb.join().expect("b"))
        });
        let (winner, loser) = match (a, b) {
            (Ok(server), Err(err)) | (Err(err), Ok(server)) => (server, err),
            (a, b) => panic!(
                "round {round}: exactly one start must win: {:?} / {:?}",
                a.err(),
                b.err()
            ),
        };
        assert!(
            matches!(loser, BootError::StateLocked(_)),
            "round {round}: the other is refused by the lock: {loser:?}"
        );
        let names = without_sidecars(listing(&volume.state));
        assert_eq!(
            names,
            ["bootstrap-token", "session-ceiling", "stratum.db"],
            "round {round}: one token, one db, the session ceiling, no node-key in state"
        );
        assert_eq!(read_token(&volume.state).len(), 64, "round {round}: token");
        let did = winner.node_did;
        drop(winner);
        let second = Server::start(&volume.state, volume.signer_admin(), &ManualClock::new(T0));
        assert_eq!(second.node_did, did, "round {round}: one DID");
        let claimed = bind(&second, &volume);
        assert_eq!(
            claimed["node_did"],
            did.to_string(),
            "round {round}: claim works"
        );
    }
}

/// Round 3 review X3: `stratumd serve` prints the node DID on its start-up
/// line, so the operator can pin it with `stratum setup --expect-node`.
/// Before the fix the line read only `listening on http://<addr>`.
#[test]
fn x3_serve_prints_the_node_did_at_start() {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Command, Stdio};

    let volume = Volume::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(["serve", "--state-dir"])
        .arg(&volume.state)
        .arg("--signer-admin-socket")
        .arg(volume.signer_admin())
        .args(["--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn stratumd serve");
    let stdout = child.stdout.take().expect("stdout");
    let mut line = String::new();
    let read = BufReader::new(stdout).read_line(&mut line);
    let _ = child.kill();
    let _ = child.wait();
    read.expect("start-up line");
    let store = stratum_store::Store::open(volume.state.join("stratum.db")).expect("store");
    let did = store.node_did().expect("read").expect("node DID recorded");
    assert!(
        line.starts_with("listening on http://127.0.0.1:"),
        "start-up line: {line}"
    );
    assert!(
        line.trim_end().ends_with(&format!(" node {did}")),
        "start-up line names the node DID {did}: {line}"
    );
}
