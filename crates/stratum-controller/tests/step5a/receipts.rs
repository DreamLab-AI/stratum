//! Delivery receipts between nodes (D07): DR4 to DR9 and DR12 to DR15 of
//! `docs/expectations/federation-receipts.md`.
//!
//! The tests without a relay start the node without a federation CA, so no
//! worker runs and each step is taken by hand. A peer "from before
//! receipts" is what such a node is on the wire: one that does not list
//! the kind, or a bare signer that never answers.

use std::time::Duration;

use serde_json::json;
use stratum_federation::{server_config, RelayHandle, RelayServer};
use stratum_node_core::{
    DidNostr, FederationRumor, OutboxState, SignedEvent, DEFAULT_FEDERATION_KIND,
    FEDERATION_RECEIPT_CONTENT, FEDERATION_RECEIPT_KIND,
};
use stratum_store::OutboxEntry;

use crate::common::{admin, op, Node, Resp};
use crate::hold::{
    apply, audited, inbox_rows, real_now, release, trust, trust_kinds, Egress, Held, Restore,
};
use crate::peer::{block_on, deliver, PeerSigner};
use crate::relay::{inbox_has, make_certs, send, wait_for, POLL};

const KINDS: [u16; 2] = [DEFAULT_FEDERATION_KIND, FEDERATION_RECEIPT_KIND];
const RELAY: &str = "wss://192.0.2.1:7469";

fn outbox(node: &Node) -> Vec<OutboxEntry> {
    node.store().federation_outbox(100).expect("outbox")
}

fn receipts(node: &Node) -> Vec<OutboxEntry> {
    let mut rows = outbox(node);
    rows.retain(|row| row.kind == FEDERATION_RECEIPT_KIND);
    rows
}

/// The one message (not a receipt) in the node's outbox.
fn message(node: &Node) -> OutboxEntry {
    let mut rows = outbox(node);
    rows.retain(|row| row.kind != FEDERATION_RECEIPT_KIND);
    assert_eq!(rows.len(), 1, "one message");
    rows.remove(0)
}

/// One pass of the worker's receipt step.
fn pass(node: &Node) {
    block_on(node.handle().queue_federation_receipts_now());
}

/// A wrapped message from `peer` to `node`, and its rumor ID.
fn from_peer(peer: &PeerSigner, node: &Node, content: &str) -> (SignedEvent, String) {
    peer.wrap(
        node.did,
        DEFAULT_FEDERATION_KIND,
        vec![vec!["p".to_owned(), node.did.to_hex()]],
        content.to_owned(),
        real_now(),
    )
}

/// A wrapped receipt from `peer` to `node` with the tags `tags` besides `p`.
fn receipt_with(peer: &PeerSigner, node: DidNostr, tags: &[&[&str]]) -> SignedEvent {
    let mut all = vec![vec!["p".to_owned(), node.to_hex()]];
    all.extend(
        tags.iter()
            .map(|tag| tag.iter().map(|part| (*part).to_owned()).collect()),
    );
    peer.wrap(
        node,
        FEDERATION_RECEIPT_KIND,
        all,
        FEDERATION_RECEIPT_CONTENT.to_owned(),
        real_now(),
    )
    .0
}

fn receipt_for(peer: &PeerSigner, node: &Node, id: &str) -> SignedEvent {
    receipt_with(peer, node.did, &[&["e", id]])
}

fn opened(peer: &PeerSigner, row: &OutboxEntry) -> (DidNostr, FederationRumor) {
    peer.unwrap(&serde_json::from_str(&row.wrap_json).expect("wrap json"))
}

fn committed_records(node: &Node) -> usize {
    audited(node, "federation.message_committed").len()
}

/// A relay on a runtime of its own, and the CA file the nodes trust.
struct Relay {
    rt: tokio::runtime::Runtime,
    server: RelayHandle,
    ca: std::path::PathBuf,
    _certs: tempfile::TempDir,
}

impl Relay {
    fn start() -> Self {
        let certs = tempfile::tempdir().expect("temp dir");
        let (ca, cert, key) = make_certs(certs.path());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let server = rt
            .block_on(RelayServer::start(
                "127.0.0.1:0".parse().expect("address"),
                server_config(&cert, &key).expect("server config"),
            ))
            .expect("relay");
        Self {
            rt,
            server,
            ca,
            _certs: certs,
        }
    }

    fn url(&self) -> String {
        format!("wss://{}", self.server.local_addr())
    }

    fn stop(self) {
        self.rt.block_on(self.server.shutdown());
    }
}

#[test]
fn dr4_a_message_the_other_node_commits_becomes_committed_here() {
    let relay = Relay::start();
    let a = Held::start(Egress::On, Some(relay.ca.clone()));
    let b = Held::start(Egress::On, Some(relay.ca.clone()));
    trust_kinds(&a.node, b.node.did, &relay.url(), &KINDS);
    trust_kinds(&b.node, a.node.did, &relay.url(), &KINDS);

    send(&a.node, b.node.did, "with a receipt");
    assert!(
        wait_for(Duration::from_secs(20), || message(&a.node).state
            == OutboxState::Committed),
        "A reads its message as committed: {:?}",
        message(&a.node)
    );
    assert!(inbox_has(&b.node, "with a receipt"), "and B holds it");
    assert!(
        wait_for(POLL * 3, || message(&a.node).relay_ok),
        "the relay's own answer is recorded too"
    );
    assert_eq!(committed_records(&a.node), 1);

    // The receipt itself is a message B sent and A never receipts.
    std::thread::sleep(POLL * 2);
    assert_eq!(receipts(&b.node).len(), 1);
    assert_eq!(receipts(&b.node)[0].state, OutboxState::Published);
    assert_eq!(outbox(&a.node).len(), 1);
    assert_eq!(inbox_rows(&a.node), 0, "and A's inbox does not keep it");

    let listed = a
        .node
        .admin_get(&admin(), "/api/v1/federation/messages")
        .json();
    assert_eq!(listed["outbox"][0]["state"], "committed");
    relay.stop();
}

/// DR5, through a relay: the sender lists the kind, the receiving node is
/// as one from before receipts.
#[test]
fn dr5_a_new_sender_and_an_older_receiver_leave_the_message_published() {
    let relay = Relay::start();
    let a = Held::start(Egress::On, Some(relay.ca.clone()));
    let b = Held::start(Egress::On, Some(relay.ca.clone()));
    trust_kinds(&a.node, b.node.did, &relay.url(), &KINDS);
    trust(&b.node, a.node.did, &relay.url());

    send(&a.node, b.node.did, "to an older node");
    assert!(
        wait_for(Duration::from_secs(20), || inbox_has(
            &b.node,
            "to an older node"
        )),
        "B commits it"
    );
    assert!(wait_for(POLL * 3, || message(&a.node).state
        == OutboxState::Published));
    let settled = message(&a.node);
    std::thread::sleep(POLL * 4);
    assert_eq!(message(&a.node), settled, "nothing more happens to it");
    assert_eq!((settled.attempts, settled.last_error), (1, None));
    assert_eq!(committed_records(&a.node), 0);
    assert_eq!(receipts(&b.node), []);
    relay.stop();
}

/// DR6, DR12, DR14: what a node sends back for a message from a node that
/// knows nothing of receipts.
#[test]
fn dr6_dr12_dr14_an_older_sender_gets_one_receipt_if_listed_and_none_if_not() {
    let s = Held::start(Egress::On, None);
    let (listed, unlisted, stranger) = (
        PeerSigner::start(),
        PeerSigner::start(),
        PeerSigner::start(),
    );
    trust_kinds(&s.node, listed.did, RELAY, &KINDS);
    trust(&s.node, unlisted.did, RELAY);

    deliver(&s.node, &from_peer(&unlisted, &s.node, "not listed").0);
    deliver(&s.node, &from_peer(&stranger, &s.node, "refused").0);
    pass(&s.node);
    assert_eq!(outbox(&s.node), [], "no receipt for either");
    assert_eq!(inbox_rows(&s.node), 1);

    let (wrap, id) = from_peer(&listed, &s.node, "a secret sentence");
    deliver(&s.node, &wrap);
    pass(&s.node);
    deliver(&s.node, &wrap);
    pass(&s.node);
    let sent = receipts(&s.node);
    assert_eq!(sent.len(), 1, "one commit, one receipt");
    assert_eq!(sent[0].peer, listed.did);

    let (sealed_by, rumor) = opened(&listed, &sent[0]);
    assert_eq!(sealed_by, s.node.did, "under the node's own key");
    assert_eq!(rumor.kind, FEDERATION_RECEIPT_KIND);
    assert_eq!(rumor.content, "committed");
    assert_eq!(
        rumor.tags,
        [
            vec!["p".to_owned(), listed.did.to_hex()],
            vec!["e".to_owned(), id],
        ],
        "the two tags and nothing more"
    );
    assert!(!serde_json::to_string(&rumor)
        .expect("json")
        .contains("secret"));
    assert!(
        listed.try_unwrap(&wrap).is_err(),
        "control: a wrap opens only for its recipient"
    );
}

/// DR6: what an older sender does with a receipt it did not ask for, as far
/// as this build can show it: a kind the peer's row does not list is refused
/// and counted, and nothing else changes.
#[test]
fn dr6_a_receipt_a_node_does_not_list_is_refused_and_its_message_stays_published() {
    let s = Held::start(Egress::On, None);
    let peer = PeerSigner::start();
    trust(&s.node, peer.did, RELAY);
    send(&s.node, peer.did, "hello");
    let id = message(&s.node).rumor_id;
    published(&s.node, &id);
    let before = message(&s.node);
    deliver(&s.node, &receipt_for(&peer, &s.node, &id));
    assert_eq!(message(&s.node), before);
    assert_eq!(inbox_rows(&s.node), 0);
    let refused = audited(&s.node, "federation.message_rejected");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].1["reason"], "kind_not_allowed");
}

/// Marks the message `id` accepted by its relay, as the worker would.
fn published(node: &Node, id: &str) {
    stratum_store::Store::open(node.store().path())
        .expect("store")
        .mark_federation_published(id, stratum_node_core::UnixTime::from_secs(real_now()))
        .expect("mark")
        .expect("was queued");
}

#[test]
fn dr7_dr8_dr9_only_the_recipients_own_receipt_changes_the_message_and_only_once() {
    let s = Held::start(Egress::On, None);
    let (peer, other) = (PeerSigner::start(), PeerSigner::start());
    trust_kinds(&s.node, peer.did, RELAY, &KINDS);
    trust_kinds(&s.node, other.did, RELAY, &KINDS);
    send(&s.node, peer.did, "hello");
    let id = message(&s.node).rumor_id;
    published(&s.node, &id);
    let before = message(&s.node);

    let node = s.node.did;
    let unknown = "ee".repeat(32);
    for (why, wrap) in [
        ("another peer's", receipt_for(&other, &s.node, &id)),
        ("an unknown message", receipt_for(&peer, &s.node, &unknown)),
        ("no message named", receipt_with(&peer, node, &[])),
        (
            "two named",
            receipt_with(&peer, node, &[&["e", &id], &["e", &unknown]]),
        ),
        (
            "not a rumor ID",
            receipt_with(&peer, node, &[&["e", &id[..10]]]),
        ),
    ] {
        deliver(&s.node, &wrap);
        assert_eq!(message(&s.node), before, "{why}");
        assert_eq!(committed_records(&s.node), 0, "{why}");
    }

    let genuine = receipt_for(&peer, &s.node, &id);
    deliver(&s.node, &genuine);
    let after = message(&s.node);
    assert_eq!(after.state, OutboxState::Committed, "positive control");
    deliver(&s.node, &genuine);
    deliver(&s.node, &receipt_for(&peer, &s.node, &id));
    assert_eq!(message(&s.node), after, "repeated, in one wrap and in two");
    assert_eq!(committed_records(&s.node), 1);
    assert_eq!(inbox_rows(&s.node), 0);
}

#[test]
fn dr13_a_due_receipt_waits_for_egress_the_release_and_a_restart() {
    let s = Held::start(Egress::Off, None);
    let peer = PeerSigner::start();
    trust_kinds(&s.node, peer.did, RELAY, &KINDS);
    deliver(&s.node, &from_peer(&peer, &s.node, "hello").0);
    pass(&s.node);
    assert_eq!(receipts(&s.node), [], "egress off");

    apply(
        &s.node,
        &[json!({"path": "federation.egress_enabled", "value": true})],
    );
    let s = s.restart_restored(Restore::Step5);
    pass(&s.node);
    assert_eq!(receipts(&s.node), [], "held after a restore");

    assert_eq!(release(&s.node, &op("release")).status, 200);
    let s = s.restart();
    assert_eq!(receipts(&s.node), []);
    pass(&s.node);
    assert_eq!(receipts(&s.node).len(), 1, "sent once it may be");
}

#[test]
fn dr15_the_administrator_cannot_send_a_receipt() {
    let s = Held::start(Egress::On, None);
    let peer = PeerSigner::start();
    trust_kinds(&s.node, peer.did, RELAY, &KINDS);
    let send_kind = |kind: u16| -> Resp {
        s.node.admin_post(
            &admin(),
            "/api/v1/federation/messages",
            json!({
                "node": s.node.did.to_string(),
                "peer": peer.did.to_string(),
                "kind": kind,
                "content": "committed",
                "operation_id": op("send"),
            })
            .to_string()
            .as_bytes(),
        )
    };
    assert_eq!(send_kind(FEDERATION_RECEIPT_KIND).status, 400);
    assert_eq!(outbox(&s.node), []);
    assert_eq!(send_kind(DEFAULT_FEDERATION_KIND).status, 202, "control");
}
