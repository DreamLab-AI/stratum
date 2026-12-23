//! The asking node: MG29 and MG30, the refusals of the remote route, and
//! one round trip between two real nodes with no relay between them.

use serde_json::{json, Value};
use stratum_node_core::{
    MemoryAnswer, MemoryAnswerStatus, MemoryRequestEnvelope, NostrSecretKey, SignedEvent,
    MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND,
};

use crate::answer::suspend;
use crate::common::{active, admin, operation_body, tenant_a, tenant_b, Node, Resp};
use crate::peer::{block_on, deliver, rows, search, Behaviour, PeerSigner, Signed, StandIn};
use crate::support::{
    add_peer, apply, create_grant, grant_body, grantee, tenant_get, tenant_post, trusted_peer,
    GrantNode, Grants,
};

const REMOTE: &str = "/api/v1/memory/remote";

/// An asking node with tenant A active and a real peer trusted for memory.
struct Asking {
    g: GrantNode,
    peer: PeerSigner,
}

impl Asking {
    fn start() -> Self {
        Self::start_on(GrantNode::start_with(Grants::Disabled))
    }

    fn start_on(g: GrantNode) -> Self {
        let peer = PeerSigner::start();
        active(&g.node, &tenant_a());
        trusted_peer(&g.node, peer.did);
        Self { g, peer }
    }

    fn node(&self) -> &Node {
        &self.g.node
    }

    /// The body `key` posts to carry a search of `namespace` to the peer.
    fn remote_body(&self, key: &NostrSecretKey) -> Value {
        let inner = search(self.peer.did, self.node().did, key.public(), "notes");
        let content = Signed::new(key, &inner, self.node().now()).content();
        let envelope = MemoryRequestEnvelope::parse(&content).expect("an envelope");
        json!({
            "node": self.node().did.to_string(),
            "peer": self.peer.did.to_string(),
            "authorization": envelope.authorization(),
            "body": envelope.body(),
            "operation_id": crate::common::op("ask"),
        })
    }

    /// `key` asks; asserts 202 and returns the rumor ID.
    fn ask(&self, key: &NostrSecretKey) -> String {
        let r = tenant_post(self.node(), key, REMOTE, &self.remote_body(key));
        assert_eq!(r.status, 202, "ask: {}", r.text());
        r.json()["rumor_id"].as_str().expect("rumor").to_owned()
    }

    /// `from` answers `rumor` with `content`, delivered to the node.
    fn answer_from(&self, from: &PeerSigner, rumor: &str, content: &str) {
        let (wrap, _) = from.wrap(
            self.node().did,
            MEMORY_ANSWER_KIND,
            vec![
                vec!["p".to_owned(), self.node().did.to_hex()],
                vec!["e".to_owned(), rumor.to_owned()],
            ],
            content.to_owned(),
            self.node().now(),
        );
        deliver(self.node(), &wrap);
    }

    fn status(&self, key: &NostrSecretKey, rumor: &str) -> Resp {
        tenant_get(self.node(), key, &format!("{REMOTE}/{rumor}"))
    }
}

fn ok_answer() -> String {
    json!({"v": 1, "status": "ok", "truncated": false,
           "results": [{"namespace": "notes", "key": "plan", "score": 0.7, "snippet": "s"}]})
    .to_string()
}

/// The wrap in `node`'s outbox under `rumor`.
fn outbox_wrap(node: &Node, rumor: &str) -> SignedEvent {
    let entry = node
        .store()
        .federation_outbox(1000)
        .expect("outbox")
        .into_iter()
        .find(|entry| entry.rumor_id == rumor)
        .expect("queued");
    serde_json::from_str(&entry.wrap_json).expect("wrap json")
}

/// MG29: a member's request queues one rumor and one pending row; only
/// that member can read its answer; an answer from a node other than the
/// one asked, for an unknown rumor or malformed, is dropped.
#[test]
fn mg29_one_rumor_one_pending_row_and_only_the_asker_reads_the_answer() {
    let a = Asking::start();
    let node = a.node();
    active(node, &tenant_b());
    let body = a.remote_body(&tenant_a());
    let text = body.to_string();
    let req = node.tenant_req(&tenant_a(), "POST", REMOTE, Some(text.as_bytes()));
    let queued = node.tenant(&req);
    assert_eq!(queued.status, 202, "{}", queued.text());
    let rumor = queued.json()["rumor_id"]
        .as_str()
        .expect("rumor")
        .to_owned();
    assert_eq!(queued.json()["peer"], a.peer.did.to_string());
    let resend = node.tenant(&req);
    assert_eq!(resend.status, 202);
    assert_eq!(
        resend.json(),
        queued.json(),
        "a resend is the stored answer"
    );

    let outbox: Vec<_> = node
        .store()
        .federation_outbox(100)
        .expect("outbox")
        .into_iter()
        .filter(|entry| entry.kind == MEMORY_REQUEST_KIND)
        .collect();
    assert_eq!(outbox.len(), 1, "one rumor");
    assert_eq!(outbox[0].rumor_id, rumor);
    assert_eq!(outbox[0].peer, a.peer.did);
    let (sender, opened) = a.peer.unwrap(&outbox_wrap(node, &rumor));
    assert_eq!(sender, node.did, "sealed by the asking node");
    assert_eq!(opened.kind, MEMORY_REQUEST_KIND);
    assert_eq!(opened.tags, vec![vec!["p".to_owned(), a.peer.did.to_hex()]]);
    let envelope = MemoryRequestEnvelope::parse(&opened.content).expect("envelope");
    assert_eq!(
        envelope.authorization(),
        body["authorization"].as_str().expect("auth")
    );
    assert_eq!(envelope.body(), body["body"].as_str().expect("body"));
    let row = node
        .store()
        .memory_remote_request(&rumor)
        .expect("read")
        .expect("one pending row");
    assert_eq!(row.member, tenant_a().public());

    let pending = a.status(&tenant_a(), &rumor);
    assert_eq!(pending.status, 200, "{}", pending.text());
    assert_eq!(pending.json()["state"], "pending");
    assert_eq!(a.status(&tenant_b(), &rumor).status, 404, "another member");

    let other = PeerSigner::start();
    trusted_peer(node, other.did);
    a.answer_from(&other, &rumor, &ok_answer());
    a.answer_from(&a.peer, &"cd".repeat(32), &ok_answer());
    a.answer_from(&a.peer, &rumor, "not an answer");
    assert_eq!(
        a.status(&tenant_a(), &rumor).json()["state"],
        "pending",
        "all dropped"
    );

    a.answer_from(&a.peer, &rumor, &ok_answer());
    let answered = a.status(&tenant_a(), &rumor);
    assert_eq!(answered.status, 200);
    assert_eq!(answered.json()["state"], "answered");
    let answer: MemoryAnswer =
        serde_json::from_value(answered.json()["answer"].clone()).expect("an answer");
    assert_eq!(answer.status, MemoryAnswerStatus::Ok);
    assert_eq!(answer.results[0].key, "plan");
    assert_eq!(a.status(&tenant_a(), &rumor).status, 404, "gone once read");
}

/// MG30: a pending request reads `expired` after 120 seconds and a later
/// answer is not stored; an answered row is gone after it is read, or ten
/// minutes after it was answered.
#[test]
fn mg30_a_late_answer_is_dropped_and_an_answer_is_read_once() {
    let a = Asking::start();
    let node = a.node();
    let late = a.ask(&tenant_a());
    node.clock.advance(119);
    assert_eq!(a.status(&tenant_a(), &late).json()["state"], "pending");
    node.clock.advance(1);
    assert_eq!(a.status(&tenant_a(), &late).json()["state"], "expired");
    a.answer_from(&a.peer, &late, &ok_answer());
    assert_eq!(
        a.status(&tenant_a(), &late).json()["state"],
        "expired",
        "the late answer is not stored"
    );

    let in_time = a.ask(&tenant_a());
    node.clock.advance(119);
    a.answer_from(&a.peer, &in_time, &ok_answer());
    assert_eq!(
        a.status(&tenant_a(), &in_time).json()["state"],
        "answered",
        "positive control: an answer inside the window is stored"
    );

    let unread = a.ask(&tenant_a());
    a.answer_from(&a.peer, &unread, &ok_answer());
    node.clock.advance(600);
    assert_eq!(
        a.status(&tenant_a(), &unread).status,
        404,
        "an answer unread for ten minutes is gone"
    );
}

/// D07: an answer is stored for a member. When the member who asked is no
/// longer active by the time the answer arrives, it is dropped: a peer's
/// memory is not put in the store for someone who may not read it.
#[test]
fn d07_an_answer_for_a_member_no_longer_active_is_not_stored() {
    let a = Asking::start();
    let node = a.node();
    let rumor = a.ask(&tenant_a());
    suspend(node, &tenant_a());
    a.answer_from(&a.peer, &rumor, &ok_answer());
    let row = node
        .store()
        .memory_remote_request(&rumor)
        .expect("read")
        .expect("the request is kept until it expires");
    assert_eq!(row.answer, None, "no answer content stored");
}

/// The memory prune, one pass driven at the node's clock: a remote
/// request unchanged for ten minutes is deleted, and one younger is kept.
#[test]
fn the_prune_deletes_a_remote_request_after_ten_minutes() {
    let a = Asking::start();
    let node = a.node();
    let rumor = a.ask(&tenant_a());
    let held = || node.store().memory_remote_request(&rumor).expect("store");

    node.clock.advance(599);
    block_on(node.handle().prune_memory_now());
    assert!(held().is_some(), "kept for ten minutes");
    assert_eq!(a.status(&tenant_a(), &rumor).json()["state"], "expired");

    node.clock.advance(2);
    block_on(node.handle().prune_memory_now());
    assert!(held().is_none(), "deleted after ten minutes");
    assert_eq!(a.status(&tenant_a(), &rumor).status, 404);
}

/// MG30, at rest: an answer nobody reads is deleted from the asking
/// node's store about ten minutes after it arrived, by the node's own
/// periodic memory prune, which runs on a node with no federation CA
/// (none of these test nodes has one) and with no pass driven by hand.
/// Positive control: the answer is still stored at 599 seconds.
#[test]
fn an_unread_answer_is_deleted_by_the_periodic_prune_without_a_federation_ca() {
    let tick = std::time::Duration::from_millis(50);
    let a = Asking::start_on(GrantNode::start_full(Grants::Disabled, move |options| {
        options.with_memory_prune_interval(tick)
    }));
    let node = a.node();
    let rumor = a.ask(&tenant_a());
    a.answer_from(&a.peer, &rumor, &ok_answer());
    let held = || node.store().memory_remote_request(&rumor).expect("store");
    assert!(held().is_some_and(|row| row.answer.is_some()), "answered");

    node.clock.advance(599);
    std::thread::sleep(tick * 6);
    assert!(held().is_some(), "kept for ten minutes");

    node.clock.advance(2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while held().is_some() && std::time::Instant::now() < deadline {
        std::thread::sleep(tick);
    }
    assert!(held().is_none(), "the unread answer is gone from the store");
}

/// The remote route's refusals: egress off, a peer not trusted for
/// memory, an envelope over its caps, a suspended member, and the 31st
/// request in a minute; nothing is queued for any of them.
#[test]
fn the_remote_route_refuses_and_queues_nothing() {
    let a = Asking::start();
    let node = a.node();
    let queued = || {
        node.store()
            .federation_outbox(100)
            .expect("outbox")
            .into_iter()
            .filter(|entry| entry.kind == MEMORY_REQUEST_KIND)
            .count()
    };

    let mut oversized = a.remote_body(&tenant_a());
    oversized["body"] = json!("x".repeat(1025));
    let r = tenant_post(node, &tenant_a(), REMOTE, &oversized);
    assert_eq!(r.status, 400, "{}", r.text());

    // Within the raw caps, but over the content limit once the content is
    // itself a JSON string in the rumor.
    let mut escaped = a.remote_body(&tenant_a());
    escaped["body"] = json!("\\".repeat(1000));
    let r = tenant_post(node, &tenant_a(), REMOTE, &escaped);
    assert_eq!(r.status, 400, "{}", r.text());

    let messages_only = PeerSigner::start();
    assert_eq!(add_peer(node, messages_only.did, &[14], "both").status, 200);
    let mut wrong_peer = a.remote_body(&tenant_a());
    wrong_peer["peer"] = json!(messages_only.did.to_string());
    let r = tenant_post(node, &tenant_a(), REMOTE, &wrong_peer);
    assert_eq!(r.status, 403, "{}", r.text());

    apply(
        node,
        &[json!({"path": "federation.egress_enabled", "value": false})],
    );
    let r = tenant_post(node, &tenant_a(), REMOTE, &a.remote_body(&tenant_a()));
    assert_eq!(r.status, 403, "egress off: {}", r.text());
    apply(
        node,
        &[json!({"path": "federation.egress_enabled", "value": true})],
    );
    assert_eq!(queued(), 0);

    for i in 0..30 {
        let r = tenant_post(node, &tenant_a(), REMOTE, &a.remote_body(&tenant_a()));
        assert_eq!(r.status, 202, "request {i}: {}", r.text());
    }
    let r = tenant_post(node, &tenant_a(), REMOTE, &a.remote_body(&tenant_a()));
    assert_eq!(r.status, 429, "the 31st: {}", r.text());
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(queued(), 30);

    let suspend = node.admin_post(
        &admin(),
        &format!("/api/v1/members/{}/suspend", tenant_a().public().to_hex()),
        &operation_body(node, "suspend"),
    );
    assert_eq!(suspend.status, 200);
    node.clock.advance(60);
    let r = tenant_post(node, &tenant_a(), REMOTE, &a.remote_body(&tenant_a()));
    assert_eq!(r.code(), "suspended");
    assert_eq!(queued(), 30);
}

/// MG29: the asking node carries only a request whose inner NIP-98
/// authorisation names the member who asks, so a member holding another
/// member's signed request cannot have it carried and read its answer.
/// An authorisation that does not parse is refused too. Neither queues
/// anything. Positive control: the member's own request is carried.
#[test]
fn the_inner_request_must_be_signed_by_the_member_asking() {
    let a = Asking::start();
    let node = a.node();
    active(node, &tenant_b());
    let queued = || {
        node.store()
            .federation_outbox(100)
            .expect("outbox")
            .into_iter()
            .filter(|entry| entry.kind == MEMORY_REQUEST_KIND)
            .count()
    };

    let borrowed = a.remote_body(&tenant_b());
    let r = tenant_post(node, &tenant_a(), REMOTE, &borrowed);
    assert_eq!(r.status, 403, "{}", r.text());

    let mut garbled = a.remote_body(&tenant_a());
    garbled["authorization"] = json!("Nostr not-base64!");
    let r = tenant_post(node, &tenant_a(), REMOTE, &garbled);
    assert_eq!(r.status, 400, "{}", r.text());
    assert_eq!(queued(), 0, "nothing carried");

    let r = tenant_post(node, &tenant_b(), REMOTE, &borrowed);
    assert_eq!(r.status, 202, "its own signer may ask: {}", r.text());
    a.ask(&tenant_a());
    assert_eq!(queued(), 2);
}

/// MG11 and MG29 together, between two real nodes: a member of the asking
/// node, named in a grant on the granting node, asks; the request crosses,
/// is answered from the grantor's memory, crosses back and is read once.
#[test]
fn a_request_crosses_two_nodes_and_its_answer_comes_back() {
    let granting = GrantNode::start();
    let asking = GrantNode::start_with(Grants::Disabled);
    let (g, b) = (&granting.node, &asking.node);
    trusted_peer(g, b.did);
    trusted_peer(b, g.did);
    active(g, &tenant_a());
    active(b, &grantee());
    let made = create_grant(
        g,
        &tenant_a(),
        &grant_body(g, b.did, grantee().public(), &["notes"]),
    );
    assert_eq!(made.status, 200, "grant: {}", made.text());
    let socket = StandIn::start(
        &granting.grant_dir,
        tenant_a().public(),
        Behaviour::Body(rows(&[("notes", "plan"), ("private", "diary")])),
    );

    let inner = search(g.did, b.did, tenant_a().public(), "notes");
    let content = Signed::new(&grantee(), &inner, b.now()).content();
    let envelope = MemoryRequestEnvelope::parse(&content).expect("envelope");
    let asked = tenant_post(
        b,
        &grantee(),
        REMOTE,
        &json!({
            "node": b.did.to_string(),
            "peer": g.did.to_string(),
            "authorization": envelope.authorization(),
            "body": envelope.body(),
            "operation_id": "cross-1",
        }),
    );
    assert_eq!(asked.status, 202, "{}", asked.text());
    let rumor = asked.json()["rumor_id"].as_str().expect("rumor").to_owned();

    deliver(g, &outbox_wrap(b, &rumor));
    assert_eq!(socket.calls().len(), 1, "the granting node read once");
    let answer_rumor = g
        .store()
        .federation_outbox(100)
        .expect("outbox")
        .into_iter()
        .find(|entry| entry.kind == MEMORY_ANSWER_KIND && entry.peer == b.did)
        .expect("an answer queued")
        .rumor_id;
    deliver(b, &outbox_wrap(g, &answer_rumor));

    let read = tenant_get(b, &grantee(), &format!("{REMOTE}/{rumor}"));
    assert_eq!(read.status, 200, "{}", read.text());
    assert_eq!(read.json()["state"], "answered");
    let answer: MemoryAnswer =
        serde_json::from_value(read.json()["answer"].clone()).expect("answer");
    assert_eq!(answer.status, MemoryAnswerStatus::Ok);
    let keys: Vec<&str> = answer.results.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["plan"], "the granted namespace only");
    assert_eq!(
        tenant_get(b, &grantee(), &format!("{REMOTE}/{rumor}")).status,
        404,
        "read once"
    );
}
