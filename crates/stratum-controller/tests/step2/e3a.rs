//! Helpers for the Step 3a tests: the lifecycle routes, a scripted gate and
//! the audit trail.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::Digest as _;
use stratum_node_core::{DidNostr, NostrSecretKey};
use stratum_store::{Actor, AuditDetail};

use crate::common::{admin, gate_id, op, poll, Node, Poll, Resp};

/// `/api/v1/members/<pk>` followed by `/<action>`, or nothing for the
/// member read.
pub(crate) fn member_path(did: &DidNostr, action: Option<&str>) -> String {
    match action {
        Some(action) => format!("/api/v1/members/{}/{action}", did.to_hex()),
        None => format!("/api/v1/members/{}", did.to_hex()),
    }
}

/// The body of `suspend`, `resume` or `archive` with operation ID `id`.
pub(crate) fn action_body(node: &Node, id: &str) -> Vec<u8> {
    json!({"node": node.did.to_string(), "operation_id": id})
        .to_string()
        .into_bytes()
}

/// Whether a removal asks for an archive or waives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Basis {
    /// `require_archive: true`.
    RequireArchive,
    /// `require_archive: false`.
    Waive,
}

/// The body of `remove` with operation ID `id`.
pub(crate) fn remove_body(node: &Node, id: &str, basis: Basis) -> Vec<u8> {
    let require_archive = basis == Basis::RequireArchive;
    json!({"node": node.did.to_string(), "operation_id": id, "require_archive": require_archive})
        .to_string()
        .into_bytes()
}

/// `POST /members/<pk>/<action>` by the administrator with a fresh
/// operation ID.
pub(crate) fn act(node: &Node, key: &NostrSecretKey, action: &str) -> Resp {
    act_did(node, &key.public(), action)
}

/// As [`act`], for a key given as a DID.
pub(crate) fn act_did(node: &Node, did: &DidNostr, action: &str) -> Resp {
    node.admin_post(
        &admin(),
        &member_path(did, Some(action)),
        &action_body(node, &op(action)),
    )
}

/// Suspends `key`, asserting success; returns the answer.
pub(crate) fn suspend(node: &Node, key: &NostrSecretKey) -> Value {
    let resp = act(node, key, "suspend");
    assert_eq!(resp.status, 200, "suspend: {}", resp.text());
    resp.json()
}

/// Resumes `key`, asserting success.
pub(crate) fn resume(node: &Node, key: &NostrSecretKey) -> Value {
    let resp = act(node, key, "resume");
    assert_eq!(resp.status, 200, "resume: {}", resp.text());
    resp.json()
}

/// `POST /members/<pk>/remove` with a fresh operation ID.
pub(crate) fn remove(node: &Node, key: &NostrSecretKey, basis: Basis) -> Resp {
    node.admin_post(
        &admin(),
        &member_path(&key.public(), Some("remove")),
        &remove_body(node, &op("remove"), basis),
    )
}

/// `GET /members/<pk>`, asserting success.
pub(crate) fn show(node: &Node, did: &DidNostr) -> Value {
    let resp = node.admin_get(&admin(), &member_path(did, None));
    assert_eq!(resp.status, 200, "member read: {}", resp.text());
    resp.json()
}

/// The enforcement `GET /members/<pk>` reports now.
pub(crate) fn enforcement(node: &Node, did: &DidNostr) -> Value {
    show(node, did)["enforcement"].clone()
}

/// The audit records from sequence `from` on: action, actor and detail.
pub(crate) fn audit_since(node: &Node, from: u64) -> Vec<(String, Actor, AuditDetail)> {
    node.store()
        .audit_entries(from, 10_000)
        .expect("audit entries")
        .iter()
        .map(|entry| {
            let record = entry.record();
            (
                record.action().to_owned(),
                record.actor(),
                record.detail().clone(),
            )
        })
        .collect()
}

/// The last audit record: action, actor and detail.
pub(crate) fn last_audit(node: &Node) -> (String, Actor, AuditDetail) {
    let len = node.audit_len();
    audit_since(node, len - 1)
        .pop()
        .expect("at least one audit record")
}

/// Asserts the last audit record is `action` on `did` at `generation`,
/// by the administrator, with an operation ID.
pub(crate) fn assert_audited(node: &Node, action: &str, did: &DidNostr, generation: u64) {
    let (got, actor, detail) = last_audit(node);
    assert_eq!(got, action, "audit action: {detail:?}");
    assert_eq!(
        actor,
        Actor::Principal(admin().public()),
        "actor of {action}"
    );
    assert_eq!(
        detail.get("target").map(String::as_str),
        Some(did.to_string().as_str()),
        "target of {action}"
    );
    assert_eq!(
        detail.get("generation").map(String::as_str),
        Some(generation.to_string().as_str()),
        "generation of {action}"
    );
    assert!(
        detail.contains_key("operation_id"),
        "operation of {action}: {detail:?}"
    );
}

/// The scripted gate's boot identifier.
pub(crate) fn gate_a() -> String {
    gate_id(0xa1)
}

/// A scripted gate's poll from boot identifier `gate`; `applied` names the
/// epoch and revision it holds. Waits at most `wait` seconds.
pub(crate) fn gate_poll(node: &Node, gate: &str, applied: Option<(&str, u64)>, wait: u64) -> Resp {
    poll(
        &node.gate,
        &Poll {
            gate,
            applied,
            drained: false,
            tainted: false,
            wait,
        },
    )
}

/// Gate A's first poll: returns the epoch and revision answered.
pub(crate) fn gate_connect(node: &Node) -> (String, u64) {
    let resp = gate_poll(node, &gate_a(), None, 0);
    assert_eq!(resp.status, 200, "first poll: {}", resp.text());
    let body = resp.json();
    (
        body["epoch"].as_str().expect("epoch").to_owned(),
        body["rev"].as_u64().expect("rev"),
    )
}

/// Gate A polls holding `rev` of `epoch`, without waiting; returns the
/// answer.
pub(crate) fn gate_ack(node: &Node, epoch: &str, rev: u64) -> Value {
    let resp = gate_poll(node, &gate_a(), Some((epoch, rev)), 0);
    assert_eq!(resp.status, 200, "poll: {}", resp.text());
    resp.json()
}

/// The directory entry for `did` in a directory answer, if listed.
pub(crate) fn listed(answer: &Value, did: &DidNostr) -> Option<Value> {
    answer["members"]
        .as_array()
        .expect("members")
        .iter()
        .find(|m| m["pk"] == did.to_hex())
        .cloned()
}

/// The pod directory of `did` under a pod data root.
pub(crate) fn pod_dir(pods_root: &Path, did: &DidNostr) -> PathBuf {
    pods_root.join("pods").join(did.to_hex())
}

/// Every regular file under `dir` with its bytes, relative and sorted; a
/// symbolic link is listed with its target.
pub(crate) fn snapshot(dir: &Path) -> Vec<(String, String)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("entry");
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .expect("under base")
                .to_string_lossy()
                .into_owned();
            let meta = std::fs::symlink_metadata(&path).expect("metadata");
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).expect("link");
                out.push((rel, format!("-> {}", target.display())));
            } else if meta.is_dir() {
                out.push((format!("{rel}/"), String::new()));
                walk(base, &path, out);
            } else {
                let bytes = std::fs::read(&path).expect("file");
                out.push((rel, hex::encode(sha2::Sha256::digest(&bytes))));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}
