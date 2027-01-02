//! Delivery receipts (D07; `docs/expectations/federation-receipts.md`), the
//! store's half of DR7 to DR13 and DR16.

use std::collections::BTreeMap;

use stratum_node_core::{
    DidNostr, EventId, FederationDirection, OutboxState, DEFAULT_FEDERATION_KIND,
    FEDERATION_RECEIPT_KIND, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};
use stratum_store::{
    action, DueReceipt, FederationError, InboxCommit, Mutation, NewInboxMessage, NewOutboxMessage,
    NewPeer, OutboxEntry, ReceiptCommit, Store,
};

use crate::catalogue::{ok, World};
use crate::common::{admin, at, did, node};

const KINDS: [u16; 2] = [DEFAULT_FEDERATION_KIND, FEDERATION_RECEIPT_KIND];

fn rumor(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

/// A signed administrator request. The harness has used the first event IDs,
/// so the last byte sets these apart.
fn signed(event: u8, time: u64) -> Mutation {
    let mut id = [event; 32];
    id[31] = 0x5a;
    Mutation::new(EventId::from_bytes(id), admin(), at(time))
}

fn trust(
    store: &mut Store,
    event: u8,
    peer: DidNostr,
    directions: FederationDirection,
    kinds: &[u16],
) {
    store
        .upsert_federation_peer(
            &signed(event, 100),
            &NewPeer {
                peer,
                relay_url: "wss://192.0.2.1:7469".to_owned(),
                directions,
                allowed_kinds: kinds.to_vec(),
            },
            ok,
        )
        .expect("peer");
}

fn withdraw(store: &mut Store, event: u8, peer: DidNostr) {
    store
        .withdraw_federation_peer(&signed(event, 150), peer, ok)
        .expect("withdraw");
}

/// Queues the message `rumor(byte)` for `peer`.
fn queue(store: &mut Store, byte: u8, peer: DidNostr) -> String {
    store
        .queue_federation_message(
            &signed(byte, 110),
            &NewOutboxMessage {
                rumor_id: rumor(byte),
                peer,
                kind: DEFAULT_FEDERATION_KIND,
                wrap_json: "{}".to_owned(),
            },
            ok,
        )
        .expect("queue");
    rumor(byte)
}

/// Queues the message and marks it accepted by the relay.
fn publish(store: &mut Store, byte: u8, peer: DidNostr) -> String {
    let id = queue(store, byte, peer);
    store
        .mark_federation_published(&id, at(111))
        .expect("published");
    id
}

fn message(byte: u8, sender: DidNostr, kind: u16) -> NewInboxMessage {
    NewInboxMessage {
        sender,
        recipient: node(),
        rumor_id: rumor(byte),
        kind,
        content: "hello".to_owned(),
        recipient_member: None,
        created_at: at(119),
    }
}

fn receive(store: &mut Store, byte: u8, sender: DidNostr, kind: u16) -> InboxCommit {
    store
        .commit_federation_inbox(&message(byte, sender, kind), at(120))
        .expect("commit")
}

fn due(store: &Store) -> Vec<DueReceipt> {
    store.due_federation_receipts(100).expect("due")
}

fn receipt(byte: u8, peer: DidNostr) -> NewOutboxMessage {
    NewOutboxMessage {
        rumor_id: rumor(byte),
        peer,
        kind: FEDERATION_RECEIPT_KIND,
        wrap_json: "{}".to_owned(),
    }
}

fn row(store: &Store, id: &str) -> OutboxEntry {
    store
        .federation_outbox(1_000)
        .expect("outbox")
        .into_iter()
        .find(|row| row.rumor_id == id)
        .expect("the message")
}

fn records(store: &Store, action: &str) -> Vec<BTreeMap<String, String>> {
    store
        .audit_entries(0, 10_000)
        .expect("entries")
        .iter()
        .filter(|entry| entry.record().action() == action)
        .map(|entry| entry.record().detail().clone().into_iter().collect())
        .collect()
}

/// Everything a receipt could change: every outbox row and the number of
/// audit records.
fn snapshot(store: &Store) -> (Vec<OutboxEntry>, usize) {
    (
        store.federation_outbox(1_000).expect("outbox"),
        store.audit_entries(0, 10_000).expect("entries").len(),
    )
}

/// `sender`'s receipt for `id` leaves the store exactly as it was.
fn assert_no_effect(store: &mut Store, sender: DidNostr, id: Option<&str>, why: &str) {
    let before = snapshot(store);
    assert_eq!(
        store
            .accept_federation_receipt(sender, id, at(200))
            .expect("accept"),
        ReceiptCommit::Unchanged,
        "{why}"
    );
    assert_eq!(snapshot(store), before, "{why}");
}

#[test]
fn dr7_dr8_dr9_only_the_recipients_receipt_for_a_waiting_message_counts_and_only_once() {
    let mut world = World::new();
    let store = &mut world.store;
    let (peer, other) = (did(0x30), did(0x31));
    trust(store, 1, peer, FederationDirection::Both, &KINDS);
    trust(store, 2, other, FederationDirection::Both, &KINDS);
    let sent = publish(store, 0xa1, peer);
    let second = publish(store, 0xa2, peer);

    assert_no_effect(store, other, Some(&sent), "another peer's receipt");
    assert_no_effect(store, peer, Some(&rumor(0xee)), "an unknown message");
    assert_no_effect(store, peer, None, "no message named");

    let taken = store
        .accept_federation_receipt(peer, Some(&sent), at(200))
        .expect("accept");
    let ReceiptCommit::Committed(entry) = taken else {
        panic!("positive control: the recipient's receipt counts: {taken:?}");
    };
    assert_eq!(entry.state, OutboxState::Committed);
    assert_eq!(entry.updated_at, at(200));
    assert!(entry.relay_ok);
    let committed = records(store, action::FEDERATION_MESSAGE_COMMITTED);
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0]["peer"], peer.to_string());
    assert_eq!(committed[0]["rumor_id"], sent);
    assert_eq!(
        row(store, &second).state,
        OutboxState::Published,
        "it alone"
    );

    assert_no_effect(store, peer, Some(&sent), "the same receipt again");
    store.verify_audit().expect("chain");
}

#[test]
fn dr10_a_receipt_before_the_relays_answer_counts_and_the_answer_is_still_recorded() {
    let mut world = World::new();
    let store = &mut world.store;
    let peer = did(0x30);
    trust(store, 1, peer, FederationDirection::Both, &KINDS);
    let id = queue(store, 0xa1, peer);
    assert!(matches!(
        store
            .accept_federation_receipt(peer, Some(&id), at(200))
            .expect("accept"),
        ReceiptCommit::Committed(_)
    ));
    assert!(!store.federation_message_is_sendable(&id).expect("read"));
    assert_eq!(
        store
            .record_federation_retry(&id, "timed out", at(300), at(201))
            .expect("retry"),
        None,
        "a failed attempt does not put it back"
    );

    let answered = store
        .mark_federation_published(&id, at(202))
        .expect("mark")
        .expect("recorded");
    assert_eq!(answered.state, OutboxState::Committed);
    assert!(answered.relay_ok);
    assert_eq!(answered.attempts, 1);
    assert_eq!(
        records(store, action::FEDERATION_MESSAGE_DELIVERED).len(),
        1
    );
    assert_eq!(
        store.mark_federation_published(&id, at(203)).expect("mark"),
        None,
        "once"
    );
}

#[test]
fn dr10_a_receipt_for_a_cancelled_or_pruned_message_changes_nothing() {
    let mut world = World::new();
    let store = &mut world.store;
    let peer = did(0x30);
    trust(store, 1, peer, FederationDirection::Both, &KINDS);
    let cancelled = queue(store, 0xa1, peer);
    withdraw(store, 2, peer);
    trust(store, 3, peer, FederationDirection::Both, &KINDS);
    assert_no_effect(store, peer, Some(&cancelled), "cancelled");
    assert_eq!(row(store, &cancelled).state, OutboxState::Failed);

    let pruned = publish(store, 0xa2, peer);
    store.prune_federation(at(10_000), 100).expect("prune");
    assert_no_effect(store, peer, Some(&pruned), "pruned");
}

#[test]
fn dr11_a_receipt_from_a_peer_that_may_not_send_one_is_refused() {
    let mut world = World::new();
    let store = &mut world.store;
    let peer = did(0x30);
    let refused = |store: &mut Store, id: &str, expected: &str| {
        let before = snapshot(store);
        assert_eq!(
            store
                .accept_federation_receipt(peer, Some(id), at(200))
                .expect("accept"),
            ReceiptCommit::Rejected {
                reason: match expected {
                    "unknown_peer" => "unknown_peer",
                    "kind_not_allowed" => "kind_not_allowed",
                    "direction_not_allowed" => "direction_not_allowed",
                    _ => "peer_withdrawn",
                }
            }
        );
        assert_eq!(snapshot(store), before, "{expected}");
    };
    refused(store, &rumor(0xa1), "unknown_peer");
    trust(
        store,
        1,
        peer,
        FederationDirection::Both,
        &[DEFAULT_FEDERATION_KIND],
    );
    let id = publish(store, 0xa1, peer);
    refused(store, &id, "kind_not_allowed");
    trust(store, 2, peer, FederationDirection::Outbound, &KINDS);
    refused(store, &id, "direction_not_allowed");
    withdraw(store, 3, peer);
    refused(store, &id, "peer_withdrawn");
    trust(store, 4, peer, FederationDirection::Both, &KINDS);
    assert!(
        matches!(
            store
                .accept_federation_receipt(peer, Some(&id), at(201))
                .expect("accept"),
            ReceiptCommit::Committed(_)
        ),
        "positive control: the same message, once the peer is allowed"
    );
}

#[test]
fn dr12_one_commit_is_due_one_receipt_and_nothing_else_is() {
    let mut world = World::new();
    let store = &mut world.store;
    let (peer, old, inbound) = (did(0x30), did(0x31), did(0x32));
    let all = [
        DEFAULT_FEDERATION_KIND,
        FEDERATION_RECEIPT_KIND,
        MEMORY_REQUEST_KIND,
        MEMORY_ANSWER_KIND,
    ];
    trust(store, 1, peer, FederationDirection::Both, &all);
    trust(
        store,
        2,
        old,
        FederationDirection::Both,
        &[DEFAULT_FEDERATION_KIND],
    );
    trust(store, 3, inbound, FederationDirection::Inbound, &KINDS);

    receive(store, 0xb1, old, DEFAULT_FEDERATION_KIND);
    receive(store, 0xb2, inbound, DEFAULT_FEDERATION_KIND);
    receive(store, 0xb3, peer, MEMORY_REQUEST_KIND);
    receive(store, 0xb4, peer, MEMORY_ANSWER_KIND);
    receive(store, 0xb5, peer, FEDERATION_RECEIPT_KIND);
    receive(store, 0xb6, did(0x3f), DEFAULT_FEDERATION_KIND);
    assert_eq!(due(store), [], "none of these");

    assert!(matches!(
        receive(store, 0xb7, peer, DEFAULT_FEDERATION_KIND),
        InboxCommit::Committed(_)
    ));
    let first = DueReceipt {
        sender: peer,
        rumor_id: rumor(0xb7),
    };
    assert_eq!(due(store), std::slice::from_ref(&first));
    assert!(store
        .queue_federation_receipt(&first, &receipt(0xc1, peer), at(130))
        .expect("queue")
        .is_some());
    assert_eq!(due(store), []);
    let queued = records(store, action::FEDERATION_MESSAGE_QUEUED);
    assert_eq!(queued.last().expect("a record")["receipt_for"], rumor(0xb7));

    // Again, by the worker or by the sender, gives no second one.
    assert_eq!(
        store
            .queue_federation_receipt(&first, &receipt(0xc2, peer), at(131))
            .expect("queue"),
        None
    );
    assert_eq!(
        receive(store, 0xb7, peer, DEFAULT_FEDERATION_KIND),
        InboxCommit::Duplicate
    );
    assert_eq!(due(store), []);
    assert_eq!(store.federation_outbox(10).expect("outbox").len(), 1);
}

#[test]
fn a_receipt_is_queued_only_to_the_messages_sender_and_as_a_receipt() {
    let mut world = World::new();
    let store = &mut world.store;
    let (peer, other) = (did(0x30), did(0x31));
    trust(store, 1, peer, FederationDirection::Both, &KINDS);
    trust(store, 2, other, FederationDirection::Both, &KINDS);
    receive(store, 0xb1, peer, DEFAULT_FEDERATION_KIND);
    let first = due(store).remove(0);
    let mut plain = receipt(0xc1, peer);
    plain.kind = DEFAULT_FEDERATION_KIND;
    for wrong in [plain, receipt(0xc1, other)] {
        assert!(matches!(
            store.queue_federation_receipt(&first, &wrong, at(130)),
            Err(FederationError::KindNotAllowed)
        ));
    }
    assert_eq!(due(store), [first], "still due");
}

#[test]
fn dr13_a_due_receipt_survives_a_reopen_and_a_withdrawal_clears_it() {
    let mut world = World::new();
    let (peer, other) = (did(0x30), did(0x31));
    trust(&mut world.store, 1, peer, FederationDirection::Both, &KINDS);
    trust(
        &mut world.store,
        2,
        other,
        FederationDirection::Both,
        &KINDS,
    );
    receive(&mut world.store, 0xb1, peer, DEFAULT_FEDERATION_KIND);
    receive(&mut world.store, 0xb2, other, DEFAULT_FEDERATION_KIND);
    let mut reopened = Store::open(world.store.path()).expect("a second handle");
    let waiting = due(&reopened);
    assert_eq!(waiting.len(), 2);

    withdraw(&mut reopened, 3, peer);
    let kept = [DueReceipt {
        sender: other,
        rumor_id: rumor(0xb2),
    }];
    assert_eq!(due(&reopened), kept);
    trust(&mut reopened, 4, peer, FederationDirection::Both, &KINDS);
    assert_eq!(due(&reopened), kept, "trusting it again restores none");

    // No longer allowed the kind: not sent, and not an error.
    trust(
        &mut reopened,
        5,
        other,
        FederationDirection::Both,
        &[DEFAULT_FEDERATION_KIND],
    );
    assert_eq!(due(&reopened), []);
    assert!(matches!(
        reopened.queue_federation_receipt(&kept[0], &receipt(0xc1, other), at(130)),
        Err(FederationError::PeerNotTrusted)
    ));
    trust(&mut reopened, 6, other, FederationDirection::Both, &KINDS);
    assert_eq!(due(&reopened), kept, "the failed attempt left it due");
}

#[test]
fn dr16_a_committed_message_is_pruned_after_the_retention() {
    let mut world = World::new();
    let store = &mut world.store;
    let peer = did(0x30);
    trust(store, 1, peer, FederationDirection::Both, &KINDS);
    let id = publish(store, 0xa1, peer);
    let waiting = queue(store, 0xa2, peer);
    store
        .accept_federation_receipt(peer, Some(&id), at(200))
        .expect("accept");
    assert_eq!(store.prune_federation(at(200), 100).expect("prune"), (0, 0));
    assert_eq!(store.prune_federation(at(201), 100).expect("prune"), (0, 1));
    let left = store.federation_outbox(10).expect("outbox");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].rumor_id, waiting, "a queued one never is");
}
