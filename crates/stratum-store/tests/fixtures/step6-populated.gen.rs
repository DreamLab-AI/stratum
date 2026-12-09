//! Writes the populated schema 6 fixture of Step 4f's migration test
//! (`tests/fixtures/step6-populated.db` in the tree that migrates it).
//!
//! Run in a checkout of `0.1.0-alpha.12` (commit `2f5663a`), with this
//! file added as `tests/acceptance/fixture_gen.rs` and `mod fixture_gen;`
//! in `tests/acceptance/main.rs`:
//!
//! ```text
//! STRATUM_FIXTURE_OUT=/path/step6-populated.db \
//!     cargo test -p stratum-store --test acceptance fixture_gen -- --ignored
//! ```
//!
//! Every row is written by the alpha.12 store's own transitions; nothing
//! is inserted by hand.

use stratum_node_core::{
    FederationDirection, Sha256Digest, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_store::{
    Actor, InboxCommit, JobResult, NewInboxMessage, NewJob, NewMemoryGrant, NewOutboxMessage,
    NewPeer, ResultKind, StoredResponse,
};

use crate::app_keys::admit_active_member;
use crate::catalogue::{claim, hex_id, ok, suspend, World};
use crate::common::{admin, at, did};

fn rumor(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

#[test]
#[ignore = "writes a fixture file; run by hand with STRATUM_FIXTURE_OUT set"]
#[allow(clippy::too_many_lines)]
fn fixture_gen() {
    let out = std::env::var("STRATUM_FIXTURE_OUT").expect("STRATUM_FIXTURE_OUT");
    let mut world = World::new();
    let (alice, bob) = (did(20), did(21));
    let app = hex_id(1);

    // Alice: an active interval installation (2), one she withdraws (3)
    // and one still waiting for consent (4). Bob: an active one (5).
    world.active_installation(alice, 20, &app, &hex_id(2), did(40));
    world.active_installation(alice, 20, &app, &hex_id(3), did(41));
    world.install(alice, &hex_id(4), &app, did(42));
    world.active_installation(bob, 21, &app, &hex_id(5), did(43));
    // Carol is admitted and has nothing.
    admit_active_member(&mut world.store, did(22), 22);

    let job = |installation: u32, id: u32, period: u64| NewJob {
        id: hex_id(id),
        installation: hex_id(installation),
        period,
    };
    let generation = world
        .store
        .member(alice)
        .expect("read")
        .expect("alice")
        .generation();

    // Installation 2: period 0 skipped by the scheduler, period 1
    // succeeded, period 2 running under a started lease, period 3 pending
    // behind it (alpha.12 queued it).
    world
        .store
        .skip_periods(&[job(2, 10, 0)], generation, at(400))
        .expect("skip");
    for (id, period, time) in [(11, 1, 700), (12, 2, 1_000), (13, 3, 1_300)] {
        world
            .store
            .create_job(&job(2, id, period), generation, Actor::System, at(time))
            .expect("job");
    }
    let done = world
        .store
        .claim_lease(&hex_id(11), &claim(hex_id(50), at(701)))
        .expect("claim");
    world
        .store
        .start_lease(done.id(), "stratum-job-50", at(702))
        .expect("start");
    world
        .store
        .record_result(
            done.id(),
            &JobResult {
                outcome: ResultKind::Created,
                resource: Some(format!("/pods/{}/reports/x-1.json", alice.to_hex())),
                sha256: Some([3; 32]),
                length: Some(42),
            },
            [9; 32],
            at(710),
            &["reports/"],
            |_| b"{}".to_vec(),
        )
        .expect("result");
    let running = world
        .store
        .claim_lease(&hex_id(12), &claim(hex_id(51), at(1_301)))
        .expect("claim");
    world
        .store
        .start_lease(running.id(), "stratum-job-51", at(1_302))
        .expect("start");

    // Installation 3: a job that ran out its lease, then the withdrawal.
    world
        .store
        .create_job(&job(3, 14, 1), generation, Actor::System, at(700))
        .expect("job");
    world
        .store
        .claim_lease(&hex_id(14), &claim(hex_id(52), at(701)))
        .expect("claim");
    world
        .store
        .expire_lease(
            &hex_id(52),
            stratum_store::ExpiryCause::ClaimLost {
                container_started: false,
            },
            at(760),
        )
        .expect("expire");
    let withdraw = world.mutation(alice, "withdraw-3", "w", at(1_310));
    world
        .store
        .withdraw_installation(&withdraw, &hex_id(3), ok)
        .expect("withdraw");

    // Installation 5: a claimed lease, revoked when Bob is suspended.
    let bob_generation = world
        .store
        .member(bob)
        .expect("read")
        .expect("bob")
        .generation();
    world
        .store
        .create_job(&job(5, 15, 1), bob_generation, Actor::System, at(700))
        .expect("job");
    world
        .store
        .claim_lease(&hex_id(15), &claim(hex_id(53), at(1_303)))
        .expect("claim");
    suspend(&mut world, bob, "suspend-bob", at(1_320));

    // Federation: one peer trusted for messages and memory, one withdrawn.
    let (peer, gone) = (did(0x30), did(0x31));
    for (n, which) in [(1_u8, peer), (2, gone)] {
        let mutation = world.mutation(admin(), &format!("peer-{n}"), "p", at(1_330));
        world
            .store
            .upsert_federation_peer(
                &mutation,
                &NewPeer {
                    peer: which,
                    relay_url: format!("wss://relay{n}.stratum.example:7469"),
                    directions: FederationDirection::Both,
                    allowed_kinds: vec![14, MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND],
                },
                |_| StoredResponse::new(200, b"{}".to_vec()),
            )
            .expect("trust the peer");
    }

    // Memory grants: Alice grants, then grants again (the first is
    // replaced); Carol grants to the peer that is then withdrawn.
    let grant = |grantee, peer, namespaces: &[&str]| NewMemoryGrant {
        peer,
        grantee,
        namespaces: namespaces.iter().map(|&name| name.to_owned()).collect(),
        expires_at: at(100_000),
        authorization: "Nostr dGVzdA==".to_owned(),
        request_body: r#"{"test":true}"#.to_owned(),
    };
    for (n, grantor, new) in [
        (1_u8, alice, grant(did(0x50), peer, &["notes"])),
        (2, alice, grant(did(0x50), peer, &["notes", "recipes"])),
        (3, did(22), grant(did(0x51), gone, &["journal"])),
    ] {
        let mutation = world.mutation(grantor, &format!("grant-{n}"), "g", at(1_340));
        world
            .store
            .create_memory_grant(&mutation, &new, |_| StoredResponse::new(201, b"{}".to_vec()))
            .expect("grant");
    }
    let withdraw = world.mutation(admin(), "peer-withdraw", "p", at(1_350));
    world
        .store
        .withdraw_federation_peer(&withdraw, gone, |_| {
            StoredResponse::new(200, b"{}".to_vec())
        })
        .expect("withdraw the second peer");

    // Messages: one queued by the node, one a member's memory request
    // (with its pending row), and two received.
    world
        .store
        .queue_federation_system_message(
            Actor::System,
            &NewOutboxMessage {
                rumor_id: rumor(0xa1),
                peer,
                kind: MEMORY_ANSWER_KIND,
                wrap_json: r#"{"kind":1059}"#.to_owned(),
            },
            at(1_360),
        )
        .expect("queue an answer");
    let ask = world.mutation(alice, "memory-ask", "m", at(1_361));
    world
        .store
        .queue_memory_remote_request(
            &ask,
            &NewOutboxMessage {
                rumor_id: rumor(0xf1),
                peer,
                kind: MEMORY_REQUEST_KIND,
                wrap_json: r#"{"kind":1059}"#.to_owned(),
            },
            |entry| StoredResponse::new(202, entry.rumor_id.as_bytes().to_vec()),
        )
        .expect("queue a request");
    for (byte, kind, content) in [(0xb1_u8, 14_u16, "hello"), (0xb2, MEMORY_ANSWER_KIND, "{}")] {
        let committed = world
            .store
            .commit_federation_inbox(
                &NewInboxMessage {
                    sender: peer,
                    recipient: did(6),
                    rumor_id: rumor(byte),
                    kind,
                    content: content.to_owned(),
                    recipient_member: None,
                    created_at: at(1_362),
                },
                at(1_363),
            )
            .expect("commit");
        assert!(matches!(committed, InboxCommit::Committed(_)), "received");
    }

    world.store.verify_audit().expect("audit chain valid");
    assert_eq!(world.store.schema_version(), 6, "an alpha.12 store");
    let path = world.store.path().to_path_buf();
    let _ = Sha256Digest::of(b"");
    // Fold the write-ahead log in, so the one file is the whole store.
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
        conn.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))
            .ok();
    }
    drop(world.store);
    {
        let conn = rusqlite::Connection::open(&path).expect("open");
        conn.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))
            .expect("leave WAL so no sidecar file is needed");
    }
    std::fs::copy(&path, &out).expect("copy the fixture out");
}
