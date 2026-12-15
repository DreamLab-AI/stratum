//! Step 4f, slice 2, SJ66: a schema 7 database opens at schema 8.

use std::os::unix::fs::PermissionsExt;

use stratum_node_core::MissedPolicy;
use stratum_store::{action, Actor, Store, DB_SCHEMA_VERSION};

use crate::catalogue::{hex_id, World};
use crate::common::{back_to_schema_7, did, raw};

/// A schema 7 file holding an active installation, as the slice 1 store
/// wrote it: the current schema with the one table taken away.
fn schema_7() -> (World, std::path::PathBuf) {
    let mut world = World::new();
    world.active_installation(did(20), 20, &hex_id(1), &hex_id(2), did(40));
    let path = world.store.path().to_path_buf();
    (world, path)
}

fn rows(path: &std::path::Path, table: &str) -> Vec<String> {
    let conn = raw(path);
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .expect("prepare");
    let columns = stmt.column_count();
    stmt.query_map([], |row| {
        (0..columns)
            .map(|index| {
                row.get::<_, rusqlite::types::Value>(index)
                    .map(|value| format!("{value:?}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|cells| cells.join("|"))
    })
    .expect("rows")
    .collect::<Result<_, _>>()
    .expect("collect")
}

fn version(path: &std::path::Path) -> i64 {
    raw(path)
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("version")
}

#[test]
fn sj66_a_schema_7_database_opens_at_schema_8_in_one_transaction() {
    let (_world, path) = schema_7();
    back_to_schema_7(&raw(&path));
    assert_eq!(version(&path), 7);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let tables_before: Vec<String> = ["installation", "job", "lease", "application", "member"]
        .iter()
        .map(|t| rows(&path, t).join("\n"))
        .collect();
    let audit_before = rows(&path, "audit");

    // A schema 7 file read-only is still read: its installations list, and
    // it has no secrets to show.
    {
        let old = Store::open_read_only(&path).expect("read-only open of a schema 7 file");
        assert_eq!(old.schema_version(), 7);
        let installations = old.installations().expect("installations");
        assert_eq!(installations.len(), 1);
        assert_eq!(installations[0].missed(), MissedPolicy::RunLatest);
        assert_eq!(
            old.installation_secrets(&hex_id(2)).expect("secrets").len(),
            0
        );
        assert_eq!(old.leases_of_job(&hex_id(1)).expect("leases").len(), 0);
    }
    assert_eq!(version(&path), 7, "read-only did not migrate");

    let store = Store::open(&path).expect("migrates");
    assert_eq!(DB_SCHEMA_VERSION, 11);
    assert_eq!(store.schema_version(), 11);
    assert_eq!(version(&path), 11);
    store.verify_audit().expect("the chain is whole");

    // One store.migrated record, from 7 to 8, after an unchanged chain.
    let audit_after = rows(&path, "audit");
    assert_eq!(audit_after.len(), audit_before.len() + 1);
    assert_eq!(audit_after[..audit_before.len()], audit_before[..]);
    let migrated: Vec<_> = store
        .audit_entries(0, 10_000)
        .expect("entries")
        .into_iter()
        .map(|e| e.record().clone())
        .filter(|r| r.action() == action::STORE_MIGRATED)
        .collect();
    let last = migrated.last().expect("a migration record");
    assert_eq!(last.actor(), Actor::System);
    assert_eq!(last.detail()["from"], "7");
    assert_eq!(last.detail()["to"], "11");

    // The table exists and is empty; every earlier row is as it was.
    assert_eq!(rows(&path, "installation_secret").len(), 0);
    let tables_after: Vec<String> = ["installation", "job", "lease", "application", "member"]
        .iter()
        .map(|t| rows(&path, t).join("\n"))
        .collect();
    // Schema 11 adds two nullable columns, `schedule_floor` and `schedule_hold_noted`, to `installation`.
    assert_eq!(
        tables_after[0].strip_suffix("|Null|Null"),
        Some(tables_before[0].as_str()),
        "installation row kept with new trailing schedule_floor"
    );
    assert_eq!(
        tables_after[1..],
        tables_before[1..],
        "every earlier row as it was"
    );

    // Opening again migrates nothing.
    drop(store);
    let again = Store::open(&path).expect("reopens");
    assert_eq!(
        again.audit_entries(0, 10_000).expect("entries").len(),
        audit_after.len()
    );
}

#[test]
fn sj66_the_table_refuses_a_value_column_and_a_bad_state() {
    let (world, path) = schema_7();
    let conn = raw(&path);
    assert!(conn
        .execute(
            "INSERT INTO installation_secret (installation_id, name, state, updated_at) \
             VALUES (?1, 'a', 'bogus', 1)",
            [hex_id(2)],
        )
        .is_err());
    assert!(conn
        .execute(
            "INSERT INTO installation_secret (installation_id, name, state, event_id, updated_at) \
             VALUES (?1, 'a', 'set', 'short', 1)",
            [hex_id(2)],
        )
        .is_err());
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('installation_secret')")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("columns");
    assert_eq!(
        columns,
        [
            "installation_id",
            "name",
            "state",
            "event_id",
            "set_at",
            "updated_at"
        ],
        "a name, a state and a request identifier: no value, no ciphertext"
    );
    drop(world);
}
