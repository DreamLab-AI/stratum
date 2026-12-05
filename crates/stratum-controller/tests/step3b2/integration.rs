//! Step 3b-2 integration tests: the server-start finish of installations
//! left without a key, and the controller's side of the client
//! reconciliation (each test names the mismatch it pins).
//!
//! **Owner: the Step 3b-2 integration engineer.**

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_core::{ErrorCode, ImageId, NostrSecretKey};
use stratum_signer::client::AdminClient;

use crate::common::{active, admin, op, tenant_a, Node, Resp, Start};
use crate::support::{pods_with_work, WorkNode};

/// How long a test waits for a background task to act.
const ACT: Duration = Duration::from_secs(20);

fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

fn manifest(image: &ImageId) -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image.as_str(),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": "none",
        "max_body_bytes": 65536,
        "limits": {"memory_bytes": 268_435_456, "timeout_secs": 300}
    })
}

/// Approves the report manifest for a fresh image the runner holds;
/// returns the application identifier.
fn approved(work: &WorkNode, byte: u8) -> String {
    work.runner.add_image(image(byte), Vec::new());
    let body = json!({"node": work.node.did.to_string(), "operation_id": op("approve"), "manifest": manifest(&image(byte))});
    let r = work.node.admin_post(
        &admin(),
        "/api/v1/applications",
        body.to_string().as_bytes(),
    );
    assert_eq!(r.status, 200, "approve: {}", r.text());
    r.json()["application"].as_str().expect("id").to_owned()
}

fn tenant_post(node: &Node, key: &NostrSecretKey, path: &str, body: &Value) -> Resp {
    let body = body.to_string();
    node.tenant(&node.tenant_req(key, "POST", path, Some(body.as_bytes())))
}

fn install(node: &Node, key: &NostrSecretKey, operation: &str, application: &str) -> Resp {
    tenant_post(
        node,
        key,
        "/api/v1/installations",
        &json!({"operation_id": operation, "application": application, "schedule_secs": 0}),
    )
}

/// Stops `work`'s node (the volume, runner and pod survive), starts the
/// signer, and starts the node again on the same volume.
fn restart_with_signer(work: WorkNode) -> WorkNode {
    let WorkNode {
        node,
        runner,
        pod,
        mut volume,
    } = work;
    node.stop();
    volume.start_signer();
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .tune(move |options| options.with_pods(pods))
        .run();
    WorkNode {
        node,
        runner,
        pod,
        volume,
    }
}

/// Contract "Installation": the create commits its row before the key
/// exists, and "a restart finishes a row that has no key". The controller
/// stops with the row committed and no key (the signer was down, which
/// leaves the store exactly as a kill between the row and the key does);
/// the next start makes the key, attaches it and offers the grant without
/// any request from the member.
#[test]
fn a_controller_stopped_between_the_row_and_the_key_finishes_it_at_the_next_start() {
    let mut work = WorkNode::start();
    active(&work.node, &tenant_a());
    let application = approved(&work, 0xd1);
    work.volume.stop_signer();
    let r = install(&work.node, &tenant_a(), &op("install"), &application);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "signer_unavailable"),
        "{}",
        r.text()
    );
    let pending = work.node.store().installations_without_key().expect("read");
    assert_eq!(pending.len(), 1, "the row is committed without a key");
    let id = pending[0].id().to_owned();

    let work = restart_with_signer(work);
    wait_for("the row finished at start", ACT, || {
        work.node
            .store()
            .installations_without_key()
            .expect("read")
            .is_empty()
    });
    let finished = work
        .node
        .store()
        .installation(&id)
        .expect("read")
        .expect("installation");
    let pk = finished.app_pk().expect("the key is attached");
    assert!(
        !work
            .node
            .store()
            .grant_records(&id)
            .expect("grants")
            .is_empty(),
        "the grant is offered"
    );
    let keys = AdminClient::new(&work.volume.signer_admin)
        .list_keys()
        .expect("list keys");
    assert!(
        keys.keys.iter().any(|k| k.pk == pk),
        "the signer holds the attached key"
    );
}

/// Client reconciliation, mismatch 1: the controller answered 503
/// `runner_unavailable` and `signer_unavailable`, which node-core's
/// `ErrorCode` did not define, so the client knew neither (exit 21, no
/// hint). Both are now node-core codes; the controller sends exactly the
/// code and status node-core defines, in the standard envelope.
#[test]
fn client_reconciliation_runner_and_signer_unavailable_are_node_core_codes() {
    let mut work = WorkNode::start();
    active(&work.node, &tenant_a());
    let application = approved(&work, 0xd2);

    work.runner.go_down();
    let body = json!({"node": work.node.did.to_string(), "operation_id": op("approve-down"), "manifest": manifest(&image(0xd3))});
    let down = work.node.admin_post(
        &admin(),
        "/api/v1/applications",
        body.to_string().as_bytes(),
    );
    assert_envelope(&down, ErrorCode::RUNNER_UNAVAILABLE);

    work.volume.stop_signer();
    let r = install(&work.node, &tenant_a(), &op("install"), &application);
    assert_envelope(&r, ErrorCode::SIGNER_UNAVAILABLE);
}

/// The answer is node-core's `code` at its status, in the envelope
/// `{"error":{"code","message"}}` with nothing else.
fn assert_envelope(r: &Resp, code: ErrorCode) {
    assert_eq!(r.status, code.status(), "{code}: {}", r.text());
    let body = r.json();
    assert_eq!(body["error"]["code"], code.as_str(), "{}", r.text());
    assert!(body["error"]["message"].is_string(), "{}", r.text());
    assert_eq!(
        body.as_object().map(serde_json::Map::len),
        Some(1),
        "only `error`: {}",
        r.text()
    );
    assert_eq!(
        body["error"].as_object().map(serde_json::Map::len),
        Some(2),
        "only `code` and `message`: {}",
        r.text()
    );
    assert_eq!(
        ErrorCode::from_code(code.as_str()),
        Some(code),
        "a code the client can name"
    );
}

/// Client reconciliation, mismatch 2: the client documented `invalid` as
/// HTTP 422, but plan Q6 (d) has an application's manifest refused with 400
/// `invalid` and `error.field` naming the member (the configuration routes
/// keep 422 with `errors`). The client was wrong and is corrected; this
/// pins the controller's side: 400, `invalid`, a `field`, no `errors`.
#[test]
fn client_reconciliation_a_refused_manifest_is_400_invalid_with_its_field() {
    let work = WorkNode::start();
    work.runner.add_image(image(0xd4), Vec::new());
    let mut bad = manifest(&image(0xd4));
    bad["limits"]["timeout_secs"] = json!(60);
    let body = json!({"node": work.node.did.to_string(), "operation_id": op("approve-bad"), "manifest": bad});
    let r = work.node.admin_post(
        &admin(),
        "/api/v1/applications",
        body.to_string().as_bytes(),
    );
    assert_eq!(r.status, 400, "{}", r.text());
    let body = r.json();
    assert_eq!(body["error"]["code"], "invalid", "{}", r.text());
    assert_eq!(
        body["error"]["field"],
        "limits.timeout_secs",
        "{}",
        r.text()
    );
    assert!(body["error"].get("errors").is_none(), "{}", r.text());
    assert!(body.get("errors").is_none(), "{}", r.text());
}

/// `VerifyRestoreReport::installation_records` holds a type a library user
/// can name from the crate root (the enforcement report's item 3). Fails to
/// compile without the re-export.
#[test]
fn restored_installation_is_named_at_the_crate_root() {
    fn records(
        report: stratum_controller::VerifyRestoreReport,
    ) -> Vec<stratum_controller::RestoredInstallation> {
        report.installation_records
    }
    let _: fn(_) -> _ = records;
}
