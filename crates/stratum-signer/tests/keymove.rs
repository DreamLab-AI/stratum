//! `keymove`: a version 1 keystore moved from `state` into `keys` as
//! version 2 (E3b.3), on a fixture made by the version 1 code, with a run
//! after a kill at each step built as the directory that kill leaves.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use stratum_signer::{
    keymove, legacy_key_material, Custody, KeymoveError, KeymoveOutcome, KeysError, KeystoreError,
    KeystoreFormatError, NodeSigner, KEYSTORE_FILE_NAME,
};

struct Fixture {
    _dir: tempfile::TempDir,
    state: std::path::PathBuf,
    keys: std::path::PathBuf,
}

/// A state directory holding a version 1 keystore made by `NodeSigner`, and
/// an empty keys directory.
fn fixture() -> (Fixture, stratum_node_core::DidNostr, Vec<u8>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = dir.path().join("state");
    let keys = dir.path().join("keys");
    for path in [&state, &keys] {
        fs::create_dir(path).expect("mkdir");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("mode");
    }
    let node = NodeSigner::create_or_load(&state)
        .expect("v1 keystore")
        .node_did();
    let bytes = fs::read(state.join(KEYSTORE_FILE_NAME)).expect("v1 bytes");
    (
        Fixture {
            _dir: dir,
            state,
            keys,
        },
        node,
        bytes,
    )
}

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .expect("read")
        .map(|entry| {
            let entry = entry.expect("entry");
            (
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path()).expect("read file"),
            )
        })
        .collect()
}

fn plant(path: &Path, content: &[u8]) {
    fs::write(path, content).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("mode");
}

#[test]
fn e3b_3_moves_a_version_1_keystore_into_keys_as_version_2() {
    let (f, node, bytes) = fixture();
    assert_eq!(
        legacy_key_material(&f.state).expect("list"),
        vec![KEYSTORE_FILE_NAME.to_owned()],
        "before"
    );
    let report = keymove(&f.state, &f.keys).expect("keymove");
    assert_eq!(report.outcome, KeymoveOutcome::Moved { node }, "moved");
    assert!(!f.state.join(KEYSTORE_FILE_NAME).exists(), "source removed");
    assert!(
        legacy_key_material(&f.state).expect("list").is_empty(),
        "no key material left in state"
    );
    assert_eq!(
        fs::read(f.keys.join(node.to_hex())).expect("moved"),
        bytes,
        "byte for byte"
    );
    assert_eq!(
        fs::read_to_string(f.keys.join("keystore")).expect("marker"),
        "stratum-keystore-dir v2\n",
        "marker"
    );
    assert_eq!(
        Custody::open(&f.keys).expect("serves").node_did(),
        node,
        "the signer serves the moved key"
    );
}

#[test]
fn e3b_3_a_second_run_changes_nothing() {
    let (f, node, _) = fixture();
    keymove(&f.state, &f.keys).expect("first run");
    let (state_before, keys_before) = (snapshot(&f.state), snapshot(&f.keys));
    let report = keymove(&f.state, &f.keys).expect("second run");
    assert_eq!(
        report.outcome,
        KeymoveOutcome::AlreadyMoved { node },
        "nothing to do"
    );
    assert_eq!(snapshot(&f.state), state_before, "state unchanged");
    assert_eq!(snapshot(&f.keys), keys_before, "keys unchanged");
}

#[test]
fn e3b_3_both_copies_identical_removes_the_source() {
    // A kill after the copy and before the unlink (with or without the
    // marker written).
    for with_marker in [false, true] {
        let (f, node, bytes) = fixture();
        plant(&f.keys.join(node.to_hex()), &bytes);
        if with_marker {
            plant(&f.keys.join("keystore"), b"stratum-keystore-dir v2\n");
        }
        let report = keymove(&f.state, &f.keys).expect("keymove");
        assert_eq!(
            report.outcome,
            KeymoveOutcome::SourceRemoved { node },
            "marker {with_marker}"
        );
        assert!(
            !f.state.join(KEYSTORE_FILE_NAME).exists(),
            "source removed (marker {with_marker})"
        );
        assert!(
            f.keys.join("keystore").exists(),
            "marker present (marker {with_marker})"
        );
    }
}

#[test]
fn e3b_3_different_copies_fail_and_remove_neither() {
    let (f, _node, bytes) = fixture();
    // The signer was started before keymove and made a node key of its own.
    let minted = Custody::open(&f.keys)
        .expect("a premature first start")
        .node_did();
    let keys_before = snapshot(&f.keys);
    assert!(
        matches!(keymove(&f.state, &f.keys), Err(KeymoveError::Conflict)),
        "conflict"
    );
    assert_eq!(
        fs::read(f.state.join(KEYSTORE_FILE_NAME)).expect("source kept"),
        bytes,
        "source kept"
    );
    assert_eq!(snapshot(&f.keys), keys_before, "destination kept");
    assert!(f.keys.join(minted.to_hex()).exists(), "the other key kept");
}

#[test]
fn e3b_3_leftover_temporary_secrets_are_removed_from_state() {
    let (f, node, _) = fixture();
    plant(
        &f.state.join(".node-key.tmp-77-0011223344556677"),
        b"stratum-keystore v1 secp256k1-bip340\n",
    );
    assert_eq!(
        legacy_key_material(&f.state).expect("list").len(),
        2,
        "key and temporary listed"
    );
    let report = keymove(&f.state, &f.keys).expect("keymove");
    assert_eq!(report.temporaries_removed, 1, "one removed");
    assert!(
        legacy_key_material(&f.state).expect("list").is_empty(),
        "state clean"
    );
    // A temporary planted after the move is removed by a second run.
    plant(&f.state.join(".node-key.tmp-78-8899aabbccddeeff"), b"x");
    let report = keymove(&f.state, &f.keys).expect("second run");
    assert_eq!(
        (report.outcome, report.temporaries_removed),
        (KeymoveOutcome::AlreadyMoved { node }, 1),
        "removed"
    );
}

#[test]
fn e3b_3_a_kill_while_writing_into_keys_is_finished_by_the_next_run() {
    let (f, node, bytes) = fixture();
    plant(&f.keys.join(".tmp-55-0011223344556677"), &bytes[..40]);
    let report = keymove(&f.state, &f.keys).expect("keymove");
    assert_eq!(report.outcome, KeymoveOutcome::Moved { node }, "moved");
    assert!(
        snapshot(&f.keys).keys().all(|name| !name.starts_with('.')),
        "the torn temporary is gone"
    );
}

#[test]
fn e3b_3_unknown_versions_are_refused() {
    let (f, _node, bytes) = fixture();
    let newer = String::from_utf8(bytes)
        .expect("text")
        .replace(" v1 ", " v2 ");
    plant(&f.state.join(KEYSTORE_FILE_NAME), newer.as_bytes());
    assert!(
        matches!(
            keymove(&f.state, &f.keys),
            Err(KeymoveError::State(KeystoreError::Format(
                KeystoreFormatError::UnsupportedVersion { found: 2 }
            )))
        ),
        "a version 2 single-file keystore is not a version 1 one"
    );
    let (f, _node, _) = fixture();
    plant(&f.keys.join("keystore"), b"stratum-keystore-dir v3\n");
    assert!(
        matches!(
            keymove(&f.state, &f.keys),
            Err(KeymoveError::Keys(KeysError::UnsupportedVersion {
                found: 3
            }))
        ),
        "a version 3 keys directory"
    );
    assert!(f.state.join(KEYSTORE_FILE_NAME).exists(), "nothing removed");
}

#[test]
fn e3b_3_nothing_to_move_anywhere_is_an_error() {
    let (f, _node, _) = fixture();
    fs::remove_file(f.state.join(KEYSTORE_FILE_NAME)).expect("remove");
    assert!(
        matches!(keymove(&f.state, &f.keys), Err(KeymoveError::NoKeystore)),
        "no keystore"
    );
}
