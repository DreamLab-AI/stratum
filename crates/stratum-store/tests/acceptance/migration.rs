//! E2.26 and E3a.23: a Step 1 database opens under the current store and is
//! migrated in one transaction; a newer database is still refused.
//!
//! `tests/fixtures/step1.db` was written by the Step 1 store (schema 1)
//! before the schema changed: node DID, bootstrap token, a challenge, the
//! claim, an activation, one apply and one recorded backup refusal. Git
//! does not keep its `0600` mode, so every test copies it into a private
//! directory first.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use sha2::Digest as _;
use stratum_node_core::Revision;
use stratum_store::{action, Actor, Checkpoint, OpenError, Store, DB_SCHEMA_VERSION};

use crate::common::{fixture, raw, Fixture};

/// SHA-256 of the committed fixture, so a changed fixture is noticed.
const FIXTURE_SHA256: &str = "a14fa5305e8746999e43b0851d712cb0622bf1a357be660635d85d3d261d606c";

/// The fixture's audit tail, as the Step 1 store reported it.
const FIXTURE_CHECKPOINT: &str =
    "6:2056409b9b80f2df49bc237fcf259453587c0c9682f73898cb6ec7ced1771e24";

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/step1.db")
}

/// Copies the fixture into a fresh private directory as a `0600` file.
fn step1_copy() -> Fixture {
    let bytes = std::fs::read(fixture_path()).expect("read fixture");
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    assert_eq!(
        digest, FIXTURE_SHA256,
        "fixture is the one written by Step 1"
    );
    let fx = fixture();
    std::fs::write(&fx.path, &bytes).expect("copy fixture");
    std::fs::set_permissions(&fx.path, std::fs::Permissions::from_mode(0o600))
        .expect("owner-only fixture copy");
    fx
}

fn schema_version(path: &Path) -> i64 {
    raw(path)
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("schema version")
}

fn table_exists(path: &Path, name: &str) -> bool {
    raw(path)
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [name],
            |row| row.get(0),
        )
        .expect("schema query")
}

/// E2.26: the Step 1 file opens, is migrated to the current schema, keeps
/// every Step 1 fact, and gains one `store.migrated` record that extends
/// the Step 1 chain.
#[test]
fn e2_26_step1_database_is_migrated() {
    let fx = step1_copy();
    let checkpoint: Checkpoint = FIXTURE_CHECKPOINT.parse().expect("checkpoint");
    {
        let before = Store::open_read_only(&fx.path).expect("read-only open of a Step 1 file");
        assert_eq!(before.schema_version(), 1, "read-only leaves it at 1");
        assert!(before.members().expect("members").is_empty(), "no members");
        assert_eq!(before.verify_audit().expect("chain"), checkpoint, "tail");
    }
    assert_eq!(schema_version(&fx.path), 1, "read-only did not migrate");

    let store = Store::open(&fx.path).expect("Step 2 opens the Step 1 file");
    assert_eq!(store.schema_version(), DB_SCHEMA_VERSION, "migrated");
    assert_eq!(
        schema_version(&fx.path),
        i64::from(DB_SCHEMA_VERSION),
        "stored"
    );
    assert!(table_exists(&fx.path, "invitation"), "invitation table");
    assert!(table_exists(&fx.path, "member"), "member table");

    assert!(
        store.administrator().expect("admin").is_some(),
        "binding kept"
    );
    assert_eq!(
        store.head_revision().expect("head"),
        Revision::new(2),
        "revisions kept"
    );
    assert_eq!(
        store
            .config_text(Revision::new(2))
            .expect("text")
            .as_deref(),
        Some("# seed\n[node]\nname = \"pod-2\"\n"),
        "exact text kept"
    );
    let tail = store
        .verify_audit_against(checkpoint)
        .expect("the migrated chain extends the Step 1 checkpoint");
    assert_eq!(
        tail.sequence(),
        checkpoint.sequence() + 1,
        "one record added"
    );
    let last = store
        .audit_entries(tail.sequence(), 1)
        .expect("entries")
        .pop()
        .expect("last record");
    assert_eq!(last.record().action(), action::STORE_MIGRATED, "action");
    assert_eq!(last.record().actor(), Actor::System, "actor");
    assert_eq!(
        last.record().detail().get("from").map(String::as_str),
        Some("1"),
        "from"
    );
    assert_eq!(
        last.record().detail().get("to").map(String::as_str),
        Some(DB_SCHEMA_VERSION.to_string().as_str()),
        "to"
    );
    assert!(
        store.members().expect("members").is_empty(),
        "no members yet"
    );
    drop(store);

    let reopened = Store::open(&fx.path).expect("reopen");
    assert_eq!(
        reopened.verify_audit().expect("chain"),
        tail,
        "second open migrates nothing"
    );
}

/// E2.26: the migration is one transaction. A Step 1 file that already
/// holds a table the migration creates fails to open, and is left exactly
/// as it was: still version 1, the colliding table untouched, no audit
/// record added.
#[test]
fn e2_26_failed_migration_changes_nothing() {
    let fx = step1_copy();
    {
        let conn = raw(&fx.path);
        conn.execute_batch("CREATE TABLE member (x INTEGER) STRICT;")
            .expect("plant a colliding table");
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
    }
    let error = Store::open(&fx.path).expect_err("migration must fail");
    assert!(
        matches!(error, OpenError::Database(_)),
        "database error: {error:?}"
    );
    assert_eq!(schema_version(&fx.path), 1, "still version 1");
    assert!(
        !table_exists(&fx.path, "invitation"),
        "no partial migration"
    );
    let count: i64 = raw(&fx.path)
        .query_row("SELECT count(*) FROM audit", [], |row| row.get(0))
        .expect("count");
    assert_eq!(count, 7, "no audit record added");
}

/// E2.26: a database newer than the binary is still refused, by both open
/// paths, and its bytes are unchanged.
#[test]
fn e2_26_newer_database_is_refused_unchanged() {
    let fx = step1_copy();
    drop(Store::open(&fx.path).expect("migrate"));
    let newer = i64::from(DB_SCHEMA_VERSION) + 1;
    {
        let conn = raw(&fx.path);
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            [newer],
        )
        .expect("bump version");
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
    }
    let before = std::fs::read(&fx.path).expect("read");
    let error = Store::open(&fx.path).expect_err("refused");
    assert_eq!(
        error,
        OpenError::UnsupportedSchema {
            found: newer,
            supported: DB_SCHEMA_VERSION
        },
        "typed refusal"
    );
    assert!(
        matches!(
            Store::open_read_only(&fx.path),
            Err(OpenError::UnsupportedSchema { .. })
        ),
        "read-only refuses too"
    );
    assert_eq!(
        std::fs::read(&fx.path).expect("read"),
        before,
        "bytes unchanged"
    );
}

/// A fresh file is created at the current version, with the same tables as
/// a migrated one and no migration record.
#[test]
fn fresh_store_is_current_without_a_migration_record() {
    let fx = fixture();
    let store = Store::open(&fx.path).expect("open");
    assert_eq!(
        schema_version(&fx.path),
        i64::from(DB_SCHEMA_VERSION),
        "current"
    );
    assert!(table_exists(&fx.path, "member"), "member table");
    assert_eq!(
        store.verify_audit().expect("chain").sequence(),
        0,
        "genesis only"
    );
}
