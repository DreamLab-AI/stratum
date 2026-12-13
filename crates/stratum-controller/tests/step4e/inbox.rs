//! Inbound federation messages from senders the node does not trust: what
//! is audited (one record per sender a minute, carrying a count) and what
//! is refused unread (a wrap dated ahead of the node's clock).

use std::time::{Duration, Instant};

use stratum_node_core::{DidNostr, NostrSecretKey, DEFAULT_FEDERATION_KIND, MEMORY_REQUEST_KIND};

use crate::common::Node;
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
