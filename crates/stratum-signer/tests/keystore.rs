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

// Review round 2, finding B1: the state directory itself must be trusted
// before any key operation, and nothing is created in one that is not.

fn state_dir_with_mode(mode: u32) -> (tempfile::TempDir, std::path::PathBuf) {
    let outer = tempfile::tempdir().expect("tempdir");
    let state = outer.path().join("state");
    fs::create_dir(&state).expect("mkdir state");
    fs::set_permissions(&state, fs::Permissions::from_mode(mode)).expect("chmod state");
    (outer, state)
}

#[test]
fn group_or_world_writable_state_dir_is_refused_and_left_empty() {
    for mode in [0o777, 0o770, 0o730, 0o703, 0o1777] {
        let (_outer, state) = state_dir_with_mode(mode);
        let err = NodeSigner::create_or_load(&state).expect_err("writable state dir");
        assert!(
            matches!(err, KeystoreError::StateDirInsecureMode { mode: m } if m == mode),
            "mode {mode:o}: got {err:?}"
        );
        assert!(listing(&state).is_empty(), "mode {mode:o}: nothing created");
        let err = NodeSigner::load_expecting(&state, &other_did()).expect_err("writable");
        assert!(
            matches!(err, KeystoreError::StateDirInsecureMode { .. }),
            "load_expecting mode {mode:o}: got {err:?}"
        );
    }
}

#[test]
fn group_readable_state_dir_is_accepted() {
    let (_outer, state) = state_dir_with_mode(0o750);
    let did = NodeSigner::create_or_load(&state)
        .expect("0750 has no group or other write")
        .node_did();
    NodeSigner::load_expecting(&state, &did).expect("reload");
}

#[test]
fn symlinked_state_dir_is_refused_with_or_without_trailing_slash() {
    let outer = tempfile::tempdir().expect("tempdir");
    let real = outer.path().join("real");
    fs::create_dir(&real).expect("mkdir");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).expect("chmod");
    let link = outer.path().join("link");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");

    let mut with_slash = link.clone().into_os_string();
    with_slash.push("/");
    for path in [link, with_slash.into()] {
        let err = NodeSigner::create_or_load(&path).expect_err("symlinked state dir");
        assert!(
            matches!(err, KeystoreError::StateDirSymlink),
            "{}: got {err:?}",
            path.display()
        );
    }
    assert!(
        listing(&real).is_empty(),
        "nothing created through the link"
    );
}

#[test]
fn regular_file_as_state_dir_is_refused() {
    let outer = tempfile::tempdir().expect("tempdir");
    let file = outer.path().join("state");
    fs::write(&file, b"").expect("write");
    let err = NodeSigner::create_or_load(&file).expect_err("file as state dir");
    assert!(
        matches!(err, KeystoreError::StateDirNotDirectory),
        "got {err:?}"
    );
}

#[test]
fn install_into_untrusted_state_dir_is_refused() {
    let source = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(source.path()).expect("create");
    let identity: stratum_signer::PqIdentity = {
        use age::secrecy::ExposeSecret as _;
        age::pq::Identity::generate()
            .to_string()
            .expose_secret()
            .parse()
            .expect("identity")
    };
    let archive = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");
    let staged = stratum_signer::import_encrypted(&archive, &identity).expect("import");

    let (_outer, state) = state_dir_with_mode(0o777);
    let err = staged.install_into(&state).expect_err("writable state dir");
    assert!(
        matches!(err, KeystoreError::StateDirInsecureMode { .. }),
        "got {err:?}"
    );
    assert!(listing(&state).is_empty(), "nothing created");
}

// Review round 2, finding B3: the key file is opened without following a
// symlink and without blocking, and checked on the open descriptor.

#[test]
fn fifo_at_keystore_path_is_refused_without_blocking() {
    let dir = tempfile::tempdir().expect("tempdir");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        dir.path().join(KEYSTORE_FILE_NAME),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .expect("mkfifo");
    let path = dir.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = NodeSigner::load_expecting(&path, &other_did()).map(|s| s.node_did());
        let _ = tx.send(outcome);
    });
    let outcome = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("loading a FIFO must not block");
    let err = outcome.expect_err("a FIFO is not a keystore");
    assert!(matches!(err, KeystoreError::NotRegularFile), "got {err:?}");
}

#[test]
fn keystore_hard_link_count_and_content_survive_reload() {
    // A loader that accepts a key leaves exactly the keystore behind and
    // does not rewrite it (B5: loading only syncs, never writes).
    let dir = tempfile::tempdir().expect("tempdir");
    let did = NodeSigner::create_or_load(dir.path())
        .expect("create")
        .node_did();
    let path = dir.path().join(KEYSTORE_FILE_NAME);
    let before = fs::read(&path).expect("read");
    let meta = fs::symlink_metadata(&path).expect("stat");
    assert_eq!(
        std::os::unix::fs::MetadataExt::nlink(&meta),
        1,
        "the temporary link is gone"
    );
    NodeSigner::load_expecting(dir.path(), &did).expect("reload");
    assert_eq!(fs::read(&path).expect("reread"), before, "unchanged");
}
