//! Keystore version 2 on disk: what a crash at each write leaves, and what
//! the signer does with it at the next start (E3b.2), plus the start rules
//! for markers, versions and node keys.
//!
//! A crash cannot be staged from inside the process that writes, so each
//! test builds the directory exactly as a kill at that write leaves it and
//! starts a signer on it. The writes are: (1) the temporary file created
//! and partly written; (2) the temporary complete and synced, not yet
//! renamed; (3) renamed over the record, directory not yet synced (the
//! rename is then visible to the next start or lost with the page cache,
//! so the next start sees the new record or the old one). A real kill of
//! the binary after an answer is in `tests/binary.rs`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use common::{owner, ORIGIN};
use stratum_signer::wire::{CreateKeyRequest, KeyState};
use stratum_signer::{set_recipients, Custody, KeyChange, KeysError};

fn fresh() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = dir.path().join("keys");
    fs::create_dir(&keys).expect("keys");
    fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).expect("mode");
    (dir, keys)
}

fn create(custody: &Custody, installation: &str) -> stratum_node_core::DidNostr {
    custody
        .create_key(&CreateKeyRequest {
            installation: installation.to_owned(),
            owner: owner(1),
            generation: 1,
            origin: ORIGIN.to_owned(),
        })
        .expect("create")
        .pk
}

fn write_private(path: &Path, content: &[u8]) {
    fs::write(path, content).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("mode");
}

fn state_of(custody: &Custody, pk: &stratum_node_core::DidNostr) -> Option<(KeyState, u64)> {
    custody
        .list_keys()
        .keys
        .iter()
        .find(|key| key.pk == *pk)
        .map(|key| (key.state, key.rev))
}

fn temporaries(keys: &Path) -> Vec<String> {
    fs::read_dir(keys)
        .expect("read")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with('.'))
        .collect()
}

/// Sets up a key enabled at revision 2 and returns its record text and the
/// text a disable at revision 3 would write.
fn enabled_key(keys: &Path) -> (stratum_node_core::DidNostr, String, String) {
    let custody = Custody::open(keys).expect("open");
    let pk = create(&custody, "inst-a");
    custody
        .change_key(&pk, KeyChange::Enable, 2)
        .expect("enable");
    let old = fs::read_to_string(keys.join(pk.to_hex())).expect("record");
    let new = old.replace("rev 2\nstate enabled\n", "rev 3\nstate disabled\n");
    assert_ne!(old, new, "the disable changes the record");
    (pk, old, new)
}

#[test]
fn e3b_2_kill_while_writing_the_temporary_leaves_the_old_record() {
    let (_dir, keys) = fresh();
    let (pk, old, new) = enabled_key(&keys);
    write_private(
        &keys.join(".tmp-4242-0011223344556677"),
        &new.as_bytes()[..new.len() / 2],
    );
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(
        state_of(&custody, &pk),
        Some((KeyState::Enabled, 2)),
        "old record in force"
    );
    assert!(
        temporaries(&keys).is_empty(),
        "the torn temporary is removed"
    );
    assert_eq!(
        fs::read_to_string(keys.join(pk.to_hex())).expect("record"),
        old,
        "record intact"
    );
    assert!(custody.list_keys().damaged.is_empty(), "nothing damaged");
}

#[test]
fn e3b_2_kill_before_the_rename_leaves_the_old_record() {
    let (_dir, keys) = fresh();
    let (pk, _old, new) = enabled_key(&keys);
    write_private(&keys.join(".tmp-4242-8899aabbccddeeff"), new.as_bytes());
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(
        state_of(&custody, &pk),
        Some((KeyState::Enabled, 2)),
        "the change never answered never happened"
    );
    assert!(
        temporaries(&keys).is_empty(),
        "the complete temporary is removed"
    );
}

#[test]
fn e3b_2_kill_after_the_rename_leaves_the_new_record_whole() {
    let (_dir, keys) = fresh();
    let (pk, _old, new) = enabled_key(&keys);
    // What the rename leaves: the new record under the key's name.
    write_private(&keys.join(pk.to_hex()), new.as_bytes());
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(
        state_of(&custody, &pk),
        Some((KeyState::Disabled, 3)),
        "key and state agree"
    );
}

#[test]
fn e3b_2_a_torn_record_in_place_is_damaged_and_not_used() {
    let (_dir, keys) = fresh();
    let (pk, old, _new) = enabled_key(&keys);
    // A writer that did not replace whole would leave this; this crate never
    // does, but the signer must still refuse it.
    write_private(&keys.join(pk.to_hex()), &old.as_bytes()[..old.len() - 9]);
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(state_of(&custody, &pk), None, "not loaded");
    assert_eq!(
        custody.list_keys().damaged,
        vec![pk.to_hex()],
        "listed as damaged"
    );
}

#[test]
fn e3b_2_a_record_whose_name_is_not_its_key_is_damaged() {
    let (_dir, keys) = fresh();
    let (pk, old, _new) = enabled_key(&keys);
    let other = owner(5).to_hex();
    write_private(&keys.join(&other), old.as_bytes());
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(
        custody.list_keys().damaged,
        vec![other],
        "the misnamed copy is damaged"
    );
    assert_eq!(
        state_of(&custody, &pk),
        Some((KeyState::Enabled, 2)),
        "the real one is used"
    );
}

#[test]
fn e3b_2_a_record_with_a_wider_mode_or_an_unknown_name_is_damaged() {
    let (_dir, keys) = fresh();
    let (pk, _old, _new) = enabled_key(&keys);
    fs::set_permissions(keys.join(pk.to_hex()), fs::Permissions::from_mode(0o644)).expect("mode");
    write_private(&keys.join("notes.txt"), b"hello");
    let custody = Custody::open(&keys).expect("reopen");
    let mut damaged = custody.list_keys().damaged;
    damaged.sort();
    assert_eq!(
        damaged,
        vec![pk.to_hex(), "notes.txt".to_owned()],
        "both damaged"
    );
}

#[test]
fn a_first_start_makes_the_node_key_then_the_marker() {
    let (_dir, keys) = fresh();
    // The recipients one-off may run before the first start.
    set_recipients(&keys, &[common::fresh_identity().recipient()]).expect("recipients");
    let custody = Custody::open(&keys).expect("first start");
    let node = custody.node_did();
    assert!(keys.join(node.to_hex()).exists(), "node key under its name");
    assert_eq!(
        fs::read_to_string(keys.join("keystore")).expect("marker"),
        "stratum-keystore-dir v2\n",
        "marker"
    );
    let mode = fs::metadata(keys.join(node.to_hex()))
        .expect("stat")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "node key mode");
    drop(custody);
    assert_eq!(
        Custody::open(&keys).expect("second start").node_did(),
        node,
        "same key"
    );
}

#[test]
fn an_unknown_keystore_version_is_refused() {
    let (_dir, keys) = fresh();
    drop(Custody::open(&keys).expect("first start"));
    write_private(&keys.join("keystore"), b"stratum-keystore-dir v3\n");
    assert!(
        matches!(
            Custody::open(&keys),
            Err(KeysError::UnsupportedVersion { found: 3 })
        ),
        "version 3 refused"
    );
}

#[test]
fn two_node_keys_or_none_are_refused() {
    let (_dir, keys) = fresh();
    drop(Custody::open(&keys).expect("first start"));
    let (_other_dir, other_keys) = fresh();
    let other = Custody::open(&other_keys)
        .expect("another keystore")
        .node_did();
    fs::copy(other_keys.join(other.to_hex()), keys.join(other.to_hex())).expect("copy");
    assert!(
        matches!(
            Custody::open(&keys),
            Err(KeysError::MultipleNodeKeys { count: 2 })
        ),
        "two node keys refused"
    );
    let (_dir3, empty_with_marker) = fresh();
    write_private(
        &empty_with_marker.join("keystore"),
        b"stratum-keystore-dir v2\n",
    );
    assert!(
        matches!(
            Custody::open(&empty_with_marker),
            Err(KeysError::NodeKeyMissing)
        ),
        "a marker and no node key is refused, never filled with a new key"
    );
}

#[test]
fn files_without_a_marker_are_refused_unless_they_are_one_node_key() {
    let (_dir, keys) = fresh();
    let custody = Custody::open(&keys).expect("first start");
    let node = custody.node_did();
    let pk = create(&custody, "inst-a");
    drop(custody);
    fs::remove_file(keys.join("keystore")).expect("remove marker");
    assert!(
        matches!(Custody::open(&keys), Err(KeysError::NoMarker)),
        "an interrupted restore is not served"
    );
    fs::remove_file(keys.join(pk.to_hex())).expect("remove app key");
    let custody = Custody::open(&keys).expect("one node key and no marker completes a first start");
    assert_eq!(
        custody.node_did(),
        node,
        "the existing node key, not a new one"
    );
    assert!(keys.join("keystore").exists(), "marker written");
}

fn sign(custody: &Custody, pk: &stratum_node_core::DidNostr) -> Result<String, &'static str> {
    custody
        .sign_nip98(&stratum_signer::wire::Nip98Request {
            pk: *pk,
            lease: common::lease(1),
            method: "GET".to_owned(),
            url: common::pod_url(&owner(1), "reports/"),
            payload_sha256: None,
        })
        .map_err(|refusal| refusal.code)
}

/// A real filesystem refusal (a read-only directory). Root ignores the
/// directory mode, so as root this test cannot make the write fail; it
/// says so on stderr rather than passing silently. The same cases run as
/// any user, with the failure injected at the same write boundaries, in
/// the crate's unit tests `custody::tests::a_failed_disable_fails_closed_*`
/// and `custody::tests::a_failed_destroy_fails_closed_*` (S38).
#[test]
fn e3b_2_a_disable_whose_write_fails_still_stops_signing_and_its_retry_applies() {
    if rustix::process::geteuid().is_root() {
        eprintln!(
            "SKIPPED e3b_2_a_disable_whose_write_fails_still_stops_signing_and_its_retry_applies: \
             running as root, a read-only directory does not stop root's write; the injected-failure \
             unit tests custody::tests::a_failed_disable_fails_closed_without_claiming_the_old_revision \
             and custody::tests::a_failed_destroy_fails_closed_and_its_retry_applies cover this case"
        );
        return;
    }
    let (_dir, keys) = fresh();
    let custody = Custody::open(&keys).expect("open");
    let pk = create(&custody, "inst-a");
    custody
        .change_key(&pk, KeyChange::Enable, 2)
        .expect("enable");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs();
    custody
        .open_window(&pk, common::lease(1), now + 300)
        .expect("window");
    assert!(sign(&custody, &pk).is_ok(), "signs before");

    fs::set_permissions(&keys, fs::Permissions::from_mode(0o500)).expect("read-only dir");
    let failed = custody.change_key(&pk, KeyChange::Disable, 3);
    assert_eq!(
        failed.err().map(|refusal| refusal.status),
        Some(500),
        "the write fails"
    );
    assert_eq!(
        sign(&custody, &pk),
        Err("key_disabled"),
        "but the key stops signing at once"
    );
    let failed = custody.change_key(&pk, KeyChange::Destroy, 4);
    assert_eq!(
        failed.err().map(|refusal| refusal.status),
        Some(500),
        "an unlink that fails"
    );
    assert_eq!(sign(&custody, &pk), Err("key_disabled"), "still refused");

    fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).expect("writable again");
    let retried = custody
        .change_key(&pk, KeyChange::Disable, 3)
        .expect("the retry applies");
    assert_eq!(
        (retried.state, retried.rev),
        (KeyState::Disabled, 3),
        "disabled at 3"
    );
    drop(custody);
    let custody = Custody::open(&keys).expect("restart");
    assert_eq!(
        state_of(&custody, &pk),
        Some((KeyState::Disabled, 3)),
        "on disk after restart"
    );
    custody
        .change_key(&pk, KeyChange::Destroy, 4)
        .expect("destroy retried");
    assert!(!keys.join(pk.to_hex()).exists(), "unlinked");
}

#[test]
fn destroy_unlinks_a_damaged_record_under_its_name() {
    let (_dir, keys) = fresh();
    let (pk, old, _new) = enabled_key(&keys);
    write_private(&keys.join(pk.to_hex()), &old.as_bytes()[..old.len() - 9]);
    let custody = Custody::open(&keys).expect("reopen");
    assert_eq!(custody.list_keys().damaged, vec![pk.to_hex()], "damaged");
    let answer = custody
        .change_key(&pk, KeyChange::Destroy, 9)
        .expect("destroy");
    assert_eq!(answer.state, KeyState::Destroyed, "answered destroyed");
    assert!(!keys.join(pk.to_hex()).exists(), "the damaged file is gone");
    assert!(custody.list_keys().damaged.is_empty(), "no longer listed");
}
