//! Opening, schema creation and version refusal.

use std::sync::Barrier;
use std::thread;

use stratum_store::{action, OpenError, Store, DB_SCHEMA_VERSION};

use crate::common::{fixture, raw};

#[test]
fn fresh_store_has_only_the_genesis_record() {
    let fx = fixture();
    let store = Store::open(&fx.path).expect("open");
    let checkpoint = store.verify_audit().expect("verify");
    assert_eq!(checkpoint.sequence(), 0, "genesis is sequence 0");
    let entries = store.audit_entries(0, 10).expect("entries");
    assert_eq!(entries.len(), 1, "exactly one record");
    let genesis = &entries[0];
    assert_eq!(genesis.record().action(), action::GENESIS, "genesis action");
    assert_eq!(genesis.record().node(), None, "genesis has no node did");
    assert_eq!(
        genesis.prev_hash().as_bytes(),
        &[0u8; 32],
        "genesis links to zero"
    );
    assert_eq!(store.node_did().expect("node did"), None, "no node did yet");
    assert_eq!(
        store.administrator().expect("admin"),
        None,
        "no administrator"
    );
}

#[test]
fn store_uses_wal_and_records_the_schema_version() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    let conn = raw(&fx.path);
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(mode, "wal", "journal mode");
    let version: i64 = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("version");
    assert_eq!(version, i64::from(DB_SCHEMA_VERSION), "schema version");
}

#[test]
fn reopening_keeps_state_and_adds_no_records() {
    let fx = fixture();
    let first = Store::open(&fx.path)
        .expect("open")
        .verify_audit()
        .expect("verify");
    let second = Store::open(&fx.path)
        .expect("reopen")
        .verify_audit()
        .expect("verify");
    assert_eq!(first, second, "reopen appends nothing");
}

#[test]
fn newer_schema_version_is_refused_and_file_unchanged() {
    let fx = fixture();
    drop(Store::open(&fx.path).expect("open"));
    {
        let conn = raw(&fx.path);
        conn.execute(
            "UPDATE meta SET value = 99 WHERE key = 'schema_version'",
            [],
        )
        .expect("bump version");
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
    }
    let before = std::fs::read(&fx.path).expect("read file");
    let error = Store::open(&fx.path).expect_err("newer version must be refused");
    assert_eq!(
        error,
        OpenError::UnsupportedSchema {
            found: 99,
            supported: DB_SCHEMA_VERSION
        },
        "typed refusal"
    );
    let read_only = Store::open_read_only(&fx.path).expect_err("read-only refuses too");
    assert!(
        matches!(read_only, OpenError::UnsupportedSchema { found: 99, .. }),
        "read-only refusal: {read_only:?}"
    );
    let after = std::fs::read(&fx.path).expect("read file");
    assert_eq!(before, after, "file bytes unchanged");
}

#[test]
fn foreign_sqlite_file_is_refused() {
    let fx = fixture();
    raw(&fx.path)
        .execute("CREATE TABLE notes (body TEXT)", [])
        .expect("foreign table");
    // Owner-only, so the refusal comes from the content, not the mode.
    std::fs::set_permissions(
        &fx.path,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .expect("chmod");
    let error = Store::open(&fx.path).expect_err("foreign file");
    assert_eq!(error, OpenError::NotStratumDatabase, "typed refusal");
}

#[test]
fn read_only_open_of_missing_file_fails_without_creating_it() {
    let fx = fixture();
    assert!(
        Store::open_read_only(&fx.path).is_err(),
        "missing file is an error"
    );
    assert!(!fx.path.exists(), "nothing created");
}

#[test]
fn concurrent_first_opens_create_one_genesis() {
    let fx = fixture();
    let barrier = Barrier::new(8);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                Store::open(&fx.path).expect("concurrent open");
            });
        }
    });
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.verify_audit().expect("verify").sequence(),
        0,
        "one genesis"
    );
}
