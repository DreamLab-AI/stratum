//! DR1 to DR3 (`docs/expectations/federation-receipts.md`): a populated
//! schema 11 database opens at schema 12.
//!
//! `tests/fixtures/step11-populated.db` was written by the schema 11 store
//! from the populated schema 6 fixture: what that holds, and federation
//! messages in each of the three states schema 11 has. The program that
//! wrote it is beside it, `step11-populated.gen.rs`.

use stratum_node_core::OutboxState;
use stratum_store::{action, OpenError, Store};

use crate::common::{at, did, raw, Fixture};
use crate::migration_v7::{audit_rows, fixture_copy, rows, schema_version, tables};

/// SHA-256 of the committed fixture, so a changed fixture is noticed.
const STEP11_FIXTURE_SHA256: &str =
    "47ccda5e7fd8356cbc5c70387353d7e913a199a3ba16b1ba8f4698a9c6de89cd";

fn step11_copy() -> Fixture {
    fixture_copy("step11-populated.db", STEP11_FIXTURE_SHA256)
}

/// Every table's name, columns and rows.
fn contents(path: &std::path::Path) -> Vec<(String, Vec<String>, Vec<String>)> {
    tables(path)
        .into_iter()
        .map(|(name, columns)| {
            let rows = rows(path, &name, &columns);
            (name, columns, rows)
        })
        .collect()
}

/// The objects of the schema and the SQL that made each, but for the
/// indexes SQLite makes itself.
fn schema_sql(path: &std::path::Path) -> Vec<(String, String)> {
    raw(path)
        .prepare("SELECT name, sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")
        .expect("prepare")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("schema")
}

fn rumor(byte: &str) -> String {
    byte.repeat(32)
}

#[test]
fn dr1_a_populated_schema_11_store_migrates_with_every_row_as_it_was() {
    let fx = step11_copy();
    assert_eq!(schema_version(&fx.path), 11);
    let before = contents(&fx.path);
    let count = |name: &str| {
        before
            .iter()
            .find(|(table, _, _)| table == name)
            .map_or(0, |(_, _, rows)| rows.len())
    };
    // What the fixture holds, so that a thinner one is noticed.
    for (table, expected) in [
        ("member", 3),
        ("installation", 4),
        ("job", 6),
        ("lease", 4),
        ("federation_peer", 4),
        ("federation_outbox", 6),
        ("federation_inbox", 3),
        ("memory_grant", 3),
    ] {
        assert_eq!(count(table), expected, "{table}");
    }
    let audit_before = audit_rows(&fx.path);

    let store = Store::open(&fx.path).expect("migrates");
    assert_eq!(store.schema_version(), 12);
    assert_eq!(schema_version(&fx.path), 12);
    store.verify_audit().expect("the chain is whole");

    let names: Vec<String> = tables(&fx.path).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        before.iter().map(|(n, _, _)| n.clone()).collect::<Vec<_>>(),
        "no table added and none left behind"
    );
    for (table, columns, rows_before) in &before {
        if table == "meta" || table == "audit" {
            continue;
        }
        assert_eq!(
            &rows(&fx.path, table, columns),
            rows_before,
            "{table}: every row as it was, in every column it had"
        );
    }
    let audit_after = audit_rows(&fx.path);
    assert_eq!(audit_after.len(), audit_before.len() + 1);
    assert_eq!(audit_after[..audit_before.len()], audit_before[..]);
    let entries = store.audit_entries(0, 10_000).expect("entries");
    let last = entries.last().expect("a record").record();
    assert_eq!(last.action(), action::STORE_MIGRATED);
    assert_eq!(last.detail()["from"], "11");
    assert_eq!(last.detail()["to"], "12");

    // Through the store: each message in its state, and no receipt is due
    // for what was committed before.
    let outbox = store.federation_outbox(100).expect("outbox");
    let state = |byte: &str| {
        outbox
            .iter()
            .find(|row| row.rumor_id == rumor(byte))
            .expect("the message")
            .state
    };
    assert_eq!(state("d1"), OutboxState::Published);
    assert_eq!(state("d2"), OutboxState::Queued);
    assert_eq!(state("d3"), OutboxState::Queued);
    assert_eq!(state("d4"), OutboxState::Failed);
    assert_eq!(store.due_federation_receipts(10).expect("due"), []);

    // The migrated schema is the one a new file gets, object by object.
    let fresh = crate::common::fixture();
    drop(Store::open(&fresh.path).expect("a new file"));
    assert_eq!(schema_sql(&fx.path), schema_sql(&fresh.path));
}

/// What the migration is for: the rebuilt table takes the new state and
/// still refuses one it does not know.
#[test]
fn dr1_the_migrated_outbox_takes_committed_and_no_unknown_state() {
    let fx = step11_copy();
    let set = |state: &str| {
        raw(&fx.path).execute(
            "UPDATE federation_outbox SET state = ?1 WHERE rumor_id = ?2",
            [state, &rumor("d1")],
        )
    };
    assert!(set("committed").is_err(), "schema 11 refuses it");
    drop(Store::open(&fx.path).expect("migrates"));
    assert_eq!(set("committed").expect("schema 12 takes it"), 1);
    assert!(set("read").is_err());
}

#[test]
fn dr2_opening_a_schema_12_store_again_writes_nothing() {
    let fx = step11_copy();
    drop(Store::open(&fx.path).expect("migrates"));
    let (once, schema_once) = (contents(&fx.path), schema_sql(&fx.path));
    for _ in 0..2 {
        drop(Store::open(&fx.path).expect("reopens"));
    }
    assert_eq!(contents(&fx.path), once);
    assert_eq!(schema_sql(&fx.path), schema_once);
}

/// The last statement of the migration is made to fail, after the outbox
/// has been rebuilt: the file is still the schema 11 file, and once the
/// cause is gone it migrates.
#[test]
fn dr3_a_migration_that_fails_part_way_leaves_the_schema_11_store() {
    let fx = step11_copy();
    raw(&fx.path)
        .execute_batch("CREATE INDEX federation_inbox_receipt_due ON meta (value);")
        .expect("an index in the way");
    let (before, schema_before) = (contents(&fx.path), schema_sql(&fx.path));
    assert!(matches!(Store::open(&fx.path), Err(OpenError::Database(_))));
    assert_eq!(schema_version(&fx.path), 11);
    assert_eq!(contents(&fx.path), before);
    assert_eq!(schema_sql(&fx.path), schema_before);

    raw(&fx.path)
        .execute_batch("DROP INDEX federation_inbox_receipt_due;")
        .expect("out of the way");
    let store = Store::open(&fx.path).expect("migrates");
    assert_eq!(store.schema_version(), 12);
}

/// A read-only handle reads a schema 11 file as it is.
#[test]
fn a_schema_11_store_is_read_without_migrating_it() {
    let fx = step11_copy();
    let store = Store::open_read_only(&fx.path).expect("read-only");
    assert_eq!(store.schema_version(), 11);
    assert_eq!(store.federation_outbox(100).expect("outbox").len(), 6);
    assert_eq!(store.federation_inbox(100).expect("inbox").len(), 3);
    assert_eq!(store.due_federation_receipts(10).expect("due"), []);
    assert!(store
        .federation_peer(did(0x32))
        .expect("peer")
        .is_some_and(|peer| peer.updated_at == at(5_000)));
    drop(store);
    assert_eq!(schema_version(&fx.path), 11);
}
