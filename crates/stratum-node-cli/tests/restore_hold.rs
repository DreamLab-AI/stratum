//! Step 5, slice 5a (FR4, FR5): `stratum status` shows the restore hold
//! and says federation and memory answers are held; `stratum federation
//! release-hold` sends the administrator's signed release with an
//! operation ID, addressed to the node `/readyz` names.

mod support;

use serde_json::{json, Value};
use support::{FakeNode, Fixture};

const RELEASE: &str = "/api/v1/restore/release";

fn readyz(node: &FakeNode, restored: Option<bool>) -> String {
    let mut body = json!({
        "status": "ready", "version": "0.1.0-alpha.1", "image_digests": null,
        "head_revision": 0, "active_revision": 0, "public_config_hash": null,
        "node_did": node.did(), "api_version": 1,
    });
    if let Some(restored) = restored {
        body["restored"] = json!(restored);
    }
    body.to_string()
}

/// FR5: a held node's status says so, and what is held; one that is not
/// held, or an older node that does not report it, says nothing of it.
#[test]
fn fr5_status_shows_the_hold_and_what_it_holds() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force("/readyz", 200, &readyz(&node, Some(true)));
    let run = fx.run(&node.url(), &["status"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("restore hold: ON"),
        "the hold is shown: {}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("Federation and memory answers are held"),
        "and what it holds: {}",
        run.stdout
    );
    assert!(
        run.stdout.contains("stratum federation release-hold"),
        "and how it ends: {}",
        run.stdout
    );

    for restored in [Some(false), None] {
        node.force("/readyz", 200, &readyz(&node, restored));
        let run = fx.run(&node.url(), &["status"]);
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
        assert!(
            !run.stdout.contains("restore hold"),
            "{restored:?}: {}",
            run.stdout
        );
    }
}

/// FR4: the verb sends one signed POST naming the node and an operation
/// ID, and prints the audit record; a refusal exits with the node's code.
#[test]
fn fr4_release_hold_sends_one_signed_request_naming_the_node() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force("/readyz", 200, &readyz(&node, Some(true)));
    node.force(
        RELEASE,
        200,
        &json!({"released": true, "audit_sequence": 41}).to_string(),
    );
    let run = fx.run(
        &node.url(),
        &[
            "federation",
            "release-hold",
            "--operation-id",
            "release-1",
            "--yes",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains("restore hold released (audit record 41)"),
        "{}",
        run.stdout
    );
    let requests = node.take();
    let post = requests
        .iter()
        .find(|r| r.request_line.starts_with("POST"))
        .expect("a POST");
    assert_eq!(post.path, RELEASE);
    assert!(post.signer.is_some(), "signed by the administrator key");
    let body: Value = serde_json::from_slice(&post.body).expect("json body");
    assert_eq!(body["node"], json!(node.did()));
    assert_eq!(body["operation_id"], "release-1");
    assert_eq!(
        body.as_object().expect("object").len(),
        2,
        "node and operation ID only"
    );

    node.force(
        RELEASE,
        409,
        &json!({"error": {"code": "conflict", "message": "the node is not held after a restore"}})
            .to_string(),
    );
    let run = fx.run(&node.url(), &["federation", "release-hold", "--yes"]);
    assert_ne!(run.code, 0, "a refusal is not success");
    assert!(
        run.stderr.contains("not held after a restore"),
        "{}",
        run.stderr
    );
}
