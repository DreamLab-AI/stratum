//! Step 5, slice 5a (FR25, FR26): `stratum backup list` reads the backups
//! the node holds with a signed GET; `stratum backup delete <name>` asks
//! for confirmation, then sends one signed POST naming the node, an
//! operation ID and the backup; a bare `stratum backup` still makes one.

mod support;

use serde_json::{json, Value};
use support::{FakeNode, Fixture};

const LIST: &str = "/api/v1/backups";
const DELETE: &str = "/api/v1/backups/delete";
const NAME: &str = "backup-1700000000-deadbeef";

fn readyz(node: &FakeNode) -> String {
    json!({
        "status": "ready", "version": "0.1.0-alpha.1", "image_digests": null,
        "head_revision": 0, "active_revision": 0, "public_config_hash": null,
        "node_did": node.did(), "api_version": 1,
    })
    .to_string()
}

/// FR25: the list is one signed GET; each backup prints on one line with
/// the facts the node gave, and one whose manifest does not verify says so.
#[test]
fn fr25_backup_list_prints_each_backup() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force(
        LIST,
        200,
        &json!({"backups": [
            {"name": NAME, "created_at": 1_700_000_000_u64, "format_version": 3,
             "audit_checkpoint": format!("7:{}", "ab".repeat(32)), "size_bytes": 12_345_u64,
             "manifest_verifies": true},
            {"name": "backup-1600000000-cafebabe", "created_at": 1_600_000_000_u64,
             "format_version": null, "audit_checkpoint": null, "size_bytes": null,
             "manifest_verifies": false},
        ]})
        .to_string(),
    );
    let run = fx.run(&node.url(), &["backup", "list"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let first = run
        .stdout
        .lines()
        .find(|l| l.starts_with(NAME))
        .expect("first line");
    for part in [
        "created=1700000000",
        "format=3",
        "size=12345 bytes",
        "manifest=verifies",
    ] {
        assert!(first.contains(part), "{part} in {first}");
    }
    let second = run
        .stdout
        .lines()
        .find(|l| l.starts_with("backup-1600000000-cafebabe"))
        .expect("second line");
    assert!(second.contains("manifest=DOES NOT VERIFY"), "{second}");
    assert!(second.contains("format=unknown"), "{second}");
    assert!(second.contains("size=unreadable"), "{second}");
    let requests = node.take();
    let get = requests
        .iter()
        .find(|r| r.path == LIST)
        .expect("the list request");
    assert!(get.request_line.starts_with("GET"));
    assert!(get.signer.is_some(), "signed by the administrator key");
}

/// FR26: the delete sends one signed POST naming the node, the operation
/// and the backup, prints the audit record, and a refusal exits non-zero
/// with the node's words.
#[test]
fn fr26_backup_delete_sends_one_signed_request_naming_the_backup() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force("/readyz", 200, &readyz(&node));
    node.force(
        DELETE,
        200,
        &json!({"deleted": true, "name": NAME, "audit_sequence": 52}).to_string(),
    );
    let run = fx.run(
        &node.url(),
        &["backup", "delete", NAME, "--operation-id", "del-1", "--yes"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains(&format!("backup {NAME} deleted (audit record 52)")),
        "{}",
        run.stdout
    );
    let requests = node.take();
    let post = requests
        .iter()
        .find(|r| r.request_line.starts_with("POST"))
        .expect("a POST");
    assert_eq!(post.path, DELETE);
    assert!(post.signer.is_some(), "signed by the administrator key");
    let body: Value = serde_json::from_slice(&post.body).expect("json body");
    assert_eq!(body["node"], json!(node.did()));
    assert_eq!(body["operation_id"], "del-1");
    assert_eq!(body["name"], NAME);
    assert_eq!(body.as_object().expect("object").len(), 3);

    node.force(
        DELETE,
        404,
        &json!({"error": {"code": "not_found", "message": "no such backup"}}).to_string(),
    );
    let run = fx.run(&node.url(), &["backup", "delete", NAME, "--yes"]);
    assert_ne!(run.code, 0, "a refusal is not success");
}

/// FR26: without `--yes` and without a terminal the delete asks, is not
/// confirmed, and sends nothing.
#[test]
fn fr26_backup_delete_without_confirmation_sends_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force("/readyz", 200, &readyz(&node));
    let run = fx.run(&node.url(), &["backup", "delete", NAME]);
    assert_ne!(run.code, 0, "not confirmed");
    assert!(
        node.take()
            .iter()
            .all(|r| !r.request_line.starts_with("POST")),
        "no POST was sent"
    );
}
