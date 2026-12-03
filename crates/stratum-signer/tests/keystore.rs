//! Keystore creation, reload, the expecting mode, races and file refusals
//! (E1.11).

use std::fs;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::{Arc, Barrier};

use stratum_node_core::{DidNostr, NostrSecretKey};
use stratum_signer::{KeystoreError, KeystoreFormatError, NodeSigner, KEYSTORE_FILE_NAME};

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read state dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect();
    names.sort();
    names
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("stat keystore")
        .permissions()
        .mode()
        & 0o7777
}

fn other_did() -> DidNostr {
    NostrSecretKey::from_hex(&"07".repeat(32))
        .expect("valid key")
        .public()
}

#[test]
fn created_file_is_0600_and_reloads_with_the_same_did() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let did = signer.node_did();
    drop(signer);

    let path = dir.path().join(KEYSTORE_FILE_NAME);
    assert_eq!(mode_of(&path), 0o600, "keystore mode");
    assert_eq!(
        listing(dir.path()),
        vec![KEYSTORE_FILE_NAME.to_owned()],
        "only the keystore remains, no temporary"
    );
    let content = fs::read_to_string(&path).expect("read keystore");
    assert!(
        content.starts_with("stratum-keystore v1 secp256k1-bip340\n"),
        "versioned header"
    );

    let again = NodeSigner::create_or_load(dir.path()).expect("reload");
    assert_eq!(again.node_did(), did, "create_or_load reloads the same key");
    let expecting = NodeSigner::load_expecting(dir.path(), &did).expect("load expecting");
    assert_eq!(
        expecting.node_did(),
        did,
        "load_expecting returns the same key"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("reread"),
        content,
        "file unchanged"
    );
}

#[test]
fn load_expecting_missing_fails_and_creates_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = NodeSigner::load_expecting(dir.path(), &other_did()).expect_err("missing");
    assert!(matches!(err, KeystoreError::Missing), "got {err:?}");
    assert!(listing(dir.path()).is_empty(), "nothing was created");
}

#[test]
fn load_expecting_other_key_fails_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let did = NodeSigner::create_or_load(dir.path())
        .expect("create")
        .node_did();
    let path = dir.path().join(KEYSTORE_FILE_NAME);
    let before = fs::read(&path).expect("read");

    let expected = other_did();
    let err = NodeSigner::load_expecting(dir.path(), &expected).expect_err("mismatch");
    match err {
        KeystoreError::KeyMismatch {
            expected: e,
            found: f,
        } => {
            assert_eq!(e, expected, "expected DID reported");
            assert_eq!(f, did, "found DID reported");
        }
        other => panic!("expected KeyMismatch, got {other:?}"),
    }
    assert_eq!(
        listing(dir.path()),
        vec![KEYSTORE_FILE_NAME.to_owned()],
        "no new file"
    );
    assert_eq!(
        fs::read(&path).expect("reread"),
        before,
        "keystore unchanged"
    );
}

#[test]
fn concurrent_create_or_load_yields_one_did() {
    const THREADS: usize = 16;
    for _round in 0..5 {
        let dir = tempfile::tempdir().expect("tempdir");
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let path = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    barrier.wait();
                    NodeSigner::create_or_load(&path)
                        .expect("create_or_load")
                        .node_did()
                })
            })
            .collect();
        let dids: Vec<DidNostr> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread"))
            .collect();
        assert!(
            dids.iter().all(|did| *did == dids[0]),
            "all threads agree on one DID: {dids:?}"
        );
        assert_eq!(
            listing(dir.path()),
            vec![KEYSTORE_FILE_NAME.to_owned()],
            "one keystore and no leftover temporaries"
        );
        let reloaded = NodeSigner::load_expecting(dir.path(), &dids[0]).expect("reload");
        assert_eq!(
            reloaded.node_did(),
            dids[0],
            "the file holds the agreed key"
        );
    }
}

#[test]
fn wide_modes_are_refused() {
    for mode in [0o640, 0o604, 0o644, 0o700, 0o666] {
        let dir = tempfile::tempdir().expect("tempdir");
        let did = NodeSigner::create_or_load(dir.path())
            .expect("create")
            .node_did();
        let path = dir.path().join(KEYSTORE_FILE_NAME);
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("chmod");

        let err = NodeSigner::load_expecting(dir.path(), &did).expect_err("wide mode");
        assert!(
            matches!(err, KeystoreError::InsecureMode { mode: m } if m == mode),
            "mode {mode:o}: got {err:?}"
        );
        let err = NodeSigner::create_or_load(dir.path()).expect_err("wide mode");
        assert!(
            matches!(err, KeystoreError::InsecureMode { .. }),
            "create_or_load mode {mode:o}: got {err:?}"
        );
    }
}

#[test]
fn owner_read_only_is_accepted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let did = NodeSigner::create_or_load(dir.path())
        .expect("create")
        .node_did();
    let path = dir.path().join(KEYSTORE_FILE_NAME);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).expect("chmod");
    let signer = NodeSigner::load_expecting(dir.path(), &did).expect("0400 is narrower than 0600");
    assert_eq!(signer.node_did(), did, "same key");
}

#[test]
fn symlinked_keystore_is_refused() {
    let real = tempfile::tempdir().expect("tempdir");
    let did = NodeSigner::create_or_load(real.path())
        .expect("create")
        .node_did();
    let dir = tempfile::tempdir().expect("tempdir");
    std::os::unix::fs::symlink(
        real.path().join(KEYSTORE_FILE_NAME),
        dir.path().join(KEYSTORE_FILE_NAME),
    )
    .expect("symlink");

    let err = NodeSigner::load_expecting(dir.path(), &did).expect_err("symlink");
    assert!(matches!(err, KeystoreError::Symlink), "got {err:?}");
    let err = NodeSigner::create_or_load(dir.path()).expect_err("symlink");
    assert!(matches!(err, KeystoreError::Symlink), "got {err:?}");
}

#[test]
fn dangling_symlink_is_refused_not_followed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("elsewhere");
    std::os::unix::fs::symlink(&target, dir.path().join(KEYSTORE_FILE_NAME)).expect("symlink");
    let err = NodeSigner::create_or_load(dir.path()).expect_err("dangling symlink");
    assert!(matches!(err, KeystoreError::Symlink), "got {err:?}");
    assert!(!target.exists(), "nothing written through the link");
}

#[test]
fn directory_at_keystore_path_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join(KEYSTORE_FILE_NAME)).expect("mkdir");
    let err = NodeSigner::create_or_load(dir.path()).expect_err("directory");
    assert!(matches!(err, KeystoreError::NotRegularFile), "got {err:?}");
}

fn write_keystore(dir: &Path, content: &str) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join(KEYSTORE_FILE_NAME))
        .expect("create keystore");
    std::io::Write::write_all(&mut file, content.as_bytes()).expect("write");
}

#[test]
fn newer_format_version_is_a_typed_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_keystore(
        dir.path(),
        &format!(
            "stratum-keystore v2 secp256k1-bip340\n{}\n",
            "11".repeat(32)
        ),
    );
    let err = NodeSigner::create_or_load(dir.path()).expect_err("newer version");
    assert!(
        matches!(
            err,
            KeystoreError::Format(KeystoreFormatError::UnsupportedVersion { found: 2 })
        ),
        "got {err:?}"
    );
}

#[test]
fn hand_written_v1_file_loads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hex_key = "11".repeat(32);
    write_keystore(
        dir.path(),
        &format!("stratum-keystore v1 secp256k1-bip340\n{hex_key}\n"),
    );
    let want = NostrSecretKey::from_hex(&hex_key).expect("valid").public();
    let signer = NodeSigner::load_expecting(dir.path(), &want).expect("loads");
    assert_eq!(signer.node_did(), want, "key matches the file");
}

#[test]
fn missing_state_directory_is_an_io_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("absent");
    let err = NodeSigner::create_or_load(&missing).expect_err("no directory");
    assert!(matches!(err, KeystoreError::Io { .. }), "got {err:?}");
    assert!(!missing.exists(), "the directory is not created");
}
