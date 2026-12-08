//! The Step 4a administrator message route, held to the content measure
//! the memory kinds use: a message is carried end to end to a real peer
//! signer, so a size that one signer accepts and the other refuses shows
//! up as a failed unwrap, not as a queued message that never arrives.

use serde_json::json;
use stratum_node_core::{
    federation_content_encoded_len, NostrSecretKey, SignedEvent, DEFAULT_FEDERATION_KIND,
    MAX_FEDERATION_CONTENT_BYTES,
};

use crate::common::{admin, key, op, Node, Resp};
use crate::peer::PeerSigner;
use crate::support::{add_peer, GrantNode};

/// The administrator sends `content` of kind 14 to `peer`, naming
/// `recipient` inside the rumor.
fn send(node: &Node, peer: &PeerSigner, content: &str, recipient: &NostrSecretKey) -> Resp {
    let body = json!({
        "node": node.did.to_string(),
        "peer": peer.did.to_string(),
        "kind": DEFAULT_FEDERATION_KIND,
        "content": content,
        "recipient_member": recipient.public().to_string(),
        "operation_id": op("send"),
    });
    node.admin_post(
        &admin(),
        "/api/v1/federation/messages",
        body.to_string().as_bytes(),
    )
}

/// The wraps of kind 14 queued for `peer`, oldest first.
fn queued(node: &Node, peer: &PeerSigner) -> Vec<SignedEvent> {
    let mut entries = node.store().federation_outbox(1000).expect("outbox");
    entries.reverse();
    entries
        .into_iter()
        .filter(|entry| entry.kind == DEFAULT_FEDERATION_KIND && entry.peer == peer.did)
        .map(|entry| serde_json::from_str(&entry.wrap_json).expect("wrap json"))
        .collect()
}

/// A node with federation egress on and a real peer trusted for kind 14.
fn sender() -> (GrantNode, PeerSigner) {
    let g = GrantNode::start();
    let peer = PeerSigner::start();
    let added = add_peer(&g.node, peer.did, &[DEFAULT_FEDERATION_KIND], "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
    (g, peer)
}

/// Content whose length as it sits in the rumor is the content limit
/// exactly, and plain content of the raw limit, are queued and open at
/// the peer; 4,096 raw bytes of quotes, which JSON escaping doubles, are
/// refused at the route with nothing queued.
#[test]
fn an_admin_message_is_held_to_its_length_as_it_sits_in_the_rumor() {
    let (g, peer) = sender();
    let recipient = key(0x33);

    let quotes = "\"".repeat(MAX_FEDERATION_CONTENT_BYTES);
    assert_eq!(
        federation_content_encoded_len(&quotes),
        2 * MAX_FEDERATION_CONTENT_BYTES
    );
    let refused = send(&g.node, &peer, &quotes, &recipient);
    assert_eq!(refused.status, 400, "{}", refused.text());
    assert!(
        refused.text().contains("escaped"),
        "the refusal says how it was measured: {}",
        refused.text()
    );
    assert!(queued(&g.node, &peer).is_empty(), "nothing was queued");

    // Positive controls: at the limit as escaped, worst case of tags.
    let at_limit = "\"".repeat(MAX_FEDERATION_CONTENT_BYTES / 2);
    assert_eq!(
        federation_content_encoded_len(&at_limit),
        MAX_FEDERATION_CONTENT_BYTES
    );
    let plain = "x".repeat(MAX_FEDERATION_CONTENT_BYTES);
    for content in [&at_limit, &plain] {
        let sent = send(&g.node, &peer, content, &recipient);
        assert_eq!(sent.status, 202, "{}", sent.text());
    }
    let wraps = queued(&g.node, &peer);
    assert_eq!(wraps.len(), 2);
    // Both were queued in the same second, so their order is not defined.
    let mut opened: Vec<String> = wraps
        .iter()
        .map(|wrap| {
            let (sender, rumor) = peer
                .try_unwrap(wrap)
                .expect("the peer's signer opens a message at the limit");
            assert_eq!(sender, g.node.did);
            rumor.content
        })
        .collect();
    opened.sort();
    let mut expected = vec![at_limit.clone(), plain];
    expected.sort();
    assert_eq!(opened, expected);

    // One byte over as escaped is refused.
    let over = format!("{at_limit}x");
    let refused = send(&g.node, &peer, &over, &recipient);
    assert_eq!(refused.status, 400, "{}", refused.text());
    assert_eq!(queued(&g.node, &peer).len(), 2);
}
