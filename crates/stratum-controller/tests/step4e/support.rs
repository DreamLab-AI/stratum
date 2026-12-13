//! A node with memory grants: the grant socket directory, federation
//! egress on, peers added by the administrator, and grant bodies.

use std::path::PathBuf;

use serde_json::{json, Value};
use stratum_controller::ServeOptions;
use stratum_node_core::{DidNostr, NostrSecretKey, MEMORY_ANSWER_KIND, MEMORY_REQUEST_KIND};

use crate::common::{admin, bind, key, op, Node, PodStandIn, Resp, Start, Volume};

/// The relay every test peer names. Nothing connects to it: the nodes run
/// without `--federation-ca-file`.
pub(crate) const RELAY: &str = "wss://relay.stratum.example";

/// The real time, which a node's manual clock is set to: a peer's signer
/// dates its wraps by the real clock, and a node refuses a wrap dated more
/// than ten minutes ahead of its own.
pub(crate) fn real_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

/// Both memory kinds, as a peer must allow them.
pub(crate) const MEMORY_KINDS: [u16; 2] = [MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND];

/// The peer node grants name: its key is never used to sign here.
pub(crate) fn peer() -> DidNostr {
    key(0x55).public()
}

/// The principal on the peer a grant names.
pub(crate) fn grantee() -> NostrSecretKey {
    key(0x44)
}

/// Whether a node has a memory grant socket directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grants {
    Enabled,
    Disabled,
}

/// A bound node, with pods, federation egress on and, when `grants` is
/// `Enabled`, a memory grant socket directory.
pub(crate) struct GrantNode {
    pub(crate) node: Node,
    pub(crate) grant_dir: PathBuf,
    _grant_tmp: tempfile::TempDir,
    _pod: PodStandIn,
    /// The node's volume, whose signer a test may stop and start again.
    pub(crate) volume: Volume,
}

impl GrantNode {
    pub(crate) fn start() -> Self {
        Self::start_with(Grants::Enabled)
    }

    pub(crate) fn start_with(grants: Grants) -> Self {
        Self::start_full(grants, |options| options)
    }

    /// A node with memory grants and `tune` applied to its options.
    pub(crate) fn start_tuned(tune: impl FnOnce(ServeOptions) -> ServeOptions) -> Self {
        Self::start_full(Grants::Enabled, tune)
    }

    pub(crate) fn start_full(
        grants: Grants,
        tune: impl FnOnce(ServeOptions) -> ServeOptions,
    ) -> Self {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        // Short, as a deployment's must be: the socket path is
        // `<dir>/<64 hex>/memory-grant.sock` and must fit a socket address.
        let grant_tmp = short_dir();
        let grant_dir = grant_tmp.path().to_path_buf();
        let dir = grant_dir.clone();
        let node = Start::new(&volume, &pod)
            .tune(move |options| {
                let options = tune(options);
                if grants == Grants::Enabled {
                    options.with_memory_grant_dir(dir)
                } else {
                    options
                }
            })
            .run();
        node.clock.set(real_now());
        bind(
            &node,
            &volume,
            &[json!({"path": "federation.egress_enabled", "value": true})],
        );
        Self {
            node,
            grant_dir,
            _grant_tmp: grant_tmp,
            _pod: pod,
            volume,
        }
    }

    /// Stops the node and starts it again on the same volume and pod, with
    /// a grant socket directory or without one. The store, and so every
    /// grant and peer, carries over; the new node's clock starts again at
    /// the real time.
    pub(crate) fn restart(self, grants: Grants) -> Self {
        let Self {
            node,
            grant_dir,
            _grant_tmp: grant_tmp,
            _pod: pod,
            volume,
        } = self;
        node.stop();
        let dir = grant_dir.clone();
        let node = Start::new(&volume, &pod)
            .tune(move |options| {
                if grants == Grants::Enabled {
                    options.with_memory_grant_dir(dir)
                } else {
                    options
                }
            })
            .run();
        node.clock.set(real_now());
        Self {
            node,
            grant_dir,
            _grant_tmp: grant_tmp,
            _pod: pod,
            volume,
        }
    }
}

/// The administrator adds `peer` with `kinds` and `directions`.
pub(crate) fn add_peer(node: &Node, peer: DidNostr, kinds: &[u16], directions: &str) -> Resp {
    let body = json!({
        "node": node.did.to_string(),
        "peer": peer.to_string(),
        "relay_url": RELAY,
        "directions": directions,
        "allowed_kinds": kinds,
        "operation_id": op("peer"),
    });
    node.admin_post(
        &admin(),
        "/api/v1/federation/peers",
        body.to_string().as_bytes(),
    )
}

/// Adds `peer` trusted both ways for both memory kinds; asserts success.
pub(crate) fn trusted_peer(node: &Node, peer: DidNostr) {
    let added = add_peer(node, peer, &MEMORY_KINDS, "both");
    assert_eq!(added.status, 200, "add peer: {}", added.text());
}

/// The administrator withdraws `peer`.
pub(crate) fn withdraw_peer(node: &Node, peer: DidNostr) -> Resp {
    let body = json!({
        "node": node.did.to_string(),
        "peer": peer.to_string(),
        "operation_id": op("withdraw"),
    });
    node.admin_post(
        &admin(),
        &format!("/api/v1/federation/peers/{}/withdraw", peer.to_hex()),
        body.to_string().as_bytes(),
    )
}

/// A grant body: `node`, the peer, the grantee and the namespaces, read
/// access, expiring an hour after the node's time.
pub(crate) fn grant_body(
    node: &Node,
    peer: DidNostr,
    grantee: DidNostr,
    namespaces: &[&str],
) -> Value {
    json!({
        "node": node.did.to_string(),
        "peer": peer.to_string(),
        "grantee": grantee.to_string(),
        "namespaces": namespaces,
        "access": "read",
        "expires_at": node.now() + 3600,
        "operation_id": op("grant"),
    })
}

/// A signed tenant `POST` of `body` to `path`.
pub(crate) fn tenant_post(node: &Node, key: &NostrSecretKey, path: &str, body: &Value) -> Resp {
    let body = body.to_string();
    node.tenant(&node.tenant_req(key, "POST", path, Some(body.as_bytes())))
}

/// A signed tenant `GET` of `path`.
pub(crate) fn tenant_get(node: &Node, key: &NostrSecretKey, path: &str) -> Resp {
    node.tenant(&node.tenant_req(key, "GET", path, None))
}

/// `key` grants `body`.
pub(crate) fn create_grant(node: &Node, key: &NostrSecretKey, body: &Value) -> Resp {
    tenant_post(node, key, "/api/v1/memory/grants", body)
}

/// `key` grants the default peer and grantee `namespaces`; asserts success
/// and returns the grant identifier.
pub(crate) fn granted(node: &Node, key: &NostrSecretKey, namespaces: &[&str]) -> String {
    let made = create_grant(
        node,
        key,
        &grant_body(node, peer(), grantee().public(), namespaces),
    );
    assert_eq!(made.status, 200, "grant: {}", made.text());
    made.json()["grant_id"].as_str().expect("id").to_owned()
}

/// `key` revokes `grant`.
pub(crate) fn revoke(node: &Node, key: &NostrSecretKey, grant: &str) -> Resp {
    tenant_post(
        node,
        key,
        &format!("/api/v1/memory/grants/{grant}/revoke"),
        &json!({"node": node.did.to_string(), "operation_id": op("revoke")}),
    )
}

/// A fresh directory under `/tmp`, short enough to hold grant sockets
/// whatever `TMPDIR` is; removed when dropped.
fn short_dir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("mg")
        .tempdir_in("/tmp")
        .expect("short temporary directory");
    assert!(
        dir.path().as_os_str().len() <= stratum_controller::MAX_GRANT_DIR_BYTES,
        "{} is too long for a grant socket directory",
        dir.path().display()
    );
    dir
}

/// The administrator applies `changes` on the head revision.
pub(crate) fn apply(node: &Node, changes: &[Value]) {
    let head = node.admin_get(&admin(), "/api/v1/config").json()["head_revision"]
        .as_u64()
        .expect("head");
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": op("apply"),
        "base_revision": head,
        "changes": changes,
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        body.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
}
