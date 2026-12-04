//! E3a.23: a Step 2 database upgrades in place to schema 3.
//!
//! `tests/fixtures/step2.db` was written by the alpha.2 store (schema 2)
//! through its public API before any Step 3a change: an administrator bound
//! by claim, four members (one `reserved`, one `provisioned`, one `active`,
//! one `cancelled` by an administrator operation), an issued invitation for
//! a fifth key and a revoked one for a sixth. Its audit tail and SHA-256 are
//! pinned below. Git does not keep its `0600` mode, so every test copies it
//! into a private directory first.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::Digest as _;
use stratum_node_core::{EventId, InvitationId, MemberState, Sha256Digest};
use stratum_store::{
    action, Actor, Checkpoint, MemberError, Mutation, OpenError, PurgeProgress, Store,
    DB_SCHEMA_VERSION, MIN_PURGE_GRACE,
};

use crate::common::{admin, at, did, fixture, op, raw, Fixture};

/// SHA-256 of the committed Step 2 fixture.
const FIXTURE_SHA256: &str = "385595c6ddc787713e3ab10c53ac4b5b55707ffc066eb66e644093518b35e713";

/// The fixture's audit tail, as the alpha.2 store reported it.
const FIXTURE_CHECKPOINT: &str =
    "18:4712eca7319062ceb2514b6aaadf785946278485c41a2e5756ac6c2e628f1632";

/// The fixture's cancelled member was cancelled at `T0 + 60`.
const CANCELLED_AT: u64 = 1_700_000_060;

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Copies the Step 2 fixture into a fresh private directory as a `0600`
/// file.
fn step2_copy() -> Fixture {
    let bytes = std::fs::read(fixture_path("step2.db")).expect("read fixture");
    assert_eq!(
        hex::encode(sha2::Sha256::digest(&bytes)),
        FIXTURE_SHA256,
        "fixture is the one written by the alpha.2 store"
    );
    copy_private(&bytes)
}

fn step1_copy() -> Fixture {
    let bytes = std::fs::read(fixture_path("step1.db")).expect("read fixture");
    copy_private(&bytes)
}

fn copy_private(bytes: &[u8]) -> Fixture {
    let fx = fixture();
    std::fs::write(&fx.path, bytes).expect("copy fixture");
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

/// Every schema object's type, name, table and text, by name.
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

/// One audit row exactly as stored: sequence, record, previous hash, hash.
type AuditRow = (i64, Vec<u8>, Vec<u8>, Vec<u8>);

/// Every audit row exactly as stored, by sequence.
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

fn checkpoint_wal(path: &Path) {
    raw(path)
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("checkpoint");
}

/// Review R53: every column the migration carries, not a sample.
fn assert_columns_carried(old: &stratum_store::Member, new: &stratum_store::Member) {
    assert_eq!(old.invitation(), new.invitation(), "invitation kept");
    assert_eq!(old.operation_id(), new.operation_id(), "operation kept");
    assert_eq!(old.pod_url(), new.pod_url(), "pod URL kept");
    assert_eq!(old.reserved_at(), new.reserved_at(), "times kept");
    assert_eq!(old.provisioned_at(), new.provisioned_at(), "times kept");
    assert_eq!(old.activated_at(), new.activated_at(), "times kept");
    assert_eq!(old.cancelled_at(), new.cancelled_at(), "times kept");
    assert_eq!(old.last_error(), new.last_error(), "last error kept");
}

/// Review R09: the Step 2 membership records, the first `count` records,
/// carry no generation, are not rewritten, and read as generation 1.
fn assert_step2_records_read_as_generation_one(store: &Store, count: usize) {
    let entries = store.audit_entries(0, count).expect("entries");
    let mut membership = 0;
    for entry in &entries {
        let record = entry.record();
        let name = record.action();
        if name.starts_with("member.") || name.starts_with("invitation.") {
            membership += 1;
            assert!(
                !record.detail().contains_key("generation"),
                "{name}: stored without a generation"
            );
            assert_eq!(record.generation(), Some(1), "{name}: read as 1");
        } else {
            assert_eq!(record.generation(), None, "{name}: not membership");
        }
    }
    assert!(
        membership >= 6,
        "the fixture's membership records were read"
    );
}

/// E3a.23: every member keeps its state and gains generation 1; the
/// cancelled one gets `purge_not_before` from its cancellation time plus
/// the grace given; Step 2 audit records are kept byte for byte and one
/// `store.migrated` record extends the chain from the pre-migration
/// checkpoint.
#[expect(
    clippy::too_many_lines,
    reason = "checks every migrated column and audit record"
)]
#[test]
fn e3a_23_step2_database_is_migrated() {
    let fx = step2_copy();
    let checkpoint: Checkpoint = FIXTURE_CHECKPOINT.parse().expect("checkpoint");
    let before_members = {
        let old = Store::open_read_only(&fx.path).expect("read-only open of a Step 2 file");
        assert_eq!(old.schema_version(), 2, "read as version 2");
        assert_eq!(old.verify_audit().expect("chain"), checkpoint, "tail");
        old.members().expect("members")
    };
    assert_eq!(schema_version(&fx.path), 2, "read-only did not migrate");
    let audit_before = audit_rows(&fx.path);

    let grace = Duration::from_secs(7 * 86_400);
    let store = Store::open_with_grace(&fx.path, grace).expect("migrate");
    assert_eq!(store.schema_version(), DB_SCHEMA_VERSION, "current");
    assert_eq!(
        schema_version(&fx.path),
        i64::from(DB_SCHEMA_VERSION),
        "stored current version"
    );

    let after = store.members().expect("members");
    assert_eq!(after.len(), 4, "four members");
    let states: Vec<MemberState> = after.iter().map(stratum_store::Member::state).collect();
    for state in [
        MemberState::Reserved,
        MemberState::Provisioned,
        MemberState::Active,
        MemberState::Cancelled,
    ] {
        assert!(states.contains(&state), "a {state} member survives");
    }
    assert_eq!(before_members.len(), after.len(), "same members");
    for (old, new) in before_members.iter().zip(&after) {
        assert_eq!(old.did(), new.did(), "same order");
        assert_eq!(old.state(), new.state(), "{}: state kept", new.did());
        assert_columns_carried(old, new);
        assert_eq!(new.generation(), 1, "generation 1");
        assert_eq!(new.suspension(), 0, "never suspended");
        assert!(!new.over_quota(), "not over quota");
        assert_eq!(new.purge(), PurgeProgress::NotStarted, "no purge");
        let expected = (new.state() == MemberState::Cancelled)
            .then(|| stratum_node_core::UnixTime::from_secs(CANCELLED_AT + grace.as_secs()));
        assert_eq!(
            new.purge_not_before(),
            expected,
            "{}: purge_not_before",
            new.state()
        );
    }
    for invitation in store.invitations().expect("invitations") {
        assert_eq!(
            invitation.generation(),
            1,
            "every old invitation admits generation 1"
        );
    }

    let audit_after = audit_rows(&fx.path);
    assert_eq!(
        &audit_after[..audit_before.len()],
        &audit_before[..],
        "Step 2 audit records unchanged byte for byte"
    );
    assert_step2_records_read_as_generation_one(&store, audit_before.len());
    let tail = store
        .verify_audit_against(checkpoint)
        .expect("the chain extends the Step 2 checkpoint");
    assert_eq!(
        tail.sequence(),
        checkpoint.sequence() + 1,
        "one record added"
    );
    let last = store
        .audit_entries(tail.sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(last.record().action(), action::STORE_MIGRATED, "action");
    assert_eq!(last.record().actor(), Actor::System, "actor");
    let detail = last.record().detail();
    assert_eq!(detail.get("from").map(String::as_str), Some("2"), "from");
    assert_eq!(
        detail.get("to").map(String::as_str),
        Some(DB_SCHEMA_VERSION.to_string().as_str()),
        "to"
    );
    assert_eq!(
        detail.get("cancelled_grace_secs").map(String::as_str),
        Some("604800"),
        "grace recorded"
    );
    drop(store);

    // A second open changes nothing.
    let schema = schema_text(&fx.path);
    let reopened = Store::open(&fx.path).expect("reopen");
    assert_eq!(
        reopened.verify_audit().expect("chain"),
        tail,
        "no new record"
    );
    assert_eq!(schema_text(&fx.path), schema, "schema unchanged");
    assert_eq!(
        reopened.members().expect("members"),
        after,
        "members unchanged"
    );
}

/// The 120 second floor applies to the migration's grace too.
#[test]
fn e3a_23_migration_grace_has_the_floor() {
    let fx = step2_copy();
    let store = Store::open_with_grace(&fx.path, Duration::ZERO).expect("migrate");
    let cancelled = store
        .members()
        .expect("members")
        .into_iter()
        .find(|m| m.state() == MemberState::Cancelled)
        .expect("a cancelled member");
    assert_eq!(
        cancelled.purge_not_before(),
        Some(stratum_node_core::UnixTime::from_secs(
            CANCELLED_AT + MIN_PURGE_GRACE.as_secs()
        )),
        "floored at 120 s"
    );
}

/// E3a.23: fresh, Step 1 and Step 2 files reach the identical schema.
#[test]
fn e3a_23_fresh_step1_and_step2_files_have_one_schema() {
    let fresh = fixture();
    drop(Store::open(&fresh.path).expect("fresh"));
    let one = step1_copy();
    drop(Store::open(&one.path).expect("from version 1"));
    let two = step2_copy();
    drop(Store::open(&two.path).expect("from version 2"));
    let expected = schema_text(&fresh.path);
    assert!(
        expected.iter().any(|(_, name, _, _)| name == "member"),
        "member table present"
    );
    assert!(
        !expected.iter().any(|(_, name, _, _)| name == "member_v2"),
        "no leftover table"
    );
    assert_eq!(schema_text(&one.path), expected, "Step 1 file");
    assert_eq!(schema_text(&two.path), expected, "Step 2 file");
    for path in [&fresh.path, &one.path, &two.path] {
        assert_eq!(
            schema_version(path),
            i64::from(DB_SCHEMA_VERSION),
            "current version"
        );
    }
    let one_store = Store::open(&one.path).expect("reopen");
    let last = one_store
        .audit_entries(one_store.verify_audit().expect("chain").sequence(), 1)
        .expect("entries")
        .pop()
        .expect("record");
    let current = DB_SCHEMA_VERSION.to_string();
    assert_eq!(
        (
            last.record().action(),
            last.record().detail().get("from").map(String::as_str),
            last.record().detail().get("to").map(String::as_str),
        ),
        (action::STORE_MIGRATED, Some("1"), Some(current.as_str())),
        "one record for the whole chain from version 1"
    );
}

/// One table's rows, each row's values in column order, sorted.
type TableRows = (String, Vec<Vec<rusqlite::types::Value>>);

/// Every row of every table, by table name: the whole content of the
/// file, member data included.
fn all_rows(path: &Path) -> Vec<TableRows> {
    let conn = raw(path);
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("names");
    names
        .into_iter()
        .map(|name| {
            let mut statement = conn
                .prepare(&format!("SELECT * FROM \"{name}\""))
                .expect("prepare");
            let columns = statement.column_count();
            let mut rows: Vec<Vec<rusqlite::types::Value>> = statement
                .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            rows.sort_by_key(|row| format!("{row:?}"));
            (name, rows)
        })
        .collect()
}

/// Opens a file expected to fail migration and checks it is untouched:
/// version, schema, and every row of every table (review R53).
fn assert_migration_rolls_back(fx: &Fixture, what: &str) {
    checkpoint_wal(&fx.path);
    let schema = schema_text(&fx.path);
    let audit = audit_rows(&fx.path);
    let rows = all_rows(&fx.path);
    assert!(
        rows.iter()
            .any(|(name, rows)| name == "member" && rows.len() == 4),
        "{what}: the four members are compared"
    );
    let error = Store::open(&fx.path).expect_err(what);
    assert!(
        matches!(error, OpenError::Database(_)),
        "{what}: database error: {error:?}"
    );
    assert_eq!(schema_version(&fx.path), 2, "{what}: still version 2");
    assert_eq!(schema_text(&fx.path), schema, "{what}: schema unchanged");
    assert_eq!(audit_rows(&fx.path), audit, "{what}: audit unchanged");
    assert_eq!(all_rows(&fx.path), rows, "{what}: every table unchanged");
}

/// E3a.23: a failure during the copy rolls everything back. A Step 2 row
/// the version 3 constraints refuse (a cancelled member with no
/// cancellation time) makes the copy fail.
#[test]
fn e3a_23_failure_during_the_copy_rolls_back() {
    let fx = step2_copy();
    raw(&fx.path)
        .execute(
            "UPDATE member SET cancelled_at = NULL WHERE state = 'cancelled'",
            [],
        )
        .expect("plant a row the new constraints refuse");
    assert_migration_rolls_back(&fx, "copy failure");
}

/// E3a.23: a failure at the version update rolls everything back, the
/// rebuilt member table included.
#[test]
fn e3a_23_failure_at_the_version_update_rolls_back() {
    let fx = step2_copy();
    raw(&fx.path)
        .execute_batch(
            "CREATE TRIGGER refuse_version BEFORE UPDATE ON meta \
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .expect("plant a trigger");
    assert_migration_rolls_back(&fx, "version update failure");
}

/// A read-only handle on a Step 2 file reads it as it is.
#[test]
fn a_step2_file_reads_read_only_as_generation_one() {
    let fx = step2_copy();
    let store = Store::open_read_only(&fx.path).expect("read-only");
    assert_eq!(store.schema_version(), 2, "version 2");
    let members = store.members().expect("members");
    assert_eq!(members.len(), 4, "four members");
    assert!(members.iter().all(|m| m.generation() == 1), "generation 1");
    let cancelled = store
        .member(did(23))
        .expect("read")
        .expect("the cancelled member");
    assert_eq!(cancelled.state(), MemberState::Cancelled, "cancelled");
    assert_eq!(
        cancelled.purge_not_before(),
        None,
        "no stored grace before migration"
    );
    assert_eq!(
        store
            .invitation(InvitationId::from_bytes([24; 16]))
            .expect("read")
            .expect("issued invitation")
            .generation(),
        1,
        "invitation generation 1"
    );
    assert_eq!(store.slots_used().expect("count"), 3, "three hold a slot");
    drop(store);
    assert_eq!(schema_version(&fx.path), 2, "unchanged");
}

/// A Step 2 cancel retried after the upgrade is a conflict, not a replay:
/// the operation is now bound to the member's generation under a new
/// fingerprint tag.
#[test]
fn a_step2_operation_retried_after_the_upgrade_is_a_conflict() {
    let fx = step2_copy();
    let mut store = Store::open(&fx.path).expect("migrate");
    // The fixture cancelled did(23) with operation "cancel-23", body
    // "cancel-23", at T0 + 60.
    let retry = Mutation::new(EventId::from_bytes([0x77; 32]), admin(), at(80))
        .with_operation_id(op("cancel-23"))
        .with_request_sha256(Sha256Digest::of(b"cancel-23"));
    assert!(
        matches!(
            store.cancel_member(&retry, did(23), Duration::ZERO, |_| unreachable!(
                "no execution"
            )),
            Err(MemberError::OperationConflict(_))
        ),
        "conflict"
    );
}

/// The newest supported version is `DB_SCHEMA_VERSION`; a file one newer is
/// refused by both open paths and left unchanged (the downgrade direction, D48).
#[test]
fn e3a_23_a_newer_file_is_refused_unchanged() {
    let fx = step2_copy();
    drop(Store::open(&fx.path).expect("migrate"));
    let newer = i64::from(DB_SCHEMA_VERSION) + 1;
    raw(&fx.path)
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            [newer],
        )
        .expect("bump");
    checkpoint_wal(&fx.path);
    let bytes = std::fs::read(&fx.path).expect("read");
    assert_eq!(
        Store::open(&fx.path).expect_err("refused"),
        OpenError::UnsupportedSchema {
            found: newer,
            supported: DB_SCHEMA_VERSION
        },
        "read-write"
    );
    assert!(
        matches!(
            Store::open_read_only(&fx.path),
            Err(OpenError::UnsupportedSchema { found, .. }) if found == newer
        ),
        "read-only"
    );
    assert_eq!(std::fs::read(&fx.path).expect("read"), bytes, "unchanged");
}
