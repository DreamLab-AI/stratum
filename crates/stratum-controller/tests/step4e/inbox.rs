//! Inbound federation messages from senders the node does not trust: what
//! is audited (one record per sender a minute, carrying a count) and what
//! is refused unread (a wrap dated ahead of the node's clock).

use std::time::{Duration, Instant};

use stratum_node_core::{DidNostr, NostrSecretKey, DEFAULT_FEDERATION_KIND, MEMORY_REQUEST_KIND};

use crate::answer::suspend;
use crate::common::{active, provisioned, stranger, tenant_a, tenant_b, Node};
use crate::peer::{deliver, PeerSigner};
use crate::support::{add_peer, real_now, GrantNode};

const REJECTED: &str = "federation.message_rejected";

/// The `federation.message_rejected` records so far, oldest first: the
/// `sender` and `count` of each.
fn rejections(node: &Node) -> Vec<(String, u64)> {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .filter(|entry| entry.record().action() == REJECTED)
        .map(|entry| {
            let detail = entry.record().detail();
            (
                detail["sender"].clone(),
                detail["count"].parse().expect("a count"),
            )
        })
        .collect()
}

fn from_unknown(node: &Node, sender: &PeerSigner, at: u64) {
    let (wrap, _) = sender.wrap(
        node.did,
        MEMORY_REQUEST_KIND,
        vec![vec!["p".to_owned(), node.did.to_hex()]],
        "hello".to_owned(),
        at,
    );
    deliver(node, &wrap);
}

/// Finding 16 (adjacent): many wraps from one key the node does not know
/// make one audit record in the minute, not one each; the rest are counted
/// and written, with their count, when the minute has passed.
#[test]
fn fed_rejections_are_one_record_per_sender_a_minute_carrying_a_count() {
    let s = GrantNode::start();
    let node = &s.node;
    let stranger = PeerSigner::start();
    for _ in 0..10 {
        from_unknown(node, &stranger, node.now());
    }
    assert_eq!(
        rejections(node),
        [(stranger.did.to_string(), 1)],
        "the first is written at once, the other nine are held"
    );

    node.clock.advance(61);
    from_unknown(node, &stranger, node.now());
    assert_eq!(
        rejections(node),
        [
            (stranger.did.to_string(), 1),
            (stranger.did.to_string(), 10)
        ],
        "the held nine and the new one, as one record"
    );
}

/// Finding 15: a wrap dated more than ten minutes ahead of the node's clock
/// is refused unread: it is not unwrapped, so nothing is counted for its
/// sender; one dated inside the skew is read (and refused as a stranger's).
/// A peer's signer dates its wraps by the real clock, so the node's clock is
/// set behind it.
#[test]
fn fed_a_wrap_dated_ahead_of_the_clock_is_refused_unread() {
    let s = GrantNode::start();
    let node = &s.node;
    let stranger = PeerSigner::start();
    let real = real_now();
    node.clock.set(real - 2 * 24 * 60 * 60);
    from_unknown(node, &stranger, node.now());
    node.clock.set(real - 11 * 60);
    from_unknown(node, &stranger, node.now());
    assert!(
        rejections(node).is_empty(),
        "dated ahead: never unwrapped, so never counted"
    );
    node.clock.set(real - 5 * 60);
    from_unknown(node, &stranger, node.now());
    assert_eq!(
        rejections(node),
        [(stranger.did.to_string(), 1)],
        "inside the skew the wrap is read"
    );
}

/// The `reason` of every `federation.message_rejected` record, oldest first.
fn rejection_reasons(node: &Node) -> Vec<String> {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .filter(|entry| entry.record().action() == REJECTED)
        .map(|entry| entry.record().detail()["reason"].clone())
        .collect()
}

/// Delivers a kind 14 message from `sender` whose rumor carries one
/// `recipient_member` tag per entry of `recipients`; returns its rumor ID.
fn message_to(node: &Node, sender: &PeerSigner, recipients: &[&str]) -> String {
    let tags: Vec<[&str; 2]> = recipients
        .iter()
        .map(|recipient| ["recipient_member", *recipient])
        .collect();
    let tags: Vec<&[&str]> = tags.iter().map(<[&str; 2]>::as_slice).collect();
    message_tagged(node, sender, &tags)
}

/// Delivers a kind 14 message from `sender` whose rumor carries `extra`
/// after its `p` tag; returns its rumor ID.
fn message_tagged(node: &Node, sender: &PeerSigner, extra: &[&[&str]]) -> String {
    let mut tags = vec![vec!["p".to_owned(), node.did.to_hex()]];
    for tag in extra {
        tags.push(tag.iter().map(|part| (*part).to_owned()).collect());
    }
    let (wrap, rumor_id) = sender.wrap(
        node.did,
        DEFAULT_FEDERATION_KIND,
        tags,
        "for a member".to_owned(),
        node.now(),
    );
    deliver(node, &wrap);
    rumor_id
}

/// D07: a trusted peer's message naming a recipient who is not an active
/// member of this node is refused before anything is stored: no inbox row,
/// no received record and nothing sent back. Unknown, not yet active,
/// suspended, malformed and repeated recipients are all refused the same
/// way. An active member and a message to the node itself are the controls.
#[test]
fn d07_a_message_naming_a_recipient_who_is_not_an_active_member_is_refused() {
    let s = GrantNode::start();
    let node = &s.node;
    let peer = PeerSigner::start();
    let added = add_peer(node, peer.did, &[DEFAULT_FEDERATION_KIND], "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
    active(node, &tenant_a());
    let _ = provisioned(node, &tenant_b());
    let a = tenant_a().public().to_string();
    let b = tenant_b().public().to_string();
    let c = stranger().public().to_string();

    let to_node = message_to(node, &peer, &[]);
    let to_member = message_to(node, &peer, &[&a]);
    assert_eq!(inbox_rows(node, &to_node), 1, "to the node itself");
    assert_eq!(inbox_rows(node, &to_member), 1, "to an active member");

    let stored = node.store().federation_inbox(1_000).expect("inbox").len();
    for (what, recipients) in [
        ("never invited", vec![c.as_str()]),
        ("not yet active", vec![b.as_str()]),
        ("malformed", vec!["not a did"]),
        ("two recipients", vec![a.as_str(), c.as_str()]),
    ] {
        let refused = message_to(node, &peer, &recipients);
        assert_eq!(inbox_rows(node, &refused), 0, "{what}: not stored");
    }
    suspend(node, &tenant_a());
    // A second later, or it would be the control's own rumor again.
    node.clock.advance(1);
    let refused = message_to(node, &peer, &[&a]);
    assert_ne!(refused, to_member, "another message");
    assert_eq!(inbox_rows(node, &refused), 0, "suspended: not stored");

    assert_eq!(
        node.store().federation_inbox(1_000).expect("inbox").len(),
        stored,
        "nothing else was stored"
    );
    let received = node
        .store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .filter(|entry| entry.record().action() == "federation.message_received")
        .count();
    assert_eq!(received, 2, "only the two controls were received");
    assert!(
        node.store()
            .federation_outbox(10)
            .expect("outbox")
            .is_empty(),
        "nothing is sent back to the peer"
    );
    node.clock.advance(61);
    message_to(node, &peer, &[&c]);
    let reasons = rejection_reasons(node);
    assert!(
        !reasons.is_empty() && reasons.iter().all(|r| r == "recipient_not_member"),
        "the administrator's audit says why: {reasons:?}"
    );
}

/// D07: a recipient tag the node cannot take as exactly one member is
/// refused, not stored as the node's own message: extra or missing values,
/// and a tag name that is a near miss for `recipient_member`. Other tags
/// are not recipients and change nothing.
#[test]
fn d07_a_recipient_tag_that_is_not_exact_is_refused() {
    let s = GrantNode::start();
    let node = &s.node;
    let peer = PeerSigner::start();
    let added = add_peer(node, peer.did, &[DEFAULT_FEDERATION_KIND], "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
    active(node, &tenant_a());
    let a = tenant_a().public().to_string();
    let c = stranger().public().to_string();

    let other = message_tagged(node, &peer, &[&["subject", "x"], &["e", "y", "z"]]);
    assert_eq!(inbox_rows(node, &other), 1, "tags that name no recipient");
    let refused: &[&[&str]] = &[
        &["recipient_member", &a, &c],
        &["recipient_member", &a, ""],
        &["recipient_member"],
        &["Recipient_Member", &a],
        &["recipient_member ", &a],
        &["recipient-member", &a],
        &["recipientMember", &a],
        &["recipient_members", &a],
        &["recipient_membr", &a],
        &["recipent_member", &a],
        &["recipient", &a],
    ];
    for tag in refused {
        let rumor = message_tagged(node, &peer, &[tag]);
        assert_eq!(inbox_rows(node, &rumor), 0, "{tag:?}: not stored");
    }
    // A near miss beside a good tag is a second recipient, not a spare one.
    let both = message_tagged(
        node,
        &peer,
        &[&["recipient_member", &a], &["Recipient", &c]],
    );
    assert_eq!(inbox_rows(node, &both), 0, "a good tag and a near miss");
}

/// D07: a sender the node does not trust is refused for what it is, before
/// its message's recipient is looked at, so a member and a stranger are
/// handled identically and nothing about membership is recorded or sent.
#[test]
fn d07_an_untrusted_sender_learns_nothing_of_who_is_a_member() {
    let s = GrantNode::start();
    let node = &s.node;
    active(node, &tenant_a());
    for named in [tenant_a().public(), stranger().public()] {
        let unknown = PeerSigner::start();
        let rumor = message_to(node, &unknown, &[&named.to_string()]);
        assert_eq!(inbox_rows(node, &rumor), 0);
    }
    assert_eq!(rejection_reasons(node), ["unknown_peer", "unknown_peer"]);
    let outbox = node.store().federation_outbox(10).expect("outbox");
    assert_eq!(outbox.len(), 0, "nothing is sent back");
}

/// How many inbox rows carry `rumor_id`.
fn inbox_rows(node: &Node, rumor_id: &str) -> usize {
    node.store()
        .federation_inbox(1_000)
        .expect("inbox")
        .into_iter()
        .filter(|entry| entry.rumor_id == rumor_id)
        .count()
}

/// Issue #90: the relay's history replayed while the node's signer is
/// down is not rejected as unverifiable. Each wrap is held until the
/// signer answers and then committed exactly once; the same wrap
/// delivered again (the next replay) is a duplicate. A wrap that is
/// genuinely bad (addressed to another node) held through the same
/// outage is still rejected once the signer answers, and with the signer
/// up it is rejected at once.
#[test]
fn fed_history_received_while_the_signer_is_down_is_committed_once_it_answers() {
    let mut s = GrantNode::start();
    let peer = PeerSigner::start();
    let added = add_peer(&s.node, peer.did, &[DEFAULT_FEDERATION_KIND], "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
    let now = s.node.now();
    let history: Vec<(stratum_node_core::SignedEvent, String)> = (0..3)
        .map(|n| {
            peer.wrap(
                s.node.did,
                DEFAULT_FEDERATION_KIND,
                Vec::new(),
                format!("history {n}"),
                now,
            )
        })
        .collect();
    let elsewhere: DidNostr = NostrSecretKey::from_hex(&"44".repeat(32))
        .expect("fixed key")
        .public();
    let (bad, bad_id) = peer.wrap(
        elsewhere,
        DEFAULT_FEDERATION_KIND,
        Vec::new(),
        "not for this node".to_owned(),
        now,
    );

    // With the signer up, a bad wrap is refused at once.
    let started = Instant::now();
    deliver(&s.node, &bad);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "refused at once"
    );
    assert_eq!(inbox_rows(&s.node, &bad_id), 0);

    s.volume.stop_signer();
    let node = &s.node;
    let volume = &mut s.volume;
    std::thread::scope(|scope| {
        let held = scope.spawn(|| {
            for (wrap, _) in &history {
                deliver(node, wrap);
            }
            deliver(node, &bad);
        });
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(
            !held.is_finished(),
            "the first wrap is held while the signer is down, not rejected"
        );
        for (_, rumor_id) in &history {
            assert_eq!(inbox_rows(node, rumor_id), 0, "nothing committed yet");
        }
        volume.start_signer();
        held.join().expect("the held deliveries finish");
    });
    for (_, rumor_id) in &history {
        assert_eq!(inbox_rows(node, rumor_id), 1, "committed once");
    }
    assert_eq!(
        inbox_rows(node, &bad_id),
        0,
        "the bad wrap is still refused"
    );

    // The next replay delivers the same history again: duplicates.
    for (wrap, _) in &history {
        deliver(node, wrap);
    }
    for (_, rumor_id) in &history {
        assert_eq!(inbox_rows(node, rumor_id), 1, "still exactly once");
    }
}

/// A socket in front of the real signer that forwards every connection,
/// except one whose request names `poison`: that connection is dropped
/// unanswered, as a signer that fails on one input would.
fn poisoning_proxy(listen: &std::path::Path, real: std::path::PathBuf, poison: String) {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};

    let _ = std::fs::remove_file(listen);
    let listener = UnixListener::bind(listen).expect("bind the proxy");
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(mut client) = client else { return };
            let real = real.clone();
            let poison = poison.clone();
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                // One request: the head, then Content-Length bytes of body.
                let complete = |request: &[u8]| {
                    let text = String::from_utf8_lossy(request);
                    let Some(end) = text.find("\r\n\r\n") else {
                        return false;
                    };
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    request.len() >= end + 4 + length
                };
                while !complete(&request) {
                    match client.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                if String::from_utf8_lossy(&request).contains(&poison) {
                    return;
                }
                let Ok(mut upstream) = UnixStream::connect(&real) else {
                    return;
                };
                if upstream.write_all(&request).is_err() {
                    return;
                }
                let _ = std::io::copy(&mut upstream, &mut client);
            });
        }
    });
}

/// Issue #90, the bound on a hold: a wrap the signer fails on (the
/// connection drops for that wrap alone) while it answers everything else
/// is dropped after a bounded number of tries, and the good wrap behind it
/// is committed. The signer is never down here, so nothing else is held.
#[test]
fn fed_a_wrap_the_signer_fails_on_while_answering_is_dropped_and_the_next_committed() {
    let mut s = GrantNode::start();
    let peer = PeerSigner::start();
    let added = add_peer(&s.node, peer.did, &[DEFAULT_FEDERATION_KIND], "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
    let now = s.node.now();
    let (poison, poison_id) = peer.wrap(
        s.node.did,
        DEFAULT_FEDERATION_KIND,
        Vec::new(),
        "the signer fails on this one".to_owned(),
        now,
    );
    let (good, good_id) = peer.wrap(
        s.node.did,
        DEFAULT_FEDERATION_KIND,
        Vec::new(),
        "and answers this one".to_owned(),
        now,
    );

    // Put the proxy where the node calls the signer.
    let node_socket = s.volume.signer_admin.clone();
    s.volume.stop_signer();
    let real = node_socket.with_file_name("signer-real.sock");
    s.volume.signer_admin = real.clone();
    s.volume.start_signer();
    poisoning_proxy(&node_socket, real, poison.id().to_string());

    let started = Instant::now();
    deliver(&s.node, &poison);
    let held_for = started.elapsed();
    // Three tries and two probes, each answered or dropped at once, and
    // 0.3 s of pauses; far under the bound of three unwraps and two
    // probes at the client's 10 s timeout.
    assert!(held_for < Duration::from_secs(5), "held for {held_for:?}");
    assert_eq!(inbox_rows(&s.node, &poison_id), 0, "dropped, not committed");

    deliver(&s.node, &good);
    assert_eq!(
        inbox_rows(&s.node, &good_id),
        1,
        "the next wrap is committed"
    );
}
