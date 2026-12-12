//! Inbound federation messages from senders the node does not trust: what
//! is audited (one record per sender a minute, carrying a count) and what
//! is refused unread (a wrap dated ahead of the node's clock).

use stratum_node_core::MEMORY_REQUEST_KIND;

use crate::common::Node;
use crate::peer::{deliver, PeerSigner};
use crate::support::{real_now, GrantNode};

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
