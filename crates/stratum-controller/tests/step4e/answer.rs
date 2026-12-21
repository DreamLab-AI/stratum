//! The granting node's answer to a federated request: MG11 to MG24. The peer is a real signer of its own, so every request
//! is a real gift wrap sealed by the peer's node key and every answer is
//! opened with it; the member's memory is a stand-in grant socket.

use std::sync::{mpsc, Arc, Mutex};

use serde_json::{json, Value};
use stratum_node_core::{
    MemoryAnswerStatus, MemoryRequestEnvelope, NostrSecretKey, RequestPolicy, UnixTime,
    UnverifiedRequest,
};

use crate::common::{active, admin, key, operation_body, tenant_a, tenant_b, Node, ORIGIN};
use crate::peer::{
    answers, block_on, deliver, retrieve, rows, search, Behaviour, Opened, PeerSigner, Signed,
    StandIn,
};
use crate::support::{create_grant, grant_body, grantee, revoke, trusted_peer, GrantNode, Grants};

/// A node with tenant A active, a real peer trusted for memory, A's grant
/// of `notes` to the grantee on that peer, and A's stand-in grant socket.
struct Granting {
    g: GrantNode,
    peer: PeerSigner,
    socket: StandIn,
    grant: String,
}

impl Granting {
    fn start(behaviour: Behaviour) -> Self {
        Self::start_on(GrantNode::start(), behaviour)
    }

    fn start_on(g: GrantNode, behaviour: Behaviour) -> Self {
        let peer = PeerSigner::start();
        active(&g.node, &tenant_a());
        trusted_peer(&g.node, peer.did);
        let made = create_grant(
            &g.node,
            &tenant_a(),
            &grant_body(&g.node, peer.did, grantee().public(), &["notes"]),
        );
        assert_eq!(made.status, 200, "grant: {}", made.text());
        let grant = made.json()["grant_id"].as_str().expect("id").to_owned();
        let socket = StandIn::start(&g.grant_dir, tenant_a().public(), behaviour);
        Self {
            g,
            peer,
            socket,
            grant,
        }
    }

    fn node(&self) -> &Node {
        &self.g.node
    }

    /// A search body from the peer for A's `namespace`.
    fn search(&self, namespace: &str) -> Value {
        search(
            self.node().did,
            self.peer.did,
            tenant_a().public(),
            namespace,
        )
    }

    /// Sends `content` in a fresh rumor; returns the answers naming it and
    /// the rumor ID.
    fn send(&self, content: String) -> (Vec<Opened>, String) {
        let (wrap, rumor) = self
            .peer
            .request(self.node().did, content, self.node().now());
        deliver(self.node(), &wrap);
        let named = answers(self.node(), &self.peer)
            .into_iter()
            .filter(|opened| opened.tag("e") == Some(rumor.as_str()))
            .collect();
        (named, rumor)
    }

    /// Sends the grantee's ordinary signed request for `body`; returns the
    /// one answer. The clock then moves on a second: the same body signed
    /// in the same second is the same signed request, which the node runs
    /// once (MG15).
    fn ask(&self, body: &Value) -> Opened {
        let content = Signed::new(&grantee(), body, self.node().now()).content();
        let (mut new, _) = self.send(content);
        self.node().clock.advance(1);
        assert_eq!(new.len(), 1, "one answer: {new:?}");
        new.remove(0)
    }

    /// The `memory_grant.*` audit records, oldest first.
    fn memory_audit(&self) -> Vec<(String, std::collections::BTreeMap<String, String>)> {
        self.node()
            .store()
            .audit_entries(0, 100_000)
            .expect("audit")
            .into_iter()
            .filter(|entry| entry.record().action().starts_with("memory_grant."))
            .map(|entry| {
                (
                    entry.record().action().to_owned(),
                    entry.record().detail().clone(),
                )
            })
            .collect()
    }
}

fn status(opened: &Opened) -> MemoryAnswerStatus {
    opened.answer.status
}

pub(crate) fn suspend(node: &Node, key: &NostrSecretKey) {
    let r = node.admin_post(
        &admin(),
        &format!("/api/v1/members/{}/suspend", key.public().to_hex()),
        &operation_body(node, "suspend"),
    );
    assert_eq!(r.status, 200, "suspend: {}", r.text());
}

fn resume(node: &Node, key: &NostrSecretKey) {
    let r = node.admin_post(
        &admin(),
        &format!("/api/v1/members/{}/resume", key.public().to_hex()),
        &operation_body(node, "resume"),
    );
    assert_eq!(r.status, 200, "resume: {}", r.text());
}

/// MG11: a request from a trusted peer, signed by the grantee, for a
/// granted namespace, yields an answer rumor naming the request with
/// `status: ok`, carrying the rows the grant socket returned, and a
/// retrieve carries the value.
#[test]
fn mg11_a_granted_request_is_answered_ok_naming_the_request() {
    let s = Granting::start(Behaviour::Body(rows(&[
        ("notes", "plan"),
        ("notes", "risks"),
    ])));
    let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
    let (new, rumor) = s.send(content);
    assert_eq!(new.len(), 1);
    let answer = &new[0];
    assert_eq!(answer.tag("e"), Some(rumor.as_str()), "names the request");
    assert_eq!(answer.tag("p"), Some(s.peer.did.to_hex().as_str()));
    assert_eq!(status(answer), MemoryAnswerStatus::Ok);
    assert!(!answer.answer.truncated);
    let keys: Vec<&str> = answer
        .answer
        .results
        .iter()
        .map(|r| r.key.as_str())
        .collect();
    assert_eq!(keys, ["plan", "risks"]);
    assert_eq!(
        answer.answer.results[0].snippet.as_deref(),
        Some("about plan")
    );
    let calls = s.socket.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["params"]["name"], "memory_search");
    assert_eq!(
        calls[0]["params"]["arguments"],
        json!({"query": "release plan", "namespace": "notes", "limit": 5})
    );
}

#[test]
fn mg11_a_retrieve_carries_the_value() {
    let s = Granting::start(Behaviour::Body(json!({
        "success": true, "found": true, "namespace": "notes", "key": "plan",
        "value": "ship on Friday", "truncated": false, "value_bytes": 14
    })));
    let body = retrieve(
        s.node().did,
        s.peer.did,
        tenant_a().public(),
        "notes",
        "plan",
    );
    let answer = s.ask(&body);
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok);
    assert_eq!(answer.answer.results.len(), 1);
    assert_eq!(
        answer.answer.results[0].value.as_deref(),
        Some("ship on Friday")
    );
    assert_eq!(s.socket.calls()[0]["params"]["name"], "memory_retrieve");
}

/// MG12: a request signed by a key other than the grantee, covering
/// another URL or method, or whose body hash differs, answers `refused`
/// and reads nothing.
#[test]
fn mg12_a_wrong_signer_url_method_or_body_is_refused_and_reads_nothing() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let body = s.search("notes");
    let now = s.node().now();
    let other = key(0x45);
    let signer = grantee();
    let mut wrong_url = Signed::new(&signer, &body, now);
    wrong_url.url = format!("{ORIGIN}/api/v1/memory/grants");
    let mut wrong_method = Signed::new(&signer, &body, now);
    wrong_method.method = "PUT";
    let mut other_body = body.clone();
    other_body["namespace"] = json!("private");
    let swapped = Signed::new(&grantee(), &body, now).content_with(&other_body.to_string());
    for content in [
        Signed::new(&other, &body, now).content(),
        wrong_url.content(),
        wrong_method.content(),
        swapped,
    ] {
        let (new, _) = s.send(content);
        assert_eq!(new.len(), 1);
        assert_eq!(status(&new[0]), MemoryAnswerStatus::Refused);
    }
    assert_eq!(s.socket.calls().len(), 0, "nothing read");
    let answer = s.ask(&body);
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok, "positive control");
    assert_eq!(s.socket.calls().len(), 1);
}

/// MG13: a request signed more than 60 seconds before or after the node's
/// time answers `stale` and reads nothing.
#[test]
fn mg13_a_request_outside_the_minute_answers_stale() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let body = s.search("notes");
    let now = s.node().now();
    for at in [now - 61, now + 61] {
        let (new, _) = s.send(Signed::new(&grantee(), &body, at).content());
        assert_eq!(status(&new[0]), MemoryAnswerStatus::Stale, "signed at {at}");
    }
    assert_eq!(s.socket.calls().len(), 0);
    for at in [now - 60, now + 60] {
        let (new, _) = s.send(Signed::new(&grantee(), &body, at).content());
        assert_eq!(status(&new[0]), MemoryAnswerStatus::Ok, "edge {at}");
    }
}

/// MG14: a body naming another node, or a peer other than the verified
/// sender, answers `refused`.
#[test]
fn mg14_a_body_bound_to_another_node_or_peer_is_refused() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let elsewhere = key(0x70).public();
    let mut other_node = s.search("notes");
    other_node["node"] = json!(elsewhere.to_string());
    let mut other_peer = s.search("notes");
    other_peer["peer"] = json!(elsewhere.to_string());
    for body in [other_node, other_peer] {
        assert_eq!(status(&s.ask(&body)), MemoryAnswerStatus::Refused, "{body}");
    }
    assert_eq!(s.socket.calls().len(), 0);
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG15: the same signed request in a second rumor is neither executed
/// nor answered.
#[test]
fn mg15_the_same_signed_request_in_a_second_rumor_is_not_run_again() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
    let (first, first_rumor) = s.send(content.clone());
    assert_eq!(status(&first[0]), MemoryAnswerStatus::Ok);
    s.node().clock.advance(1);
    let (second, second_rumor) = s.send(content);
    assert_ne!(first_rumor, second_rumor, "a different rumor");
    assert_eq!(second.len(), 0, "no second answer");
    assert_eq!(s.socket.calls().len(), 1, "read once");
    let reasons: Vec<String> = s
        .memory_audit()
        .into_iter()
        .filter(|(action, _)| action == "memory_grant.refused")
        .map(|(_, detail)| detail["reason"].clone())
        .collect();
    assert_eq!(reasons, ["replay"]);
}

/// MG16: an expired grant, a revoked grant, a suspended grantor, an
/// unknown grantor and an ungranted namespace each answer the same bytes,
/// and nothing is read.
#[test]
fn mg16_every_missing_permission_answers_the_same_bytes() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let node = s.node();
    let mut contents: Vec<String> = Vec::new();

    contents.push(s.ask(&s.search("private")).rumor.content);
    let mut unknown = s.search("notes");
    unknown["grantor"] = json!(tenant_b().public().to_string());
    contents.push(s.ask(&unknown).rumor.content);

    suspend(node, &tenant_a());
    contents.push(s.ask(&s.search("notes")).rumor.content);
    resume(node, &tenant_a());
    let resumed = s.ask(&s.search("notes"));
    assert_eq!(status(&resumed), MemoryAnswerStatus::Ok, "works on resume");

    node.clock.advance(3600);
    contents.push(s.ask(&s.search("notes")).rumor.content);
    node.clock.set(node.now() - 3601);
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);

    let revoked = revoke(node, &tenant_a(), &s.grant);
    assert_eq!(revoked.status, 200);
    contents.push(s.ask(&s.search("notes")).rumor.content);

    assert_eq!(contents.len(), 5);
    assert!(
        contents
            .iter()
            .all(|c| c == r#"{"v":1,"status":"refused"}"#),
        "{contents:?}"
    );
    assert_eq!(
        s.socket.calls().len(),
        2,
        "only the two positive controls read"
    );
}

/// MG17: a grant revoked, or a grantor suspended, while the read runs
/// yields `refused`, and what was read is not sent.
#[test]
fn mg17_a_grant_gone_during_the_read_answers_refused() {
    for change in ["revoke", "suspend"] {
        let (entered_tx, entered) = mpsc::sync_channel(1);
        let (release_tx, release) = mpsc::channel();
        let s = Granting::start(Behaviour::Gate {
            body: rows(&[("notes", "plan")]),
            entered: entered_tx,
            release: Arc::new(Mutex::new(release)),
        });
        let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
        let (wrap, _) = s.peer.request(s.node().did, content, s.node().now());
        std::thread::scope(|scope| {
            let delivery = scope.spawn(|| deliver(s.node(), &wrap));
            entered.recv().expect("the read started");
            match change {
                "revoke" => assert_eq!(revoke(s.node(), &tenant_a(), &s.grant).status, 200),
                _ => suspend(s.node(), &tenant_a()),
            }
            release_tx.send(()).expect("release");
            delivery.join().expect("delivered");
        });
        let sent = answers(s.node(), &s.peer);
        assert_eq!(sent.len(), 1, "{change}");
        assert_eq!(status(&sent[0]), MemoryAnswerStatus::Refused, "{change}");
        assert_eq!(sent[0].answer.results.len(), 0);
        assert!(
            !sent[0].rumor.content.contains("plan"),
            "the read is discarded"
        );
        let audit = s.memory_audit();
        assert!(audit
            .iter()
            .all(|(action, _)| action != "memory_grant.read"));
        assert!(audit
            .iter()
            .any(|(_, detail)| detail.get("reason").map(String::as_str) == Some("grant_gone")));
    }
}

/// MG18: with egress off, a request is neither read nor answered, and the
/// refusal is audited.
#[test]
fn mg18_with_egress_off_nothing_is_read_or_answered() {
    let g = GrantNode::start();
    let s = Granting::start_on(g, Behaviour::Body(rows(&[("notes", "plan")])));
    let change = json!({"path": "federation.egress_enabled", "value": false});
    crate::support::apply(s.node(), &[change]);
    let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
    let (new, _) = s.send(content);
    assert_eq!(new.len(), 0, "no answer");
    assert_eq!(s.socket.calls().len(), 0, "no read");
    let reasons: Vec<String> = s
        .memory_audit()
        .into_iter()
        .filter_map(|(_, detail)| detail.get("reason").cloned())
        .collect();
    assert_eq!(reasons, ["egress"]);

    crate::support::apply(
        s.node(),
        &[json!({"path": "federation.egress_enabled", "value": true})],
    );
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG18: on a restored node, a request is neither read nor answered: since
/// Step 5 (5a) the wrap is dropped before the signer opens it, so nothing is
/// counted or audited either; once the hold ends (here by a release after a
/// recorded `verify-restore`), the node answers. Positive
/// control: the same node answers before it is restored.
#[test]
fn mg18_on_a_restored_node_nothing_is_read_or_answered() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
    s.node()
        .store()
        .record_restore_before_step_5(
            UnixTime::from_secs(s.node().now()),
            stratum_store::Actor::Operator,
        )
        .expect("a restore record");
    let Granting {
        g,
        peer,
        socket,
        grant,
    } = s;
    let s = Granting {
        g: g.restart(Grants::Enabled),
        peer,
        socket,
        grant,
    };
    s.node().clock.advance(5);
    let before = s.memory_audit().len();
    let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
    let (new, _) = s.send(content);
    assert_eq!(new.len(), 0, "no answer on a restored node");
    assert_eq!(s.socket.calls().len(), 1, "no read after the restore");
    assert_eq!(
        s.memory_audit().len(),
        before,
        "the wrap is dropped unread: nothing is counted or audited"
    );

    {
        let mut store = s.node().store();
        let restore = store.held_restore().expect("hold").expect("held");
        store
            .record_restore_verified(UnixTime::from_secs(s.node().now()), &restore)
            .expect("a verified record");
    }
    let released = s.node().admin_post(
        &crate::common::admin(),
        "/api/v1/restore/release",
        json!({
            "node": s.node().did.to_string(),
            "operation_id": crate::common::op("release"),
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(released.status, 200, "release: {}", released.text());
    s.node().clock.advance(1);
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG18: a peer that no longer allows outbound, or no longer allows the
/// answer kind, gets neither a read nor an answer, counted as
/// `peer_outbound`. Making the peer ineligible revoked the grant (MG7),
/// so the positive control trusts the peer again and grants again.
#[test]
fn mg18_a_peer_without_outbound_or_the_answer_kind_gets_nothing() {
    use crate::support::{add_peer, MEMORY_KINDS};
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let node = s.node();
    let changes: [(&[u16], &str); 2] = [
        (&MEMORY_KINDS, "inbound"),
        (&[stratum_node_core::MEMORY_REQUEST_KIND], "both"),
    ];
    for (kinds, directions) in changes {
        let updated = add_peer(node, s.peer.did, kinds, directions);
        assert_eq!(updated.status, 200, "{}", updated.text());
        let content = Signed::new(&grantee(), &s.search("notes"), node.now()).content();
        let (new, _) = s.send(content);
        assert_eq!(new.len(), 0, "no answer: {directions} {kinds:?}");
        node.clock.advance(1);
    }
    assert_eq!(s.socket.calls().len(), 0, "nothing read");
    node.clock.advance(60);
    block_on(node.handle().prune_memory_now());
    let reasons: Vec<String> = s
        .memory_audit()
        .into_iter()
        .filter(|(action, _)| action == "memory_grant.refused")
        .map(|(_, detail)| detail["counts"].clone())
        .collect();
    assert_eq!(reasons, ["peer_outbound:1", "peer_outbound:1"]);

    trusted_peer(node, s.peer.did);
    let made = create_grant(
        node,
        &tenant_a(),
        &grant_body(node, s.peer.did, grantee().public(), &["notes"]),
    );
    assert_eq!(made.status, 200, "grant again: {}", made.text());
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG19, end to end: the 31st request in a minute under one grant answers
/// `busy`, audited `grant_rate`, and reads nothing; a minute later the
/// grant reads again.
#[test]
fn mg19_the_31st_request_on_one_grant_answers_busy() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    for i in 0..30 {
        assert_eq!(
            status(&s.ask(&s.search("notes"))),
            MemoryAnswerStatus::Ok,
            "request {i}"
        );
    }
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Busy);
    assert_eq!(s.socket.calls().len(), 30, "the 31st read nothing");
    let last = s.memory_audit().pop().expect("an audit record");
    assert_eq!(last.1["reason"], "grant_rate");
    s.node().clock.advance(60);
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG19, end to end: the peer's rate is counted before any memory code
/// audits. 120 requests from one peer in one second, each refused under
/// the grant (an ungranted namespace, recorded one by one), are answered
/// and audited; the 121st, which would be recorded the same way, and a
/// 122nd that would be read, get no answer, no read and no
/// `memory_grant.*` record. The only record either writes is the Step 4a
/// inbox's `federation.message_received`, which the inbox commits before
/// any memory check. A minute later the peer is answered again.
#[test]
fn mg19_the_121st_request_from_a_peer_is_dropped_before_any_audit() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let node = s.node();
    let now = node.now();
    let actions_since = |from: u64| -> Vec<String> {
        node.store()
            .audit_entries(from, 100_000)
            .expect("audit")
            .iter()
            .map(|entry| entry.record().action().to_owned())
            .collect()
    };
    let start = node.audit_len();
    for i in 0..120 {
        let content = Signed::new(&grantee(), &s.search(&format!("other-{i}")), now).content();
        let (wrap, _) = s.peer.request(node.did, content, now);
        deliver(node, &wrap);
    }
    let answered = answers(node, &s.peer);
    assert_eq!(answered.len(), 120, "each is answered");
    assert!(answered
        .iter()
        .all(|opened| status(opened) == MemoryAnswerStatus::Refused));
    let refused = actions_since(start)
        .iter()
        .filter(|action| *action == "memory_grant.refused")
        .count();
    assert_eq!(refused, 120, "one record each");

    let before = node.audit_len();
    for namespace in ["other-120", "notes"] {
        let content = Signed::new(&grantee(), &s.search(namespace), now).content();
        let (new, _) = s.send(content);
        assert_eq!(new.len(), 0, "{namespace}: no answer");
    }
    assert_eq!(
        actions_since(before),
        ["federation.message_received", "federation.message_received"],
        "nothing but the inbox's own record"
    );
    assert_eq!(s.socket.calls().len(), 0, "nothing read");
    node.clock.advance(60);
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
}

/// MG9, the answering side: a node started without `--memory-grant-dir`
/// keeps the grants it holds but reads nothing. A request under a live
/// grant answers `unavailable`, audited with reason `disabled` (not
/// `sidecar`), and no grant socket is asked. Positive control: the same
/// node, before its restart, answers `ok` through the socket.
#[test]
fn mg9_a_node_started_without_grant_sockets_answers_unavailable() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    assert_eq!(status(&s.ask(&s.search("notes"))), MemoryAnswerStatus::Ok);
    assert_eq!(s.socket.calls().len(), 1, "read with the flag");

    let Granting {
        g,
        peer,
        socket,
        grant,
    } = s;
    let s = Granting {
        g: g.restart(Grants::Disabled),
        peer,
        socket,
        grant,
    };
    // The restarted clock starts at the epoch again: move past the
    // second the first request was signed in, so this is a new request.
    s.node().clock.advance(5);
    assert_eq!(
        status(&s.ask(&s.search("notes"))),
        MemoryAnswerStatus::Unavailable
    );
    assert_eq!(s.socket.calls().len(), 1, "no grant socket was asked");
    let last = s.memory_audit().pop().expect("an audit record");
    assert_eq!(last.0, "memory_grant.refused");
    assert_eq!(last.1.get("reason").map(String::as_str), Some("disabled"));
    let held = s
        .node()
        .store()
        .memory_grant(s.grant.parse().expect("grant id"))
        .expect("store")
        .expect("the grant is kept");
    assert_eq!(
        held.view().state,
        stratum_node_core::MemoryGrantState::Active
    );
}

/// The memory prune, one pass driven at the node's clock: an executed
/// request's record is kept for an hour, so a copy inside the signed
/// request's minute is never run twice, and is deleted after it.
#[test]
fn the_prune_forgets_an_executed_request_after_an_hour() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let content = Signed::new(&grantee(), &s.search("notes"), s.node().now()).content();
    let envelope = MemoryRequestEnvelope::parse(&content).expect("an envelope");
    let event = UnverifiedRequest::parse(envelope.authorization(), &RequestPolicy::new())
        .expect("a NIP-98 header")
        .claimed_event_id();
    let (answered, _) = s.send(content);
    assert_eq!(answered.len(), 1, "executed once");
    // Recording the event again succeeds only once its record is gone.
    let gone = |s: &Granting| {
        s.node()
            .store()
            .record_memory_request_seen(event, UnixTime::from_secs(s.node().now()))
            .expect("store")
    };

    s.node().clock.advance(3599);
    block_on(s.node().handle().prune_memory_now());
    assert!(!gone(&s), "kept for the hour");

    s.node().clock.advance(2);
    block_on(s.node().handle().prune_memory_now());
    assert!(gone(&s), "deleted after the hour");
}

/// MG21: a grant socket that is absent or reports an error yields
/// `unavailable`.
#[test]
fn mg21_an_absent_or_failing_grant_socket_answers_unavailable() {
    let s = Granting::start(Behaviour::Error);
    assert_eq!(
        status(&s.ask(&s.search("notes"))),
        MemoryAnswerStatus::Unavailable
    );
    assert_eq!(s.socket.calls().len(), 1, "it was asked");

    let g = GrantNode::start();
    let absent = Granting::start_on(g, Behaviour::Body(rows(&[])));
    std::fs::remove_file(
        absent
            .g
            .grant_dir
            .join(tenant_a().public().to_hex())
            .join("memory-grant.sock"),
    )
    .expect("remove the socket");
    assert_eq!(
        status(&absent.ask(&absent.search("notes"))),
        MemoryAnswerStatus::Unavailable
    );
}

/// MG21: a grant socket slower than the deadline yields `unavailable`.
#[test]
fn mg21_a_slow_grant_socket_answers_unavailable() {
    let g = GrantNode::start_tuned(|options| {
        options.with_memory_read_timeout(std::time::Duration::from_millis(300))
    });
    let s = Granting::start_on(g, Behaviour::Hang);
    let started = std::time::Instant::now();
    assert_eq!(
        status(&s.ask(&s.search("notes"))),
        MemoryAnswerStatus::Unavailable
    );
    let elapsed = started.elapsed();
    assert_eq!(s.socket.calls().len(), 1, "the read reached the socket");
    assert!(
        elapsed >= std::time::Duration::from_millis(300),
        "the deadline fired: {elapsed:?}"
    );
    assert!(elapsed < std::time::Duration::from_secs(10));
}

/// MG21: one grantor holds at most two reads at once. Three requests
/// under one grant against a grant socket that never answers: two reach
/// the socket and time out, the third is refused at once, and all three
/// answer the same bytes, `unavailable`, audited `sidecar` twice and
/// `grantor_busy` once.
#[test]
fn mg21_a_third_read_for_one_grantor_answers_unavailable_at_once() {
    let timeout = std::time::Duration::from_millis(1500);
    let g = GrantNode::start_tuned(move |options| options.with_memory_read_timeout(timeout));
    let s = Granting::start_on(g, Behaviour::Hang);
    let node = s.node();
    let now = node.now();
    let wraps: Vec<_> = (0..3u64)
        .map(|i| {
            let content = Signed::new(&grantee(), &s.search("notes"), now - i).content();
            s.peer.request(node.did, content, now).0
        })
        .collect();
    let elapsed: Vec<std::time::Duration> = std::thread::scope(|scope| {
        let handles: Vec<_> = wraps
            .iter()
            .map(|wrap| {
                scope.spawn(move || {
                    let started = std::time::Instant::now();
                    deliver(node, wrap);
                    started.elapsed()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("delivered"))
            .collect()
    });
    let quick = elapsed.iter().filter(|took| **took < timeout / 2).count();
    assert_eq!(quick, 1, "one refused without waiting: {elapsed:?}");
    let sent = answers(node, &s.peer);
    assert_eq!(sent.len(), 3);
    assert!(
        sent.iter()
            .all(|opened| opened.rumor.content == r#"{"v":1,"status":"unavailable"}"#),
        "{sent:?}"
    );
    assert_eq!(s.socket.calls().len(), 2, "two reads reached the socket");
    let mut reasons: Vec<String> = s
        .memory_audit()
        .into_iter()
        .filter(|(action, _)| action == "memory_grant.refused")
        .map(|(_, detail)| detail["reason"].clone())
        .collect();
    reasons.sort();
    assert_eq!(reasons, ["grantor_busy", "sidecar", "sidecar"]);
}

/// MG22: an answered request writes one `memory_grant.read` record with
/// the grant, grantee, peer, operation, namespace and count, and no
/// query, key or content.
#[test]
fn mg22_an_answered_read_is_audited_without_its_content() {
    let s = Granting::start(Behaviour::Body(rows(&[
        ("notes", "plan"),
        ("notes", "risks"),
    ])));
    let answer = s.ask(&s.search("notes"));
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok);
    let reads: Vec<_> = s
        .memory_audit()
        .into_iter()
        .filter(|(action, _)| action == "memory_grant.read")
        .collect();
    assert_eq!(reads.len(), 1);
    let detail = &reads[0].1;
    assert_eq!(detail["grant"], s.grant);
    assert_eq!(detail["grantee"], grantee().public().to_string());
    assert_eq!(detail["grantor"], tenant_a().public().to_string());
    assert_eq!(detail["peer"], s.peer.did.to_string());
    assert_eq!(detail["op"], "search");
    assert_eq!(detail["namespace"], "notes");
    assert_eq!(detail["results"], "2");
    let text = format!("{detail:?}");
    for secret in ["release plan", "about plan", "risks"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

/// MG23: the inbox row for a memory request has empty content, and the
/// administrator's listing shows the row with empty content.
#[test]
fn mg23_the_inbox_keeps_no_memory_content() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let answer = s.ask(&s.search("notes"));
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok);
    let inbox = s.node().store().federation_inbox(100).expect("inbox");
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].content, "");
    let listing = s.node().admin_get(&admin(), "/api/v1/federation/messages");
    assert_eq!(listing.status, 200);
    let text = listing.text();
    assert!(
        !text.contains("release plan") && !text.contains("about plan"),
        "{text}"
    );
    assert_eq!(listing.json()["inbox"][0]["content"], "");
}

/// MG24: a row from a namespace the request did not name never reaches
/// the asker, even if the grant socket returns it.
#[test]
fn mg24_no_answer_names_a_namespace_the_request_did_not() {
    let s = Granting::start(Behaviour::Body(rows(&[
        ("notes", "plan"),
        ("private", "diary"),
    ])));
    let answer = s.ask(&s.search("notes"));
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok);
    assert!(answer.answer.results.iter().all(|r| r.namespace == "notes"));
    assert!(!answer.rumor.content.contains("private"));
    assert!(!answer.rumor.content.contains("diary"));
    assert_eq!(
        answer.answer.results.len(),
        1,
        "positive control: the granted row"
    );
}

/// MG20, end to end: a retrieve value at the bound, made of characters
/// JSON escapes, arrives cut to fit with its stored length.
#[test]
fn mg20_a_long_escaped_value_arrives_cut_to_the_content_limit() {
    let value = "\"".repeat(3000);
    let s = Granting::start(Behaviour::Body(json!({
        "success": true, "found": true, "namespace": "notes", "key": "plan",
        "value": value, "truncated": true, "value_bytes": 7000
    })));
    let body = retrieve(
        s.node().did,
        s.peer.did,
        tenant_a().public(),
        "notes",
        "plan",
    );
    let answer = s.ask(&body);
    assert_eq!(status(&answer), MemoryAnswerStatus::Ok);
    let escaped = stratum_node_core::federation_content_encoded_len(&answer.rumor.content);
    assert!(
        escaped <= stratum_node_core::MAX_FEDERATION_CONTENT_BYTES,
        "{escaped} bytes as escaped in the rumor"
    );
    assert!(
        answer.rumor.content.len() < 3000,
        "cut well below the raw value's 3,000 bytes, as raw-length fitting would not"
    );
    assert!(answer.answer.truncated);
    assert_eq!(answer.answer.results[0].value_bytes, Some(7000));
    assert_ne!(
        answer.answer.results[0]
            .value
            .as_deref()
            .unwrap_or("")
            .len(),
        0
    );
}

/// The `federation.message_queued` audit records, oldest first.
fn queued_audit(node: &Node) -> usize {
    node.store()
        .audit_entries(0, 100_000)
        .expect("audit")
        .into_iter()
        .filter(|entry| entry.record().action() == "federation.message_queued")
        .count()
}

/// The event ID a request's NIP-98 header names.
fn event_of(content: &str) -> stratum_node_core::EventId {
    let envelope = MemoryRequestEnvelope::parse(content).expect("an envelope");
    UnverifiedRequest::parse(envelope.authorization(), &RequestPolicy::new())
        .expect("a NIP-98 header")
        .claimed_event_id()
}

/// M4: a request refused before any grant is identified (here signed by
/// keys no grant names, and one for another URL) is still answered
/// `refused`, but writes no record of its own: the first refusal from a
/// peer in a minute writes one aggregated `memory_grant.refused` record,
/// the rest are counted and written as one record once the minute has
/// passed, and no answer writes `federation.message_queued`. The keys are
/// not added to the executed-request table. Positive control: a refusal
/// under a real grant (an ungranted namespace) is recorded at once, on
/// its own, naming the grant's principals.
#[test]
fn refusals_before_a_grant_are_answered_and_audited_once_a_minute_per_peer() {
    let s = Granting::start(Behaviour::Body(rows(&[("notes", "plan")])));
    let node = s.node();
    let refused_records = |s: &Granting| {
        s.memory_audit()
            .into_iter()
            .filter(|(action, _)| action == "memory_grant.refused")
            .map(|(_, detail)| detail)
            .collect::<Vec<_>>()
    };
    let queued_before = queued_audit(node);
    let body = s.search("notes");
    let now = node.now();
    let mut contents: Vec<String> = (0..4u8)
        .map(|i| Signed::new(&key(0x50 + i), &body, now).content())
        .collect();
    let signer = grantee();
    let mut wrong_url = Signed::new(&signer, &body, now);
    wrong_url.url = format!("{ORIGIN}/api/v1/memory/grants");
    contents.push(wrong_url.content());
    for content in &contents {
        let (new, _) = s.send(content.clone());
        assert_eq!(new.len(), 1, "still answered");
        assert_eq!(status(&new[0]), MemoryAnswerStatus::Refused);
    }
    assert_eq!(s.socket.calls().len(), 0, "nothing read");
    assert_eq!(
        queued_audit(node),
        queued_before,
        "no queued record per answer"
    );

    let records = refused_records(&s);
    assert_eq!(records.len(), 1, "the first refusal only: {records:?}");
    assert_eq!(records[0]["reason"], "grant");
    assert_eq!(records[0]["count"], "1");
    assert_eq!(records[0]["peer"], s.peer.did.to_string());
    for name in ["grantor", "grantee", "request", "rumor_id"] {
        assert!(!records[0].contains_key(name), "{name} in {:?}", records[0]);
    }

    block_on(node.handle().prune_memory_now());
    assert_eq!(refused_records(&s).len(), 1, "not again inside the minute");
    node.clock.advance(60);
    block_on(node.handle().prune_memory_now());
    let records = refused_records(&s);
    assert_eq!(records.len(), 2, "the rest, once the minute passed");
    assert_eq!(records[1]["reason"], "grant,signature");
    assert_eq!(records[1]["counts"], "grant:3,signature:1");
    assert_eq!(records[1]["count"], "4");
    block_on(node.handle().prune_memory_now());
    assert_eq!(refused_records(&s).len(), 2, "nothing left to write");

    for content in &contents[..4] {
        assert!(
            node.store()
                .record_memory_request_seen(event_of(content), UnixTime::from_secs(node.now()))
                .expect("store"),
            "an unverified key's request was never recorded as executed"
        );
    }

    let answer = s.ask(&s.search("private"));
    assert_eq!(status(&answer), MemoryAnswerStatus::Refused);
    let records = refused_records(&s);
    assert_eq!(records.len(), 3, "recorded at once");
    let last = &records[2];
    assert_eq!(last["reason"], "namespace");
    assert_eq!(last["grantor"], tenant_a().public().to_string());
    assert_eq!(last["grantee"], grantee().public().to_string());
    assert_eq!(
        queued_audit(node),
        queued_before + 1,
        "its answer is queued as before"
    );
}
