//! Snapshots with `VACUUM INTO` and restore support (E1.15, E1.16).

use stratum_node_core::Revision;
use stratum_store::{Actor, SnapshotError, Store};

use crate::common::{
    admin, at, bound, claim_mutation, event, fixture, issue, prepared, raw, TOKEN,
};

#[test]
fn snapshot_is_a_verifiable_self_contained_copy() {
    let fx = fixture();
    let (store, _) = bound(&fx.path);
    let tail = store.verify_audit().expect("verify");
    let dest = fx.dir.path().join("snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    for suffix in ["-wal", "-shm"] {
        let mut side = dest.as_os_str().to_owned();
        side.push(suffix);
        assert!(
            !std::path::PathBuf::from(side).exists(),
            "no {suffix} file beside the snapshot"
        );
    }
    let snapshot = Store::open_read_only(&dest).expect("open snapshot");
    assert_eq!(snapshot.verify_audit(), Ok(tail), "same audit tail");
    assert_eq!(
        snapshot.verify_audit_against(tail),
        Ok(tail),
        "matches the checkpoint"
    );
    assert_eq!(
        snapshot.node_did().expect("node"),
        store.node_did().expect("node"),
        "node did"
    );
    assert_eq!(
        snapshot.config_text(Revision::new(1)).expect("text"),
        store.config_text(Revision::new(1)).expect("text"),
        "config"
    );
    let mode: String = raw(&dest)
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(mode, "delete", "snapshot uses a rollback journal");
}

#[test]
fn read_only_snapshot_refuses_writes() {
    let fx = fixture();
    let (store, _) = bound(&fx.path);
    let dest = fx.dir.path().join("snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    let before = std::fs::read(&dest).expect("read");
    let mut snapshot = Store::open_read_only(&dest).expect("open");
    let error = snapshot
        .append_audit(
            at(1),
            Actor::System,
            "should.fail",
            &stratum_store::AuditDetail::new(),
        )
        .expect_err("read-only");
    let stratum_store::AppendAuditError::Database(db) = error else {
        panic!("database error expected: {error:?}");
    };
    assert!(db.is_read_only(), "read-only error: {db:?}");
    assert!(snapshot.verify_audit().is_ok(), "still verifies");
    drop(snapshot);
    assert_eq!(
        std::fs::read(&dest).expect("read"),
        before,
        "snapshot bytes unchanged"
    );
}

#[test]
fn existing_destination_is_refused_even_if_empty() {
    let fx = fixture();
    let store = prepared(&fx.path);
    let dest = fx.dir.path().join("taken.db");
    std::fs::write(&dest, b"").expect("empty file");
    assert!(
        matches!(
            store.snapshot_into(&dest),
            Err(SnapshotError::DestinationExists)
        ),
        "empty file refused"
    );
    std::fs::write(&dest, b"keep me").expect("file");
    assert!(
        matches!(
            store.snapshot_into(&dest),
            Err(SnapshotError::DestinationExists)
        ),
        "non-empty file refused"
    );
    assert_eq!(
        std::fs::read(&dest).expect("read"),
        b"keep me",
        "destination untouched"
    );
}

#[test]
fn restore_expires_challenges_and_keeps_the_replay_table() {
    let fx = fixture();
    let mut store = prepared(&fx.path);
    let body = issue(&mut store, 1, admin());
    let mutation = claim_mutation(1, admin(), &body, at(0));
    let first = store
        .claim(&mutation, &body, Some(TOKEN), crate::common::claim_response)
        .expect("claim")
        .into_response();
    let dest = fx.dir.path().join("backup.db");
    store.snapshot_into(&dest).expect("snapshot");
    let checkpoint = store.audit_checkpoint().expect("checkpoint");

    let mut restored = Store::open(&dest).expect("open restored copy");
    restored
        .expire_all_challenges(at(60), Actor::Operator)
        .expect("expire");
    assert_eq!(
        restored.outstanding_challenges(at(60)).expect("count"),
        0,
        "no challenges"
    );
    assert_eq!(
        restored.stored_response(event(1)).expect("replay row"),
        Some(first.clone()),
        "replay table kept"
    );
    let replay = restored
        .claim(&mutation, &body, None, |_| unreachable!("replay"))
        .expect("replay after restore");
    assert_eq!(replay.into_response(), first, "stored result returned");
    assert!(
        restored.verify_audit_against(checkpoint).is_ok(),
        "restored chain extends the backup checkpoint"
    );
}

#[test]
fn snapshot_of_a_fresh_store_verifies() {
    let fx = fixture();
    let store = Store::open(&fx.path).expect("open");
    let dest = fx.dir.path().join("fresh-snapshot.db");
    store.snapshot_into(&dest).expect("snapshot");
    assert_eq!(
        Store::open_read_only(&dest)
            .expect("open")
            .verify_audit()
            .expect("verify")
            .sequence(),
        0,
        "genesis only"
    );
}
