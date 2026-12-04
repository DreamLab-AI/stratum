//! E1.11: node key custody across restarts and concurrent starts.

use std::sync::Barrier;

use stratum_controller::{BootError, ManualClock};
use stratum_signer::KeystoreError;

use crate::common::{bind, listing, read_token, Server, Volume, OTHER_HEX, T0};

fn without_sidecars(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter(|n| !n.ends_with("-wal") && !n.ends_with("-shm"))
        .collect()
}

/// E1.11: the key is 0600 and the DID survives restart.
#[test]
fn e1_11_restart_keeps_the_node_did() {
    use std::os::unix::fs::PermissionsExt as _;
    let (volume, server) = Server::fresh();
    let did = server.node_did;
    let key_bytes = std::fs::read(volume.state.join("node-key")).expect("key");
    let mode = std::fs::metadata(volume.state.join("node-key"))
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "key mode");
    let clock = server.clock.clone();
    server.stop();
    let server = Server::start(&volume.state, &clock);
    assert_eq!(server.node_did, did, "same DID after restart");
    assert_eq!(
        server.get("/readyz").json()["node_did"],
        did.to_string(),
        "readyz DID"
    );
    assert_eq!(
        std::fs::read(volume.state.join("node-key")).expect("key"),
        key_bytes,
        "key unchanged"
    );
}

/// E1.11: a removed key refuses the start and generates nothing.
#[test]
fn e1_11_removed_key_refuses_start_and_creates_nothing() {
    for bound in [false, true] {
        let (volume, server) = Server::fresh();
        if bound {
            bind(&server, &volume);
        }
        server.stop();
        std::fs::remove_file(volume.state.join("node-key")).expect("remove key");
        let before = without_sidecars(listing(&volume.state));
        let result = Server::try_start(&volume.state, &ManualClock::new(T0));
        assert!(
            matches!(result, Err(BootError::Keystore(KeystoreError::Missing))),
            "bound={bound}: refused with a missing key: {:?}",
            result.err()
        );
        assert_eq!(
            without_sidecars(listing(&volume.state)),
            before,
            "bound={bound}: nothing created"
        );
        assert!(
            !volume.state.join("node-key").exists(),
            "bound={bound}: no key generated"
        );
    }
}

/// E1.11: a swapped key refuses the start and is left untouched.
#[test]
fn e1_11_swapped_key_refuses_start() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    server.stop();
    let path = volume.state.join("node-key");
    std::fs::remove_file(&path).expect("remove key");
    let swapped = format!("stratum-keystore v1 secp256k1-bip340\n{OTHER_HEX}\n");
    crate::common::write_0600(&path, &swapped);
    let before = without_sidecars(listing(&volume.state));
    let result = Server::try_start(&volume.state, &ManualClock::new(T0));
    assert!(
        matches!(
            result,
            Err(BootError::Keystore(KeystoreError::KeyMismatch { .. }))
        ),
        "refused with another key: {:?}",
        result.err()
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("key"),
        swapped,
        "swapped key untouched"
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
                Server::try_start(&volume.state, &ManualClock::new(T0))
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
            ["bootstrap-token", "node-key", "stratum.db"],
            "round {round}: one key, one token, no temporaries"
        );
        assert_eq!(read_token(&volume.state).len(), 64, "round {round}: token");
        let did = winner.node_did;
        drop(winner);
        let second = Server::start(&volume.state, &ManualClock::new(T0));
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
