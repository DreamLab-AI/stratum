//! Regression tests for the round-2 cross-vendor review of this crate
//! (`docs/reviews/step-1-code-review-round-2.md`, Part A). Each test names
//! the finding it pins.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use stratum_node_core::{Revision, Sha256Digest};
use stratum_store::{
    action, Actor, AppendAuditError, AuditDetail, AuditError, InvalidActionError, OpenError,
    OperationConflictError, OperationError, SnapshotError, Store, StoredResponse, APPLICATION_ID,
    AUDIT_ENCODING_VERSION, AUDIT_HASH_DOMAIN,
};

use crate::common::{admin, apply_mutation, at, bound, fixture, node, now, other, prepared, raw};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(suffix);
    PathBuf::from(side)
}

/// Every entry in `dir`, by file name, sorted.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect();
    names.sort();
    names
}

/// Flushes the WAL into the main file so a byte comparison of the main file
/// sees every committed change.
fn checkpoint_wal(path: &Path) {
    raw(path)
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("checkpoint");
}

fn chain(prev: &[u8], record: &[u8]) -> Vec<u8> {
    let mut input = AUDIT_HASH_DOMAIN.to_vec();
    input.extend_from_slice(prev);
    input.extend_from_slice(record);
    Sha256Digest::of(&input).as_bytes().to_vec()
}

/// Appends `record` at the end of the chain with raw SQL and a correct hash,
/// so only semantic validation can reject it.
fn append_raw(path: &Path, record: &str) {
    let conn = raw(path);
    let (seq, prev): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT seq, hash FROM audit ORDER BY seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("tail");
    let record = record.replace("SEQ", &(seq + 1).to_string());
    conn.execute(
        "INSERT INTO audit (seq, record, prev_hash, hash) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            seq + 1,
            record.as_bytes(),
            prev,
            chain(&prev, record.as_bytes())
        ],
    )
    .expect("insert forged record");
}

// ----- A2: owner-only files ---------------------------------------------

#[test]
fn a2_database_and_sidecars_are_created_owner_only() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    store.set_node_did_if_absent(node(), now()).expect("write");
    assert_eq!(mode(&fx.path), 0o600, "database mode");
    for suffix in ["-wal", "-shm"] {
        let side = sidecar(&fx.path, suffix);
        assert!(side.exists(), "{suffix} exists while the store is open");
        assert_eq!(mode(&side), 0o600, "{suffix} mode");
    }
}

#[test]
fn a2_snapshot_is_created_owner_only() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let dest = fx.dir.path().join("snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    assert_eq!(mode(&dest), 0o600, "snapshot mode");
}

#[test]
fn a2_open_refuses_a_database_other_users_can_read() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    checkpoint_wal(&fx.path);
    set_mode(&fx.path, 0o644);
    let before = fs::read(&fx.path).expect("read");
    assert_eq!(
        Store::open(&fx.path).expect_err("group/other readable"),
        OpenError::InsecurePermissions { mode: 0o644 },
        "read-write open refuses"
    );
    assert_eq!(
        Store::open_read_only(&fx.path).expect_err("group/other readable"),
        OpenError::InsecurePermissions { mode: 0o644 },
        "read-only open refuses"
    );
    set_mode(&fx.path, 0o620);
    assert_eq!(
        Store::open(&fx.path).expect_err("group writable"),
        OpenError::InsecurePermissions { mode: 0o620 },
        "group write refused"
    );
    assert_eq!(fs::read(&fx.path).expect("read"), before, "file unchanged");
}

#[test]
fn a2_open_refuses_a_sidecar_other_users_can_read() {
    let fx = fixture();
    let store = Store::open(&fx.path).expect("open");
    let wal = sidecar(&fx.path, "-wal");
    assert!(wal.exists(), "wal exists while the first handle is open");
    set_mode(&wal, 0o604);
    assert_eq!(
        Store::open(&fx.path).expect_err("lax wal"),
        OpenError::InsecurePermissions { mode: 0o604 },
        "lax sidecar refused"
    );
    drop(store);
}

#[test]
fn a2_open_refuses_a_symlinked_database() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    let link = fx.dir.path().join("link.db");
    std::os::unix::fs::symlink(&fx.path, &link).expect("symlink");
    assert_eq!(
        Store::open(&link).expect_err("symlink"),
        OpenError::NotRegularFile,
        "symlink refused"
    );
}

// ----- A3: URI-shaped destinations ----------------------------------------

#[test]
fn a3_snapshot_refuses_sqlite_uri_and_special_destinations() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let unique = format!("stratum-a3-{}", std::process::id());
    let uri = format!("file:{unique}.db");
    for dest in [
        uri.as_str(),
        "FILE:upper.db",
        ":memory:",
        "",
        "with\0nul.db",
    ] {
        assert!(
            matches!(
                store.snapshot_into(dest),
                Err(SnapshotError::InvalidDestination)
            ),
            "{dest:?} refused"
        );
    }
    assert!(!Path::new(&uri).exists(), "literal file not created");
    assert!(
        !Path::new(&format!("{unique}.db")).exists(),
        "URI target not created"
    );
}

// ----- A1, A9: private staging, no-replace publication ----------------------

#[test]
fn a1_snapshot_refuses_a_directory_other_users_can_write() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let open_dir = fx.dir.path().join("shared");
    fs::create_dir(&open_dir).expect("mkdir");
    set_mode(&open_dir, 0o777);
    assert!(
        matches!(
            store.snapshot_into(open_dir.join("snapshot.db")),
            Err(SnapshotError::InsecureDirectory)
        ),
        "world-writable directory refused"
    );
    set_mode(&open_dir, 0o1777);
    assert!(
        matches!(
            store.snapshot_into(open_dir.join("snapshot.db")),
            Err(SnapshotError::InsecureDirectory)
        ),
        "sticky world-writable directory refused"
    );
    assert!(listing(&open_dir).is_empty(), "nothing written");
}

#[test]
fn a9_snapshot_leaves_only_the_published_file() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let dir = fx.dir.path().join("out");
    fs::create_dir(&dir).expect("mkdir");
    set_mode(&dir, 0o700);
    let dest = dir.join("snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    assert_eq!(listing(&dir), ["snapshot.db"], "no temporaries left");
    let meta = fs::symlink_metadata(&dest).expect("metadata");
    assert!(meta.file_type().is_file(), "regular file");
    assert_eq!(meta.nlink(), 1, "staging link removed");
    assert!(
        Store::open_read_only(&dest)
            .expect("open")
            .verify_audit()
            .is_ok(),
        "published snapshot verifies"
    );
}

#[test]
fn a9_snapshot_refuses_a_dangling_symlink_destination() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let target = fx.dir.path().join("elsewhere.db");
    let dest = fx.dir.path().join("snapshot.db");
    std::os::unix::fs::symlink(&target, &dest).expect("symlink");
    assert!(
        matches!(
            store.snapshot_into(&dest),
            Err(SnapshotError::DestinationExists)
        ),
        "dangling symlink refused"
    );
    assert!(!target.exists(), "nothing written through the link");
}

// ----- A4, A12: cleanup and read-only handles -----------------------------

#[test]
fn a4_a12_failed_snapshot_keeps_files_it_did_not_create() {
    let fx = fixture();
    drop(prepared(&fx.path));
    let read_only = Store::open_read_only(&fx.path).expect("open read-only");
    let dest = fx.dir.path().join("snap.db");
    let wal = sidecar(&dest, "-wal");
    fs::write(&wal, b"pre-existing sidecar").expect("plant sidecar");
    let before = listing(fx.dir.path());
    assert!(
        matches!(
            read_only.snapshot_into(&dest),
            Err(SnapshotError::ReadOnlyStore)
        ),
        "read-only handle refused before touching the filesystem"
    );
    assert_eq!(
        fs::read(&wal).expect("sidecar survives"),
        b"pre-existing sidecar",
        "sidecar untouched"
    );
    assert_eq!(listing(fx.dir.path()), before, "directory unchanged");
}

// ----- A5: operation replay binds the action ------------------------------

#[test]
fn a5_operation_id_reused_for_another_action_is_a_conflict() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let detail = AuditDetail::new();
    let respond = |_: &stratum_store::Checkpoint| StoredResponse::new(200, b"ok".to_vec());
    store
        .record_operation(
            &apply_mutation(2, admin(), "op-1", b"same-body"),
            "backup.created",
            &detail,
            respond,
        )
        .expect("first");
    assert_eq!(
        store.record_operation(
            &apply_mutation(3, admin(), "op-1", b"same-body"),
            "backup.refused",
            &detail,
            respond,
        ),
        Err(OperationError::OperationConflict(OperationConflictError)),
        "same operation id, body and signer, other action"
    );
    let apply = store.apply_config(
        &apply_mutation(4, admin(), "op-1", b"same-body"),
        Revision::new(1),
        "x = 1\n",
        |_| StoredResponse::new(200, b"applied".to_vec()),
    );
    assert_eq!(
        apply,
        Err(stratum_store::ApplyError::OperationConflict(
            OperationConflictError
        )),
        "an apply cannot replay a recorded operation"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(1),
        "nothing applied"
    );
    // A retry of the same action still replays.
    let retry = store
        .record_operation(
            &apply_mutation(5, admin(), "op-1", b"same-body"),
            "backup.created",
            &detail,
            |_| unreachable!("replay"),
        )
        .expect("retry");
    assert!(retry.is_replayed(), "same action replays");
}

// ----- A7: audit encoding version -----------------------------------------

#[test]
fn a7_unknown_audit_encoding_version_is_refused_unchanged() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    raw(&fx.path)
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'audit_encoding_version'",
            [i64::from(AUDIT_ENCODING_VERSION) + 1],
        )
        .expect("bump");
    checkpoint_wal(&fx.path);
    let before = fs::read(&fx.path).expect("read");
    let expected = OpenError::UnsupportedAuditEncoding {
        found: Some(i64::from(AUDIT_ENCODING_VERSION) + 1),
        supported: AUDIT_ENCODING_VERSION,
    };
    assert_eq!(
        Store::open(&fx.path).expect_err("newer encoding"),
        expected,
        "read-write"
    );
    assert_eq!(
        Store::open_read_only(&fx.path).expect_err("newer encoding"),
        expected,
        "read-only"
    );
    assert_eq!(fs::read(&fx.path).expect("read"), before, "unchanged");

    raw(&fx.path)
        .execute("DELETE FROM meta WHERE key = 'audit_encoding_version'", [])
        .expect("remove");
    checkpoint_wal(&fx.path);
    assert_eq!(
        Store::open(&fx.path).expect_err("missing encoding"),
        OpenError::UnsupportedAuditEncoding {
            found: None,
            supported: AUDIT_ENCODING_VERSION
        },
        "missing version refused"
    );
}

// ----- A8: foreign databases ----------------------------------------------

fn foreign(path: &Path, setup: &str) -> Vec<u8> {
    {
        let conn = rusqlite::Connection::open(path).expect("create foreign file");
        conn.execute_batch(setup).expect("setup");
    }
    set_mode(path, 0o600);
    fs::read(path).expect("read")
}

#[test]
fn a8_foreign_table_named_like_an_internal_one_is_refused() {
    let fx = fixture();
    let before = foreign(
        &fx.path,
        "PRAGMA application_id = 1234; CREATE TABLE sqliteX (a);",
    );
    assert_eq!(
        Store::open(&fx.path).expect_err("foreign"),
        OpenError::NotStratumDatabase,
        "refused"
    );
    assert_eq!(fs::read(&fx.path).expect("read"), before, "unchanged");
}

#[test]
fn a8_empty_database_with_foreign_identity_is_refused() {
    let fx = fixture();
    let before = foreign(&fx.path, "PRAGMA application_id = 4321;");
    assert_eq!(
        Store::open(&fx.path).expect_err("foreign application id"),
        OpenError::NotStratumDatabase,
        "application id refused"
    );
    assert_eq!(fs::read(&fx.path).expect("read"), before, "unchanged");

    let other = fx.dir.path().join("user-version.db");
    let before = foreign(&other, "PRAGMA user_version = 7;");
    assert_eq!(
        Store::open(&other).expect_err("foreign user version"),
        OpenError::NotStratumDatabase,
        "user version refused"
    );
    assert_eq!(fs::read(&other).expect("read"), before, "unchanged");
}

#[test]
fn a8_stratum_application_id_alone_does_not_make_a_store() {
    let fx = fixture();
    let before = foreign(
        &fx.path,
        &format!("PRAGMA application_id = {APPLICATION_ID}; CREATE TABLE t (a);"),
    );
    assert_eq!(
        Store::open(&fx.path).expect_err("no meta"),
        OpenError::NotStratumDatabase,
        "refused"
    );
    assert_eq!(fs::read(&fx.path).expect("read"), before, "unchanged");
}

// ----- A10: audit semantics -----------------------------------------------

#[test]
fn a10_callers_cannot_write_reserved_actions() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    for reserved in [
        action::GENESIS,
        action::NODE_DID_RECORDED,
        action::BOOTSTRAP_TOKEN_INSTALLED,
        action::ADMINISTRATOR_BOUND,
        action::CONFIG_APPLIED,
        action::CONFIG_ACTIVATED,
        action::CHALLENGES_EXPIRED,
    ] {
        assert_eq!(
            store.append_audit(at(1), Actor::System, reserved, &AuditDetail::new()),
            Err(AppendAuditError::InvalidAction(InvalidActionError)),
            "append_audit({reserved})"
        );
        assert_eq!(
            store.record_operation(
                &apply_mutation(9, admin(), "reserved", b"x"),
                reserved,
                &AuditDetail::new(),
                |_| unreachable!("refused"),
            ),
            Err(OperationError::InvalidAction(InvalidActionError)),
            "record_operation({reserved})"
        );
    }
    assert!(store.verify_audit().is_ok(), "chain intact");
}

#[test]
fn a10_verification_rejects_a_wrong_genesis() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    let forged =
        r#"{"v":1,"seq":0,"time":5,"node":null,"actor":"operator","action":"x.y","detail":{}}"#;
    raw(&fx.path)
        .execute(
            "UPDATE audit SET record = ?1, hash = ?2 WHERE seq = 0",
            rusqlite::params![forged.as_bytes(), chain(&[0; 32], forged.as_bytes())],
        )
        .expect("forge genesis");
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.verify_audit(),
        Err(AuditError::Malformed { sequence: 0 }),
        "wrong genesis"
    );
}

#[test]
fn a10_verification_rejects_a_later_genesis_record() {
    let fx = fixture();
    drop(prepared(&fx.path));
    append_raw(
        &fx.path,
        r#"{"v":1,"seq":SEQ,"time":1,"node":null,"actor":"system","action":"store.genesis","detail":{}}"#,
    );
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.verify_audit(),
        Err(AuditError::Malformed { sequence: 3 }),
        "second genesis"
    );
}

#[test]
fn a10_verification_rejects_a_node_change_or_loss() {
    let fx = fixture();
    drop(prepared(&fx.path));
    let copy = fx.dir.path().join("copy.db");
    fs::copy(&fx.path, &copy).expect("copy");
    set_mode(&copy, 0o600);
    append_raw(
        &fx.path,
        &format!(
            r#"{{"v":1,"seq":SEQ,"time":1,"node":"{}","actor":"system","action":"x.y","detail":{{}}}}"#,
            other()
        ),
    );
    assert_eq!(
        Store::open(&fx.path).expect("open").verify_audit(),
        Err(AuditError::Malformed { sequence: 3 }),
        "another node"
    );
    append_raw(
        &copy,
        r#"{"v":1,"seq":SEQ,"time":1,"node":null,"actor":"system","action":"x.y","detail":{}}"#,
    );
    assert_eq!(
        Store::open(&copy).expect("open").verify_audit(),
        Err(AuditError::Malformed { sequence: 3 }),
        "node dropped after it was recorded"
    );
}

#[test]
fn a10_verification_rejects_a_bad_action_name() {
    let fx = fixture();
    drop(prepared(&fx.path));
    append_raw(
        &fx.path,
        &format!(
            r#"{{"v":1,"seq":SEQ,"time":1,"node":"{}","actor":"system","action":"Bad Action","detail":{{}}}}"#,
            node()
        ),
    );
    assert_eq!(
        Store::open(&fx.path).expect("open").verify_audit(),
        Err(AuditError::Malformed { sequence: 3 }),
        "action syntax"
    );
}

// ----- A11: re-signed retries recorded under their event ID ---------------

#[test]
fn a11_resigned_retry_is_recorded_under_its_event_id() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    let first = store
        .apply_config(
            &apply_mutation(2, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            "x = 1\n",
            |_| StoredResponse::new(200, b"applied".to_vec()),
        )
        .expect("apply")
        .into_response();
    let audit_before = store.verify_audit().expect("verify");
    let retry = store
        .apply_config(
            &apply_mutation(3, admin(), "apply-1", b"body-1"),
            Revision::new(1),
            "x = 1\n",
            |_| unreachable!("retry"),
        )
        .expect("retry");
    assert!(retry.is_replayed(), "replayed");
    assert_eq!(
        store
            .stored_response(crate::common::event(3))
            .expect("read"),
        Some(first),
        "retry event recorded"
    );
    assert_eq!(
        store.verify_audit().expect("verify"),
        audit_before,
        "no audit record for the alias"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(2),
        "applied once"
    );
}

// ----- symlinked directories are followed; symlinked files are not --------

#[test]
fn symlinked_parent_directory_is_followed() {
    let fx = fixture();
    let real = fx.dir.path().join("real");
    fs::create_dir(&real).expect("mkdir");
    set_mode(&real, 0o700);
    let link = fx.dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let store = Store::open(link.join("stratum.db")).expect("open via symlinked dir");
    store
        .snapshot_into(link.join("snap.db"))
        .expect("snapshot via symlinked dir");
    Store::open_read_only(link.join("snap.db")).expect("read-only via symlinked dir");
}

// ----- round 3: C-A1, C-A2 -------------------------------------------------

#[test]
fn c_a1_snapshot_refuses_a_directory_others_can_read() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let dir = fx.dir.path().join("readable");
    fs::create_dir(&dir).expect("mkdir");
    for mode in [0o755, 0o750, 0o711] {
        set_mode(&dir, mode);
        assert!(
            matches!(
                store.snapshot_into(dir.join("snapshot.db")),
                Err(SnapshotError::InsecureDirectory)
            ),
            "mode {mode:o} refused"
        );
    }
    assert!(listing(&dir).is_empty(), "nothing written");
    set_mode(&dir, 0o700);
    store
        .snapshot_into(dir.join("snapshot.db"))
        .expect("0700 accepted");
}

#[test]
fn c_a2_snapshot_refuses_an_existing_destination_sidecar() {
    let fx = fixture();
    let store = prepared(&fx.path);
    for suffix in ["-wal", "-shm", "-journal"] {
        let dir = fx.dir.path().join(format!("out{suffix}"));
        fs::create_dir(&dir).expect("mkdir");
        set_mode(&dir, 0o700);
        let leftover = dir.join(format!("snapshot.db{suffix}"));
        fs::write(&leftover, b"leftover").expect("leftover sidecar");
        set_mode(&leftover, 0o644);
        assert!(
            matches!(
                store.snapshot_into(dir.join("snapshot.db")),
                Err(SnapshotError::SidecarExists)
            ),
            "{suffix}: refused"
        );
        assert_eq!(
            listing(&dir),
            [format!("snapshot.db{suffix}")],
            "{suffix}: nothing published, no temporaries left"
        );
        assert_eq!(
            fs::read(&leftover).expect("kept"),
            b"leftover",
            "{suffix}: leftover untouched"
        );
    }
}

// ----- round 3: C-A3 --------------------------------------------------------

/// C-A3: the node DID enters the chain only through one `node.did_recorded`
/// record by `system` whose detail is exactly `{"did": <that DID>}`. Each
/// case appends one correctly hashed record after genesis (or after the
/// real `node.did_recorded`); before the fix the first non-null node was
/// adopted from any record, and `node.did_recorded` itself was not checked.
#[test]
fn c_a3_node_did_is_introduced_only_by_node_did_recorded() {
    let n = node();
    let o = other();
    let fresh_cases = [
        (
            "DID first appears on another action",
            format!(
                r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"system","action":"x.y","detail":{{}}}}"#
            ),
        ),
        (
            "node.did_recorded without a node",
            format!(
                r#"{{"v":1,"seq":SEQ,"time":1,"node":null,"actor":"system","action":"node.did_recorded","detail":{{"did":"{n}"}}}}"#
            ),
        ),
        (
            "node.did_recorded naming another DID in its detail",
            format!(
                r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"system","action":"node.did_recorded","detail":{{"did":"{o}"}}}}"#
            ),
        ),
        (
            "node.did_recorded with extra detail",
            format!(
                r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"system","action":"node.did_recorded","detail":{{"did":"{n}","x":"y"}}}}"#
            ),
        ),
        (
            "node.did_recorded by a non-system actor",
            format!(
                r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"operator","action":"node.did_recorded","detail":{{"did":"{n}"}}}}"#
            ),
        ),
    ];
    for (case, record) in &fresh_cases {
        let fx = fixture();
        drop(Store::open(&fx.path).expect("open"));
        append_raw(&fx.path, record);
        assert_eq!(
            Store::open(&fx.path).expect("open").verify_audit(),
            Err(AuditError::Malformed { sequence: 1 }),
            "{case}"
        );
    }

    let fx = fixture();
    drop(prepared(&fx.path));
    append_raw(
        &fx.path,
        &format!(
            r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"system","action":"node.did_recorded","detail":{{"did":"{n}"}}}}"#
        ),
    );
    assert_eq!(
        Store::open(&fx.path).expect("open").verify_audit(),
        Err(AuditError::Malformed { sequence: 3 }),
        "a second node.did_recorded"
    );

    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    append_raw(
        &fx.path,
        &format!(
            r#"{{"v":1,"seq":SEQ,"time":1,"node":"{n}","actor":"system","action":"node.did_recorded","detail":{{"did":"{n}"}}}}"#
        ),
    );
    assert!(
        Store::open(&fx.path).expect("open").verify_audit().is_ok(),
        "a well-formed introduction verifies"
    );
}
