//! The node identity record and the bootstrap token.

use std::collections::HashSet;
use std::sync::Barrier;
use std::thread;

use stratum_node_core::Sha256Digest;
use stratum_store::{action, NodeDidRecord, Store, TokenError, TokenInstall};

use crate::common::{admin, bound, did, fixture, now, other, raw, TOKEN};

#[test]
fn node_did_is_recorded_once() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    let first = store
        .set_node_did_if_absent(admin(), now())
        .expect("record");
    assert_eq!(
        first,
        NodeDidRecord::Recorded(admin()),
        "first call records"
    );
    let second = store
        .set_node_did_if_absent(other(), now())
        .expect("record again");
    assert_eq!(
        second,
        NodeDidRecord::AlreadyRecorded(admin()),
        "second call keeps the first"
    );
    assert_eq!(store.node_did().expect("read"), Some(admin()), "read back");
    let entries = store.audit_entries(1, 10).expect("entries");
    assert_eq!(entries.len(), 1, "one identity record");
    assert_eq!(
        entries[0].record().action(),
        action::NODE_DID_RECORDED,
        "action"
    );
    assert_eq!(
        entries[0].record().node(),
        Some(admin()),
        "record carries the node did"
    );
}

#[test]
fn racing_processes_agree_on_one_node_did() {
    let fx = fixture();
    let barrier = Barrier::new(8);
    let results: Vec<NodeDidRecord> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8u8)
            .map(|i| {
                let barrier = &barrier;
                let path = &fx.path;
                scope.spawn(move || {
                    // Open and record race together on a file that does not
                    // exist yet: the first-boot sequence.
                    barrier.wait();
                    let mut store = Store::open(path).expect("open");
                    store
                        .set_node_did_if_absent(did(10 + i), now())
                        .expect("record")
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect()
    });
    let recorded = results
        .iter()
        .filter(|r| matches!(r, NodeDidRecord::Recorded(_)))
        .count();
    assert_eq!(recorded, 1, "exactly one recorder");
    let dids: HashSet<_> = results.iter().map(|r| r.did()).collect();
    assert_eq!(dids.len(), 1, "everyone sees the same did");
}

#[test]
fn token_is_stored_only_as_its_digest() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store
            .install_bootstrap_token(TOKEN, now())
            .expect("install"),
        TokenInstall::Installed,
        "first install"
    );
    assert_eq!(
        store
            .install_bootstrap_token(TOKEN, now())
            .expect("reinstall"),
        TokenInstall::Unchanged,
        "same token again"
    );
    assert!(
        store.has_bootstrap_token().expect("present"),
        "token present"
    );
    drop(store);
    let conn = raw(&fx.path);
    let stored: Vec<u8> = conn
        .query_row("SELECT sha256 FROM bootstrap_token", [], |row| row.get(0))
        .expect("stored digest");
    assert_eq!(
        stored,
        Sha256Digest::of(TOKEN).as_bytes().to_vec(),
        "digest stored"
    );
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("checkpoint");
    drop(conn);
    let bytes = std::fs::read(&fx.path).expect("read file");
    assert!(
        !bytes.windows(TOKEN.len()).any(|w| w == TOKEN),
        "token bytes never reach the file"
    );
}

#[test]
fn token_install_rules() {
    let fx = fixture();
    let mut store = Store::open(&fx.path).expect("open");
    assert_eq!(
        store.install_bootstrap_token(b"short", now()),
        Err(TokenError::TooShort),
        "short token refused"
    );
    store
        .install_bootstrap_token(TOKEN, now())
        .expect("install");
    assert_eq!(
        store
            .install_bootstrap_token(b"a-different-token-of-enough-length", now())
            .expect("replace"),
        TokenInstall::Installed,
        "a new token replaces the old one while unbound"
    );
}

#[test]
fn token_cannot_be_installed_after_binding() {
    let fx = fixture();
    let (mut store, _) = bound(&fx.path);
    assert!(
        !store.has_bootstrap_token().expect("read"),
        "claim consumed the token"
    );
    assert_eq!(
        store.install_bootstrap_token(TOKEN, now()),
        Err(TokenError::AlreadyBound),
        "bootstrap is closed for good"
    );
}
