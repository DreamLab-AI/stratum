//! The audit chain: encoding, verification and tamper detection on a copied
//! database (E1.14).

use std::path::{Path, PathBuf};

use stratum_node_core::Sha256Digest;
use stratum_store::{
    action, Actor, AppendAuditError, AuditDetail, AuditError, Checkpoint, InvalidActionError,
    Store, AUDIT_HASH_DOMAIN,
};

use crate::common::{at, bound, fixture, node, now, raw, Fixture};

/// A bound store with a few extra records, so the chain has a middle.
fn populated(fx: &Fixture) -> Store {
    let (mut store, _) = bound(&fx.path);
    for i in 0..4u64 {
        store
            .append_audit(
                at(20 + i),
                Actor::System,
                "projection.repaired",
                &AuditDetail::from([("attempt".to_owned(), i.to_string())]),
            )
            .expect("append");
    }
    store
}

/// Copies the store with a snapshot, applies `tamper` to the copy with raw
/// SQL and returns the copy's path.
fn tampered_copy(fx: &Fixture, store: &Store, name: &str, tamper: &str) -> PathBuf {
    let copy = fx.dir.path().join(name);
    store.snapshot_into(&copy).expect("snapshot");
    raw(&copy).execute_batch(tamper).expect("tamper");
    copy
}

fn verify_copy(path: &Path) -> Result<Checkpoint, AuditError> {
    Store::open_read_only(path)
        .expect("open copy")
        .verify_audit()
}

fn chain(prev: &[u8], record: &[u8]) -> Vec<u8> {
    let mut input = AUDIT_HASH_DOMAIN.to_vec();
    input.extend_from_slice(prev);
    input.extend_from_slice(record);
    Sha256Digest::of(&input).as_bytes().to_vec()
}

#[test]
fn record_encoding_and_hash_are_pinned() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    store.set_node_did_if_absent(node(), now()).expect("record");
    let entries = store.audit_entries(0, 2).expect("entries");
    assert_eq!(
        String::from_utf8(entries[0].bytes().to_vec()).expect("utf-8"),
        r#"{"v":1,"seq":0,"time":0,"node":null,"actor":"system","action":"store.genesis","detail":{"schema_version":"1"}}"#,
        "genesis encoding"
    );
    let did = node().to_string();
    assert_eq!(
        String::from_utf8(entries[1].bytes().to_vec()).expect("utf-8"),
        format!(
            r#"{{"v":1,"seq":1,"time":1700000000,"node":"{did}","actor":"system","action":"node.did_recorded","detail":{{"did":"{did}"}}}}"#
        ),
        "node record encoding"
    );
    let genesis_hash = chain(&[0; 32], entries[0].bytes());
    assert_eq!(
        entries[0].hash().as_bytes().to_vec(),
        genesis_hash,
        "genesis hash"
    );
    assert_eq!(
        entries[1].hash().as_bytes().to_vec(),
        chain(&genesis_hash, entries[1].bytes()),
        "second hash chains from the first"
    );
}

#[test]
fn untampered_chain_verifies_against_its_own_checkpoint() {
    let fx = fixture();
    let store = populated(&fx);
    let tail = store.verify_audit().expect("verify");
    assert_eq!(
        store.audit_checkpoint().expect("checkpoint"),
        tail,
        "tail matches"
    );
    assert_eq!(store.verify_audit_against(tail), Ok(tail), "own checkpoint");
    let early = Checkpoint::new(1, store.audit_entries(1, 1).expect("entry")[0].hash());
    assert_eq!(
        store.verify_audit_against(early),
        Ok(tail),
        "earlier checkpoint is a prefix"
    );
}

#[test]
fn edited_record_is_detected() {
    let fx = fixture();
    let store = populated(&fx);
    let copy = tampered_copy(
        &fx,
        &store,
        "edited.db",
        "UPDATE audit SET record = CAST(replace(CAST(record AS TEXT), 'attempt', 'attempX') AS BLOB) WHERE seq = 4",
    );
    assert_eq!(
        verify_copy(&copy),
        Err(AuditError::HashMismatch { sequence: 4 }),
        "edit"
    );
}

#[test]
fn edited_record_with_recomputed_hash_breaks_the_next_link() {
    let fx = fixture();
    let store = populated(&fx);
    let copy = fx.dir.path().join("rehashed.db");
    store.snapshot_into(&copy).expect("snapshot");
    let conn = raw(&copy);
    let (record, prev): (Vec<u8>, Vec<u8>) = conn
        .query_row(
            "SELECT record, prev_hash FROM audit WHERE seq = 4",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row");
    let forged = String::from_utf8(record)
        .expect("utf-8")
        .replace("attempt", "attempX");
    let hash = chain(&prev, forged.as_bytes());
    conn.execute(
        "UPDATE audit SET record = ?1, hash = ?2 WHERE seq = 4",
        rusqlite::params![forged.as_bytes(), hash],
    )
    .expect("forge");
    drop(conn);
    assert_eq!(
        verify_copy(&copy),
        Err(AuditError::BrokenLink { sequence: 5 }),
        "next link"
    );
}

#[test]
fn removed_record_is_detected() {
    let fx = fixture();
    let store = populated(&fx);
    let copy = tampered_copy(&fx, &store, "removed.db", "DELETE FROM audit WHERE seq = 3");
    assert_eq!(
        verify_copy(&copy),
        Err(AuditError::SequenceGap {
            expected: 3,
            found: 4
        }),
        "removal"
    );
}

#[test]
fn reordered_records_are_detected() {
    let fx = fixture();
    let store = populated(&fx);
    // Swap the contents of rows 4 and 5, keeping the row numbers.
    let copy = tampered_copy(
        &fx,
        &store,
        "swapped.db",
        "UPDATE audit SET seq = 1000 WHERE seq = 4;
         UPDATE audit SET seq = 4 WHERE seq = 5;
         UPDATE audit SET seq = 5 WHERE seq = 1000;",
    );
    assert_eq!(
        verify_copy(&copy),
        Err(AuditError::BrokenLink { sequence: 4 }),
        "swap"
    );
}

#[test]
fn renumbered_record_is_detected_even_with_consistent_links() {
    let fx = fixture();
    let store = populated(&fx);
    // Drop the genesis record and shift every row down by one: links stay
    // internally consistent but the first prev hash is not zero and each
    // record's own seq disagrees with its row.
    let copy = tampered_copy(
        &fx,
        &store,
        "shifted.db",
        "DELETE FROM audit WHERE seq = 0; UPDATE audit SET seq = seq - 1;",
    );
    assert_eq!(
        verify_copy(&copy),
        Err(AuditError::BrokenLink { sequence: 0 }),
        "shift"
    );
}

#[test]
fn truncation_is_detected_only_against_a_checkpoint() {
    let fx = fixture();
    let store = populated(&fx);
    let checkpoint = store.audit_checkpoint().expect("checkpoint");
    let copy = tampered_copy(
        &fx,
        &store,
        "truncated.db",
        &format!("DELETE FROM audit WHERE seq = {}", checkpoint.sequence()),
    );
    let copy_store = Store::open_read_only(&copy).expect("open copy");
    assert!(
        copy_store.verify_audit().is_ok(),
        "a shorter chain is internally valid"
    );
    assert_eq!(
        copy_store.verify_audit_against(checkpoint),
        Err(AuditError::Truncated {
            checkpoint: checkpoint.sequence(),
            tail: checkpoint.sequence() - 1
        }),
        "truncation against the checkpoint"
    );
}

#[test]
fn identical_histories_produce_identical_chains() {
    let first = fixture();
    let second = fixture();
    assert_eq!(
        populated(&first).verify_audit(),
        populated(&second).verify_audit(),
        "the encoding is deterministic"
    );
}

#[test]
fn fully_rewritten_chain_verifies_but_diverges_from_a_checkpoint() {
    let fx = fixture();
    let store = populated(&fx);
    let checkpoint = store.audit_checkpoint().expect("checkpoint");
    let copy = fx.dir.path().join("rewritten.db");
    store.snapshot_into(&copy).expect("snapshot");
    // Someone who can rewrite the whole file edits record 4 and recomputes
    // every hash after it.
    let conn = raw(&copy);
    let rows: Vec<(i64, Vec<u8>)> = conn
        .prepare("SELECT seq, record FROM audit ORDER BY seq")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let mut prev = vec![0u8; 32];
    for (seq, record) in rows {
        let record = if seq == 4 {
            String::from_utf8(record)
                .expect("utf-8")
                .replace("attempt", "attempX")
                .into_bytes()
        } else {
            record
        };
        let hash = chain(&prev, &record);
        conn.execute(
            "UPDATE audit SET record = ?1, prev_hash = ?2, hash = ?3 WHERE seq = ?4",
            rusqlite::params![record, prev, hash, seq],
        )
        .expect("rewrite");
        prev = hash;
    }
    drop(conn);
    let rewritten = Store::open_read_only(&copy).expect("open copy");
    assert!(
        rewritten.verify_audit().is_ok(),
        "an unkeyed chain can be rebuilt"
    );
    assert_eq!(
        rewritten.verify_audit_against(checkpoint),
        Err(AuditError::Diverged {
            sequence: checkpoint.sequence()
        }),
        "the external checkpoint exposes it"
    );
}

#[test]
fn append_audit_validates_the_action() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    for bad in ["", "Upper", "has space", &"a".repeat(65)] {
        assert_eq!(
            store.append_audit(now(), Actor::System, bad, &AuditDetail::new()),
            Err(AppendAuditError::InvalidAction(InvalidActionError)),
            "refused: {bad:?}"
        );
    }
    let cp = store
        .append_audit(
            now(),
            Actor::Operator,
            "backup.refused-no_recipient",
            &AuditDetail::new(),
        )
        .expect("append");
    let entry = &store.audit_entries(cp.sequence(), 1).expect("entry")[0];
    assert_eq!(entry.record().actor(), Actor::Operator, "actor");
    assert_eq!(entry.record().time(), now(), "time");
    assert_ne!(entry.record().action(), action::GENESIS, "not genesis");
}

#[test]
fn checkpoint_text_round_trips() {
    let checkpoint = Checkpoint::new(42, Sha256Digest::of(b"tail"));
    let text = checkpoint.to_string();
    assert_eq!(text.parse::<Checkpoint>(), Ok(checkpoint), "round trip");
    for bad in [
        "42",
        ":abcd",
        "x:00",
        &format!("-1:{}", "00".repeat(32)),
        &format!("1:{}", "AB".repeat(32)),
    ] {
        assert!(bad.parse::<Checkpoint>().is_err(), "refused: {bad}");
    }
}
