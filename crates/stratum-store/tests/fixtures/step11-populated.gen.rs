//! Writes the populated schema 11 fixture of the schema 12 migration test
//! (`tests/fixtures/step11-populated.db` in the tree that migrates it).
//!
//! Run in a checkout of commit `50a49bc9` (schema 11), with this file added
//! as `tests/acceptance/fixture_gen.rs` and `mod fixture_gen;` in
//! `tests/acceptance/main.rs`:
//!
//! ```text
//! STRATUM_FIXTURE_OUT=/path/step11-populated.db \
//!     cargo test -p stratum-store --test acceptance fixture_gen -- --ignored
//! ```
//!
//! It starts from the populated schema 6 fixture, which the schema 11 store
//! migrates, and adds federation messages in every state that store has.
//! Every row is written by the stores' own transitions; nothing is inserted
//! by hand.

use stratum_node_core::{EventId, FederationDirection};
use stratum_store::{
    InboxCommit, Mutation, NewInboxMessage, NewOutboxMessage, NewPeer, Store, StoredResponse,
};

use crate::common::{admin, at, did};

fn rumor(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

fn signed(event: u8, time: u64) -> Mutation {
    Mutation::new(EventId::from_bytes([event; 32]), admin(), at(time))
}

fn ok() -> StoredResponse {
    StoredResponse::new(200, b"{}".to_vec())
}

#[test]
#[ignore = "writes a fixture file; run by hand with STRATUM_FIXTURE_OUT set"]
fn fixture_gen() {
    let out = std::env::var("STRATUM_FIXTURE_OUT").expect("STRATUM_FIXTURE_OUT");
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("stratum.db");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/step6-populated.db"
        ),
        &path,
    )
    .expect("copy");
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .expect("mode");
    let mut store = Store::open(&path).expect("open at schema 11");
    assert_eq!(store.schema_version(), 11);

    // Two peers more: one that stays, one withdrawn with a message queued.
    let (stays, goes) = (did(0x32), did(0x33));
    for (event, peer) in [(0xc1, stays), (0xc2, goes)] {
        store
            .upsert_federation_peer(
                &signed(event, 5_000),
                &NewPeer {
                    peer,
                    relay_url: "wss://192.0.2.7:7469".to_owned(),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14],
                },
                |_| ok(),
            )
            .expect("peer");
    }
    for (event, byte, peer) in [
        (0xc3, 0xd1, stays),
        (0xc4, 0xd2, stays),
        (0xc5, 0xd3, stays),
        (0xc6, 0xd4, goes),
    ] {
        store
            .queue_federation_message(
                &signed(event, 5_001),
                &NewOutboxMessage {
                    rumor_id: rumor(byte),
                    peer,
                    kind: 14,
                    wrap_json: format!("{{\"wrap\":\"{byte:02x}\"}}"),
                },
                |_| ok(),
            )
            .expect("queue");
    }
    // d1 published, d2 waiting for its retry, d3 untouched, d4 failed.
    store
        .mark_federation_published(&rumor(0xd1), at(5_002))
        .expect("published");
    store
        .record_federation_retry(&rumor(0xd2), "connection refused", at(5_010), at(5_003))
        .expect("retry");
    store
        .withdraw_federation_peer(&signed(0xc7, 5_004), goes, |_| ok())
        .expect("withdraw");
    let received = store
        .commit_federation_inbox(
            &NewInboxMessage {
                sender: stays,
                recipient: did(0x01),
                rumor_id: rumor(0xe1),
                kind: 14,
                content: "a message from before receipts".to_owned(),
                recipient_member: None,
                created_at: at(5_005),
            },
            at(5_005),
        )
        .expect("inbox");
    assert!(matches!(received, InboxCommit::Committed(_)));
    store.verify_audit().expect("chain");
    drop(store);

    let conn = crate::common::raw(&path);
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
        .expect("fold the log in");
    drop(conn);
    std::fs::copy(&path, out).expect("write");
}
