//! E3b.31: Step 3a, Step 2 and Step 1 databases upgrade in place to the same
//! schema version 4 a fresh database has, with rollback on failure, idempotent
//! second open, audit chain continuity from a pre-migration checkpoint, and
//! all seven version 4 tables created in 3b-1.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use sha2::Digest as _;
use stratum_node_core::MemberState;
use stratum_store::{action, Actor, Checkpoint, OpenError, Store, DB_SCHEMA_VERSION};

use crate::common::{fixture, raw, Fixture};

/// SHA-256 of the committed Step 3a fixture (`tests/fixtures/step3.db`).
const STEP3_FIXTURE_SHA256: &str =
    "bce8493ae47c71c92fa1ac14892ea297dfb82e1137153f511fbbc6a4a2f2a858";

/// Audit tail of the committed Step 3a fixture.
const STEP3_FIXTURE_CHECKPOINT: &str =
    "20:73c0738aba65ae77825b2a28867f58be130daefc0053ef36c6e485f7c8183758";

/// The seven tables introduced by schema version 4.
const V4_TABLES: [&str; 7] = [
    "application",
    "installation",
    "grant_record",
    "app_key",
    "job",
    "lease",
    "workspace_slot",
];

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn copy_private(bytes: &[u8]) -> Fixture {
    let fx = fixture();
    std::fs::write(&fx.path, bytes).expect("copy fixture");
    std::fs::set_permissions(&fx.path, std::fs::Permissions::from_mode(0o600))
        .expect("owner-only fixture copy");
    fx
}

fn step3_copy() -> Fixture {
    let bytes = std::fs::read(fixture_path("step3.db")).expect("read step3 fixture");
    assert_eq!(
        hex::encode(sha2::Sha256::digest(&bytes)),
        STEP3_FIXTURE_SHA256,
        "fixture is the committed Step 3a database"
    );
    copy_private(&bytes)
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

fn schema_text(path: &Path) -> Vec<(String, String, String, Option<String>)> {
    let conn = raw(path);
    let mut statement = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name")
        .expect("prepare");
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

type AuditRow = (i64, Vec<u8>, Vec<u8>, Vec<u8>);

fn audit_rows(path: &Path) -> Vec<AuditRow> {
    let conn = raw(path);
    let mut statement = conn
        .prepare("SELECT seq, record, prev_hash, hash FROM audit ORDER BY seq")
        .expect("prepare");
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// E3b.31: a Step 3a database migrates to schema 4 in place, keeps every
/// member and audit byte unchanged, appends one `store.migrated` record
/// extending the pre-migration checkpoint, and a second open changes nothing.
#[test]
fn e3b_31_step3a_database_migrates_in_place_to_version_4() {
    let fx = step3_copy();
    let checkpoint: Checkpoint = STEP3_FIXTURE_CHECKPOINT.parse().expect("checkpoint");
    let before_members = {
        let ro = Store::open_read_only(&fx.path).expect("read-only open of Step 3a file");
        assert_eq!(ro.schema_version(), 3, "read as version 3");
        assert_eq!(ro.verify_audit().expect("chain"), checkpoint, "tail");
        assert!(
            ro.app_keys().expect("no app_key table yet").is_empty(),
            "empty"
        );
        assert!(
            ro.directory_app_keys().expect("empty").is_empty(),
            "directory app_keys empty on v3"
        );
        ro.members().expect("members")
    };
    assert_eq!(schema_version(&fx.path), 3, "read-only did not migrate");
    let audit_before = audit_rows(&fx.path);

    let store = Store::open(&fx.path).expect("migrate Step 3a to current");
    assert_eq!(store.schema_version(), DB_SCHEMA_VERSION, "current schema");
    assert_eq!(
        schema_version(&fx.path),
        i64::from(DB_SCHEMA_VERSION),
        "stored current version"
    );

    let after_members = store.members().expect("members");
    assert_eq!(after_members, before_members, "members preserved exactly");
    assert!(
        after_members
            .iter()
            .any(|m| m.state() == MemberState::Suspended),
        "suspended member kept"
    );

    let audit_after = audit_rows(&fx.path);
    assert_eq!(
        &audit_after[..audit_before.len()],
        &audit_before[..],
        "Step 3a audit records unchanged byte for byte"
    );
    let tail = store
        .verify_audit_against(checkpoint)
        .expect("migrated chain extends Step 3a checkpoint");
    assert_eq!(
        tail.sequence(),
        checkpoint.sequence() + 1,
        "one record appended"
    );
    let last = store
        .audit_entries(tail.sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::STORE_MIGRATED, "action");
    assert_eq!(last.record().actor(), Actor::System, "actor");
    assert_eq!(
        last.record().detail().get("from").map(String::as_str),
        Some("3"),
        "from 3"
    );
    let current = DB_SCHEMA_VERSION.to_string();
    assert_eq!(
        last.record().detail().get("to").map(String::as_str),
        Some(current.as_str()),
        "to current"
    );
    drop(store);

    // Second open changes nothing.
    let schema = schema_text(&fx.path);
    let reopened = Store::open(&fx.path).expect("reopen");
    assert_eq!(
        reopened.verify_audit().expect("chain"),
        tail,
        "no new audit record"
    );
    assert_eq!(schema_text(&fx.path), schema, "schema unchanged");
    assert_eq!(
        reopened.members().expect("members"),
        after_members,
        "members unchanged"
    );
}

/// E3b.31: fresh, Step 1, Step 2 and Step 3a databases all reach the identical
/// version 4 schema containing all seven Step 3b tables.
#[test]
fn e3b_31_fresh_step1_step2_and_step3a_have_identical_v4_schema() {
    let fresh = fixture();
    drop(Store::open(&fresh.path).expect("fresh"));

    let one = copy_private(&std::fs::read(fixture_path("step1.db")).expect("step1"));
    drop(Store::open(&one.path).expect("step1 -> v4"));

    let two = copy_private(&std::fs::read(fixture_path("step2.db")).expect("step2"));
    drop(Store::open(&two.path).expect("step2 -> v4"));

    let three = step3_copy();
    drop(Store::open(&three.path).expect("step3 -> v4"));

    let expected = schema_text(&fresh.path);
    for table in V4_TABLES {
        assert!(
            expected
                .iter()
                .any(|(kind, name, _, _)| kind == "table" && name == table),
            "version 4 table {table} present"
        );
    }
    assert_eq!(schema_text(&one.path), expected, "Step 1 == fresh");
    assert_eq!(schema_text(&two.path), expected, "Step 2 == fresh");
    assert_eq!(schema_text(&three.path), expected, "Step 3a == fresh");
    for path in [&fresh.path, &one.path, &two.path, &three.path] {
        assert_eq!(
            schema_version(path),
            i64::from(DB_SCHEMA_VERSION),
            "current version"
        );
    }
}

/// E3b.31: a failure mid-migration from Step 3a rolls back completely, leaving
/// schema version 3, tables and audit untouched.
#[test]
fn e3b_31_failed_v3_to_v4_migration_rolls_back() {
    let fx = step3_copy();
    // Plant a colliding table that MIGRATION_V4 tries to create.
    raw(&fx.path)
        .execute_batch("CREATE TABLE app_key (x INTEGER) STRICT;")
        .expect("plant collision");
    let schema = schema_text(&fx.path);
    let audit = audit_rows(&fx.path);

    let err = Store::open(&fx.path).expect_err("migration must fail");
    assert!(
        matches!(err, OpenError::Database(_)),
        "database error: {err:?}"
    );
    assert_eq!(schema_version(&fx.path), 3, "still version 3");
    assert_eq!(schema_text(&fx.path), schema, "schema rolled back");
    assert_eq!(audit_rows(&fx.path), audit, "audit unchanged");
}
