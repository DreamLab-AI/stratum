//! Step 3b-2 tests of the administrator application routes
//! (`api/catalogue.rs`) and the tenant installation routes
//! (`api/installations.rs`).
//!
//! **Owner: engineer D (Step 3b-2 wave 1).**
//!
//! Each node is a real `stratumd` with pods and work, the in-process
//! signer, `ScriptedRunner` answering `/v1/images` on `runner.sock`, and
//! the manual clock. Every application, installation, consent, run,
//! withdrawal, cleanup and resume goes through the routes; the store is
//! only read, except where a test stands in for a restore.

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_core::{
    ImageId, JobCeilings, NostrSecretKey, OfferedGrant, Sha256Digest, ValidManifest,
};
use stratum_signer::client::AdminClient;
use stratum_signer::wire::KeyState;
use stratum_store::{ConfirmedKeyState, KeyDisableReason};

use crate::common::{
    active, admin, bind, op, operation_body, stranger, tenant_a, tenant_b, Node, PodStandIn, Req,
    Resp, Start, Volume,
};
use crate::enforce::relay::Relay;
use crate::support::{pods_with_work, runner_socket, WorkNode};

// ------------------------------------------------------------- helpers

fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

/// The report application's manifest for `image`, allowing `workspace`.
fn manifest(image: &ImageId, workspace: &str) -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image.as_str(),
        "profile": "job",
        "containers": [
            {"path": "reports-input/", "modes": ["Read"], "operations": ["GET", "HEAD"]},
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": workspace,
        "max_body_bytes": 65536,
        "limits": {"cpus": 1, "memory_bytes": 268_435_456, "pids": 64, "tmp_bytes": 16_777_216, "timeout_secs": 300}
    })
}

fn approve_with(node: &Node, operation: &str, manifest: &Value) -> Resp {
    let body =
        json!({"node": node.did.to_string(), "operation_id": operation, "manifest": manifest})
            .to_string();
    node.admin_post(&admin(), "/api/v1/applications", body.as_bytes())
}

/// Approves the report manifest for a fresh image the runner holds;
/// returns the application identifier.
fn approved(work: &WorkNode, byte: u8, workspace: &str) -> String {
    work.runner.add_image(image(byte), Vec::new());
    let r = approve_with(
        &work.node,
        &op("approve"),
        &manifest(&image(byte), workspace),
    );
    assert_eq!(r.status, 200, "approve: {}", r.text());
    r.json()["application"].as_str().expect("id").to_owned()
}

fn application_action(node: &Node, id: &str, action: &str) -> Resp {
    let body = json!({"node": node.did.to_string(), "operation_id": op(action)}).to_string();
    node.admin_post(
        &admin(),
        &format!("/api/v1/applications/{id}/{action}"),
        body.as_bytes(),
    )
}

fn tenant_post(node: &Node, key: &NostrSecretKey, path: &str, body: &Value) -> Resp {
    let body = body.to_string();
    node.tenant(&node.tenant_req(key, "POST", path, Some(body.as_bytes())))
}

fn tenant_get(node: &Node, key: &NostrSecretKey, path: &str) -> Resp {
    node.tenant(&node.tenant_req(key, "GET", path, None))
}

fn installation_path(id: &str, action: &str) -> String {
    if action.is_empty() {
        format!("/api/v1/installations/{id}")
    } else {
        format!("/api/v1/installations/{id}/{action}")
    }
}

fn install_with(
    node: &Node,
    key: &NostrSecretKey,
    operation: &str,
    application: &str,
    workspace: &str,
) -> Resp {
    tenant_post(
        node,
        key,
        "/api/v1/installations",
        &json!({"operation_id": operation, "application": application, "schedule_secs": 0, "workspace": workspace}),
    )
}

/// Installs `application` for `key`; returns the create answer.
fn install(node: &Node, key: &NostrSecretKey, application: &str) -> Value {
    let r = install_with(node, key, &op("install"), application, "none");
    assert_eq!(r.status, 200, "install: {}", r.text());
    r.json()
}

/// A consent naming `sha`, with `read_back` as given (`true` but in the
/// test of its refusal).
fn consent_body(sha: &str, read_back: &Value) -> Value {
    json!({"operation_id": op("consent"), "grant_sha256": sha, "read_back": read_back})
}

fn consent_with(node: &Node, key: &NostrSecretKey, id: &str, sha: &str) -> Resp {
    tenant_post(
        node,
        key,
        &installation_path(id, "consent"),
        &consent_body(sha, &json!(true)),
    )
}

/// Installs and consents; returns the installation identifier.
fn installed(node: &Node, key: &NostrSecretKey, application: &str) -> String {
    let created = install(node, key, application);
    let id = created["installation"].as_str().expect("id").to_owned();
    let sha = created["grant"]["sha256"].as_str().expect("sha").to_owned();
    let r = consent_with(node, key, &id, &sha);
    assert_eq!(r.status, 200, "consent: {}", r.text());
    id
}

fn action(node: &Node, key: &NostrSecretKey, id: &str, name: &str) -> Resp {
    tenant_post(
        node,
        key,
        &installation_path(id, name),
        &json!({"operation_id": op(name)}),
    )
}

fn cleanup(node: &Node, key: &NostrSecretKey, id: &str, containers: &[&str]) -> Resp {
    tenant_post(
        node,
        key,
        &installation_path(id, "cleanup"),
        &json!({"operation_id": op("cleanup"), "containers": containers, "read_back": true}),
    )
}

fn member_action(node: &Node, key: &NostrSecretKey, name: &str) -> Resp {
    let path = format!("/api/v1/members/{}/{name}", key.public().to_hex());
    node.admin_post(&admin(), &path, &operation_body(node, name))
}

fn app_key(node: &Node, installation: &str) -> stratum_store::AppKey {
    let store = node.store();
    let pk = store
        .installation(installation)
        .expect("read")
        .and_then(|i| i.app_pk())
        .expect("the installation has a key");
    store.app_key(pk).expect("read").expect("the key row")
}

fn signer_state(work: &WorkNode, installation: &str) -> Option<KeyState> {
    let pk = app_key(&work.node, installation).pk();
    AdminClient::new(&work.volume.signer_admin)
        .list_keys()
        .expect("list keys")
        .keys
        .into_iter()
        .find(|k| k.pk == pk)
        .map(|k| k.state)
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

// ---------------------------------------------------------------- tests

/// One change to a valid manifest.
type Edit = Box<dyn Fn(&mut Value)>;

/// E3b.5: approval refuses every manifest in the validation list with 400
/// `invalid` and an `error.field` naming the member that broke the rule,
/// an image the runner does not report with 409 `image_absent`, an image
/// that declares a volume with 409 `image_has_volumes`, and a node whose
/// runner does not answer with 503 `runner_unavailable`; nothing is stored
/// or audited on any refusal. A valid manifest is approved, a resend is
/// answered the same without asking the runner again, and the list shows
/// it with its manifest and installation count.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario, step by step")]
fn e3b_5_approval_refuses_each_invalid_manifest_and_image_and_stores_nothing() {
    let work = WorkNode::start();
    let node = &work.node;
    let good = image(0xab);
    work.runner.add_image(good.clone(), Vec::new());
    let base = manifest(&good, "none");
    let edits: Vec<(&str, Edit)> = vec![
        (
            "Control mode",
            Box::new(|m| m["containers"][1]["modes"] = json!(["Read", "Control"])),
        ),
        (
            "Append mode",
            Box::new(|m| m["containers"][1]["modes"] = json!(["Read", "Append"])),
        ),
        (
            "leading slash",
            Box::new(|m| m["containers"][0]["path"] = json!("/reports-input/")),
        ),
        (
            "no terminal slash",
            Box::new(|m| m["containers"][0]["path"] = json!("reports-input")),
        ),
        (
            "dot segment",
            Box::new(|m| m["containers"][0]["path"] = json!("a/../b/")),
        ),
        (
            "percent",
            Box::new(|m| m["containers"][0]["path"] = json!("a%2Fb/")),
        ),
        (
            "profile",
            Box::new(|m| m["containers"][0]["path"] = json!("profile/x/")),
        ),
        (
            "empty inner segment",
            Box::new(|m| m["containers"][0]["path"] = json!("a//b/")),
        ),
        (
            "PATCH",
            Box::new(|m| m["containers"][0]["operations"] = json!(["GET", "PATCH"])),
        ),
        (
            "PUT without Write",
            Box::new(|m| m["containers"][0]["operations"] = json!(["GET", "PUT"])),
        ),
        (
            "DELETE without Write",
            Box::new(|m| m["containers"][0]["operations"] = json!(["DELETE"])),
        ),
        (
            "duplicate path",
            Box::new(|m| m["containers"][1]["path"] = json!("reports-input/")),
        ),
        ("zero limit", Box::new(|m| m["limits"]["pids"] = json!(0))),
        (
            "negative limit",
            Box::new(|m| m["limits"]["memory_bytes"] = json!(-1)),
        ),
        (
            "limit above the ceiling",
            Box::new(|m| m["limits"]["cpus"] = json!(5)),
        ),
        (
            "tmp at memory",
            Box::new(|m| m["limits"]["tmp_bytes"] = json!(268_435_456)),
        ),
        (
            "timeout below 240",
            Box::new(|m| m["limits"]["timeout_secs"] = json!(239)),
        ),
        ("unknown member", Box::new(|m| m["extra"] = json!(1))),
        (
            "profile other than job",
            Box::new(|m| m["profile"] = json!("service")),
        ),
        (
            "nine containers",
            Box::new(|m| {
                m["containers"] = json!((0..9).map(|n| json!({"path": format!("c{n}/"), "modes": ["Read"], "operations": ["GET"]})).collect::<Vec<_>>());
            }),
        ),
    ];
    let audit = node.audit_len();
    for (case, edit) in &edits {
        let mut bad = base.clone();
        edit(&mut bad);
        let expected = ValidManifest::from_value(&bad, &JobCeilings::DEFAULT)
            .expect_err("node-core refuses it too");
        let r = approve_with(node, &op("bad"), &bad);
        assert_eq!(r.status, 400, "{case}: {}", r.text());
        assert_eq!(r.code(), "invalid", "{case}");
        assert_eq!(
            r.json()["error"]["field"],
            expected.field(),
            "{case}: the field"
        );
        assert!(
            r.json()["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains(expected.rule().as_str())),
            "{case}: the rule is named: {}",
            r.text()
        );
    }
    let absent = approve_with(node, &op("absent"), &manifest(&image(0xcd), "none"));
    assert_eq!(
        (absent.status, absent.code().as_str()),
        (409, "image_absent"),
        "{}",
        absent.text()
    );
    work.runner.add_image(image(0xef), vec!["/data".to_owned()]);
    let volumes = approve_with(node, &op("volumes"), &manifest(&image(0xef), "none"));
    assert_eq!(
        (volumes.status, volumes.code().as_str()),
        (409, "image_has_volumes"),
        "{}",
        volumes.text()
    );
    work.runner.go_down();
    let down = approve_with(node, &op("down"), &base);
    assert_eq!(
        (down.status, down.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        down.text()
    );
    work.runner.come_up();
    assert_eq!(node.audit_len(), audit, "no refusal is audited");
    let listed = node.admin_get(&admin(), "/api/v1/applications");
    assert_eq!(listed.json()["applications"], json!([]), "nothing stored");

    let operation = op("approve");
    let first = approve_with(node, &operation, &base);
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["state"], "approved");
    assert_eq!(first.json()["image_id"], good.as_str());
    work.runner.go_down();
    let again = approve_with(node, &operation, &base);
    work.runner.come_up();
    assert_eq!(
        (again.status, &again.body),
        (200, &first.body),
        "a resend replays without the runner"
    );
    let listed = node.admin_get(&admin(), "/api/v1/applications").json();
    let apps = listed["applications"].as_array().expect("list");
    assert_eq!(apps.len(), 1, "one application: {listed}");
    assert_eq!(apps[0]["application"], first.json()["application"]);
    assert_eq!(apps[0]["state"], "approved");
    assert_eq!(apps[0]["installations"], 0);
    assert_eq!(apps[0]["manifest"]["containers"][1]["path"], "reports/");
}

/// E3b.5: withdraw, approve again and disable behave as the Application
/// table says. A withdrawn application takes no new installation (409
/// `application_unavailable`) and keeps its existing ones; approving it
/// again touches no key; disable adds the reason `application` to every
/// key of its installations, revokes every live lease, cancels every
/// pending or running job, and is terminal.
#[test]
fn e3b_5_withdraw_approve_again_and_disable_follow_the_application_table() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    let first = installed(node, &tenant_a(), &application);
    let rev_before = app_key(node, &first).key_rev();

    let r = application_action(node, &application, "withdraw");
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "withdrawn"})),
        "withdraw"
    );
    let r = install_with(node, &tenant_a(), &op("install"), &application, "none");
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "application_unavailable"),
        "{}",
        r.text()
    );
    let r = application_action(node, &application, "withdraw");
    assert_eq!(r.status, 409, "withdraw twice: {}", r.text());
    assert!(
        app_key(node, &first).reasons().is_empty(),
        "existing installations keep running"
    );

    let r = application_action(node, &application, "approve");
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "approved"})),
        "approve again"
    );
    assert_eq!(
        app_key(node, &first).key_rev(),
        rev_before,
        "approving again touches no key"
    );
    let second = installed(node, &tenant_a(), &application);

    let run = action_body(node, &tenant_a(), &first, "run", json!({"period": 1}));
    assert_eq!(run.status, 200, "run: {}", run.text());
    let job = run.json()["job"].as_str().expect("job").to_owned();

    let r = application_action(node, &application, "disable");
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "disabled"})),
        "disable"
    );
    for installation in [&first, &second] {
        assert!(
            app_key(node, installation)
                .reasons()
                .contains(&KeyDisableReason::Application),
            "the key gains `application`"
        );
    }
    let store = node.store();
    assert!(
        store
            .current_leases_of(tenant_a().public())
            .expect("read")
            .is_empty(),
        "every live lease is revoked"
    );
    assert_eq!(
        store
            .job(&job)
            .expect("read")
            .expect("job")
            .state()
            .as_str(),
        "cancelled",
        "the pending or running job is cancelled"
    );
    let r = application_action(node, &application, "approve");
    assert_eq!(r.status, 409, "disabled is terminal: {}", r.text());
    let r = install_with(node, &tenant_a(), &op("install"), &application, "none");
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "application_unavailable")
    );
    let view = tenant_get(node, &tenant_a(), &installation_path(&first, "")).json();
    assert_eq!(view["key_reasons"], json!(["application"]), "{view}");
    assert!(
        view["enforcement"].is_object(),
        "a disabled application's installation shows its parts: {view}"
    );
}

fn action_body(node: &Node, key: &NostrSecretKey, id: &str, name: &str, mut body: Value) -> Resp {
    body["operation_id"] = json!(op(name));
    tenant_post(node, key, &installation_path(id, name), &body)
}

/// E3b.6: only the member can create, consent to, run, withdraw, clean up,
/// resume, show or list the jobs of an installation. Another member's key
/// and the administrator's key (here also an active member) are refused
/// 403 on someone else's installation, and a key that is no member 403;
/// none of these refusals changes the store. A suspended member's tenant
/// routes are 403 `suspended`. No administrator route on the loopback API
/// creates, consents to, runs, withdraws, cleans up or resumes an
/// installation, and the catalogue is not served there.
#[test]
fn e3b_6_only_the_owner_acts_on_an_installation_and_no_administrator_route_does() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    active(node, &tenant_b());
    active(node, &admin());
    let application = approved(&work, 0xab, "none");
    let created = install(node, &tenant_a(), &application);
    let id = created["installation"].as_str().expect("id").to_owned();
    let sha = created["grant"]["sha256"].as_str().expect("sha").to_owned();

    let audit = node.audit_len();
    for other in [tenant_b(), admin()] {
        let r = consent_with(node, &other, &id, &sha);
        assert_eq!(r.status, 403, "consent by another key: {}", r.text());
        for name in ["run", "withdraw", "resume"] {
            let body = if name == "run" {
                json!({"period": 1})
            } else {
                json!({})
            };
            let r = action_body(node, &other, &id, name, body);
            assert_eq!(r.status, 403, "{name} by another key: {}", r.text());
        }
        let r = cleanup(node, &other, &id, &["reports/"]);
        assert_eq!(r.status, 403, "cleanup by another key: {}", r.text());
        for path in [installation_path(&id, ""), installation_path(&id, "jobs")] {
            let r = tenant_get(node, &other, &path);
            assert_eq!(r.status, 403, "GET {path} by another key: {}", r.text());
        }
        let list = tenant_get(node, &other, "/api/v1/installations");
        assert_eq!(
            list.json()["installations"],
            json!([]),
            "another key lists none of A's"
        );
    }
    let r = consent_with(node, &stranger(), &id, &sha);
    assert_eq!(
        (r.status, r.code().as_str()),
        (403, "forbidden"),
        "a key that is no member"
    );
    let r = tenant_get(node, &stranger(), "/api/v1/catalogue");
    assert_eq!(
        (r.status, r.code().as_str()),
        (403, "forbidden"),
        "the catalogue needs a member"
    );
    assert_eq!(node.audit_len(), audit, "no refusal changes the store");

    for (method, path) in [
        ("POST", "/api/v1/installations".to_owned()),
        ("POST", installation_path(&id, "consent")),
        ("POST", installation_path(&id, "run")),
        ("POST", installation_path(&id, "withdraw")),
        ("POST", installation_path(&id, "cleanup")),
        ("POST", installation_path(&id, "resume")),
        ("GET", installation_path(&id, "")),
        ("GET", installation_path(&id, "jobs")),
        ("GET", "/api/v1/catalogue".to_owned()),
    ] {
        let r = if method == "POST" {
            node.admin_post(
                &admin(),
                &path,
                json!({"operation_id": op("admin")}).to_string().as_bytes(),
            )
        } else {
            node.admin_get(&admin(), &path)
        };
        assert_eq!(
            r.status,
            404,
            "loopback {method} {path} is no route: {}",
            r.text()
        );
    }

    let r = consent_with(node, &tenant_a(), &id, &sha);
    assert_eq!(r.status, 200, "the owner consents: {}", r.text());
    let r = member_action(node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    for r in [
        tenant_get(node, &tenant_a(), "/api/v1/installations"),
        tenant_get(node, &tenant_a(), &installation_path(&id, "")),
        tenant_get(node, &tenant_a(), "/api/v1/catalogue"),
        action_body(node, &tenant_a(), &id, "run", json!({"period": 1})),
        action(node, &tenant_a(), &id, "withdraw"),
        install_with(node, &tenant_a(), &op("install"), &application, "none"),
    ] {
        assert_eq!(
            (r.status, r.code().as_str()),
            (403, "suspended"),
            "{}",
            r.text()
        );
    }
}

/// E3b.6 (route inventory, Step 3b-3): the workspace slot routes are the
/// reverse of the installation routes: the administrator's, on the
/// loopback API alone. On the tenant socket they are no route, whoever
/// signs; on the loopback API a member's signature is refused and nothing
/// is stored.
#[test]
fn e3b_6_the_workspace_slot_routes_are_the_administrators_on_the_loopback_api_alone() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    active(node, &admin());
    let audit = node.audit_len();
    let member = tenant_a().public().to_hex();
    for (method, path) in [
        ("GET", "/api/v1/workspace/slots".to_owned()),
        ("POST", format!("/api/v1/members/{member}/wipe-workspace")),
        ("POST", "/api/v1/workspace/slots/slot0/wipe".to_owned()),
        ("POST", "/api/v1/workspace/slots/slot0/reinstate".to_owned()),
    ] {
        let body = json!({"operation_id": op("slot"), "quarantined": true}).to_string();
        let body = (method == "POST").then_some(body.as_bytes());
        for signer in [tenant_a(), admin()] {
            let r = node.tenant(&node.tenant_req(&signer, method, &path, body));
            assert_eq!(
                r.status,
                404,
                "tenant socket {method} {path} is no route: {}",
                r.text()
            );
        }
        let r = match body {
            Some(body) => node.admin_post(&tenant_a(), &path, body),
            None => node.admin_get(&tenant_a(), &path),
        };
        assert_eq!(
            (r.status, r.code().as_str()),
            (403, "forbidden"),
            "loopback {method} {path} signed by a member: {}",
            r.text()
        );
    }
    assert_eq!(node.audit_len(), audit, "no refusal changes the store");
}

/// E3b.6 (create and consent): the create answer carries the installation,
/// the application key's DID and the offered grant (the per-container
/// rules in manifest order and the hash of their join); the key exists at
/// the signer, disabled. A resend by operation ID answers the same
/// installation. Consent refuses a hash that is not the offered one (409,
/// nothing stored) and `read_back: false` (400), then answers `active`
/// only once the signer has confirmed the key enabled. The member's list,
/// show and jobs, the catalogue and the administrator's list show it.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario, step by step")]
fn e3b_6_create_offers_the_grant_and_consent_answers_once_the_key_is_confirmed() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    let catalogue = tenant_get(node, &tenant_a(), "/api/v1/catalogue").json();
    assert_eq!(
        catalogue["applications"][0]["application"],
        application.as_str(),
        "{catalogue}"
    );

    let operation = op("install");
    let r = install_with(node, &tenant_a(), &operation, &application, "none");
    assert_eq!(r.status, 200, "{}", r.text());
    let created = r.json();
    assert_eq!(created["state"], "pending_consent");
    let id = created["installation"].as_str().expect("id").to_owned();
    let app_did = created["app_did"].as_str().expect("app_did").to_owned();
    assert!(app_did.starts_with("did:nostr:"), "{app_did}");
    let containers = created["grant"]["containers"]
        .as_array()
        .expect("containers");
    assert_eq!(containers.len(), 2);
    assert_eq!(containers[0]["path"], "reports-input/");
    assert_eq!(containers[1]["path"], "reports/");
    let grant: OfferedGrant = serde_json::from_value(created["grant"].clone()).expect("grant");
    assert_eq!(
        grant.sha256,
        Sha256Digest::of(grant.turtle.as_bytes()),
        "the hash is of the combined text"
    );
    assert_eq!(
        OfferedGrant::from_containers(grant.containers.clone()),
        grant,
        "the combined grant is the join of the containers"
    );
    assert!(grant.turtle.contains(&app_did), "the rule names the key");
    assert_eq!(
        signer_state(&work, &id),
        Some(KeyState::Disabled),
        "the key starts disabled"
    );

    let again = install_with(node, &tenant_a(), &operation, &application, "none");
    assert_eq!(
        (again.status, again.json()),
        (200, created.clone()),
        "a resend answers the same installation"
    );

    let audit = node.audit_len();
    let wrong = consent_with(node, &tenant_a(), &id, &"00".repeat(32));
    assert_eq!(wrong.status, 409, "{}", wrong.text());
    let unread = tenant_post(
        node,
        &tenant_a(),
        &installation_path(&id, "consent"),
        &consent_body(grant.sha256.to_hex().as_str(), &json!(false)),
    );
    assert_eq!(unread.status, 400, "{}", unread.text());
    assert_eq!(node.audit_len(), audit, "a refused consent stores nothing");

    let operation = op("consent");
    let body = json!({"operation_id": operation, "grant_sha256": grant.sha256.to_hex(), "read_back": true});
    let consent = tenant_post(node, &tenant_a(), &installation_path(&id, "consent"), &body);
    assert_eq!(
        (consent.status, consent.json()),
        (200, json!({"state": "active", "workspace": null})),
        "{}",
        consent.text()
    );
    let key = app_key(node, &id);
    let confirmed = key.confirmed().expect("confirmed before the answer");
    assert_eq!(confirmed.state, ConfirmedKeyState::Enabled);
    assert!(
        confirmed.rev >= key.key_rev(),
        "confirmed at the key's revision"
    );
    assert_eq!(signer_state(&work, &id), Some(KeyState::Enabled));
    let replay = tenant_post(node, &tenant_a(), &installation_path(&id, "consent"), &body);
    assert_eq!(
        (replay.status, &replay.body),
        (200, &consent.body),
        "a resend replays"
    );
    let record = node
        .store()
        .consent_record(&id)
        .expect("read")
        .expect("stored");
    assert_eq!(
        record.request,
        body.to_string().into_bytes(),
        "the request is stored verbatim"
    );
    assert!(
        String::from_utf8(record.event)
            .expect("text")
            .starts_with("Nostr "),
        "with its signature event"
    );

    let view = tenant_get(node, &tenant_a(), &installation_path(&id, "")).json();
    assert_eq!(view["state"], "active", "{view}");
    assert_eq!(view["app_did"], app_did.as_str());
    assert_eq!(view["grant"], "consented");
    assert_eq!(view["owner"], tenant_a().public().to_string());
    assert_eq!(view["enforcement"], Value::Null);
    let list = tenant_get(node, &tenant_a(), "/api/v1/installations").json();
    assert_eq!(
        list["installations"].as_array().map(Vec::len),
        Some(1),
        "{list}"
    );
    let jobs = tenant_get(node, &tenant_a(), &installation_path(&id, "jobs")).json();
    assert_eq!(jobs, json!({"installation": id, "jobs": []}));
    let admin_list = node.admin_get(&admin(), "/api/v1/installations").json();
    let row = &admin_list["installations"][0];
    assert_eq!(row["installation"], id.as_str(), "{admin_list}");
    assert_eq!(row["owner"], tenant_a().public().to_string());
    assert_eq!(row["state"], "active");
    assert_eq!(row["key_reasons"], json!([]));
    assert_eq!(row["grant"], "consented");
    assert_eq!(row["jobs"]["pending"], 0);
}

/// Contract, Installation (intent first): a create whose key the signer
/// does not make answers 503 `signer_unavailable` and leaves the row with
/// no key; the resend, with the signer back, finishes it with a key and
/// answers the same installation.
#[test]
fn e3b_6_a_create_the_signer_misses_is_finished_by_its_resend() {
    let mut work = WorkNode::start();
    active(&work.node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    work.volume.stop_signer();
    let operation = op("install");
    let r = install_with(&work.node, &tenant_a(), &operation, &application, "none");
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "signer_unavailable"),
        "{}",
        r.text()
    );
    let pending = work.node.store().installations_without_key().expect("read");
    assert_eq!(pending.len(), 1, "the intent is committed");
    work.volume.start_signer();
    let r = install_with(&work.node, &tenant_a(), &operation, &application, "none");
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(
        r.json()["installation"],
        pending[0].id(),
        "the same installation"
    );
    assert_eq!(
        work.node.store().installations_without_key().expect("read"),
        Vec::new(),
        "the row has its key"
    );
}

/// E3b.28a (controller half): with a runner that reports no slots, an
/// installation asking for a workspace is refused 409
/// `workspace_unavailable`; one asking for more than the manifest allows
/// is 400; neither stores anything; workspace `none` installs.
#[test]
fn e3b_28a_a_workspace_request_is_refused_workspace_unavailable() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    let application = approved(&work, 0xab, "read");
    let audit = node.audit_len();
    let r = install_with(node, &tenant_a(), &op("install"), &application, "read");
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_unavailable"),
        "{}",
        r.text()
    );
    let r = install_with(node, &tenant_a(), &op("install"), &application, "write");
    assert_eq!(r.status, 400, "more than the manifest allows: {}", r.text());
    assert_eq!(node.audit_len(), audit, "nothing stored");
    assert_eq!(
        node.store().installations().expect("read"),
        Vec::new(),
        "no installation"
    );
    let r = install_with(node, &tenant_a(), &op("install"), &application, "none");
    assert_eq!(r.status, 200, "{}", r.text());
}

/// E3b.24 (controller half), contract "Withdrawal, step by step": the
/// withdrawal answers `withdrawn`, `enforcing` and every granted container
/// as pending cleanup; the view keeps `app_did` for the client's cleanup.
/// Cleanup takes one container per call and answers `withdrawn` with the
/// rest until none is left, then `cleanup_reported`. The pending list
/// survives a controller restart; while the owner is suspended cleanup is
/// 403 `suspended`, and it goes on after the resume.
#[test]
#[expect(clippy::too_many_lines, reason = "one scenario, step by step")]
fn e3b_24_cleanup_stays_pending_per_container_across_a_restart_and_a_suspension() {
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    let id = installed(&work.node, &tenant_a(), &application);
    let app_did =
        tenant_get(&work.node, &tenant_a(), &installation_path(&id, "")).json()["app_did"].clone();

    let operation = op("withdraw");
    let body = json!({"operation_id": operation});
    let withdrawn = tenant_post(
        &work.node,
        &tenant_a(),
        &installation_path(&id, "withdraw"),
        &body,
    );
    assert_eq!(
        (withdrawn.status, withdrawn.json()),
        (
            200,
            json!({"state": "withdrawn", "authorisation": "enforcing", "cleanup_pending": ["reports-input/", "reports/"]})
        ),
        "{}",
        withdrawn.text()
    );
    let replay = tenant_post(
        &work.node,
        &tenant_a(),
        &installation_path(&id, "withdraw"),
        &body,
    );
    assert_eq!(replay.body, withdrawn.body, "a resend replays");
    let again = action(&work.node, &tenant_a(), &id, "withdraw");
    assert_eq!(again.status, 409, "withdrawn is terminal: {}", again.text());
    assert!(
        app_key(&work.node, &id)
            .reasons()
            .contains(&KeyDisableReason::Withdrawal),
        "the key carries `withdrawal`"
    );
    let view = tenant_get(&work.node, &tenant_a(), &installation_path(&id, "")).json();
    assert_eq!(view["grant"], "withdrawn", "{view}");
    assert_eq!(view["app_did"], app_did, "the view keeps app_did");
    assert_eq!(
        view["cleanup_pending"],
        json!(["reports-input/", "reports/"])
    );
    assert!(
        view["enforcement"].is_object(),
        "the withdrawal shows its parts: {view}"
    );

    let r = cleanup(&work.node, &tenant_a(), &id, &["reports-input/"]);
    assert_eq!(
        (r.status, r.json()),
        (
            200,
            json!({"grant": "withdrawn", "cleanup_pending": ["reports/"]})
        ),
        "{}",
        r.text()
    );
    let r = cleanup(&work.node, &tenant_a(), &id, &["elsewhere/"]);
    assert_eq!(
        r.status,
        400,
        "a container the installation never granted: {}",
        r.text()
    );

    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    node.stop();
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .tune(move |options| options.with_pods(pods))
        .run();
    let view = tenant_get(&node, &tenant_a(), &installation_path(&id, "")).json();
    assert_eq!(
        view["cleanup_pending"],
        json!(["reports/"]),
        "pending across a restart: {view}"
    );

    let r = member_action(&node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let r = cleanup(&node, &tenant_a(), &id, &["reports/"]);
    assert_eq!(
        (r.status, r.code().as_str()),
        (403, "suspended"),
        "{}",
        r.text()
    );
    let r = member_action(&node, &tenant_a(), "resume");
    assert_eq!(r.status, 200, "resume: {}", r.text());
    let r = cleanup(&node, &tenant_a(), &id, &["reports/"]);
    assert_eq!(
        (r.status, r.json()),
        (
            200,
            json!({"grant": "cleanup_reported", "cleanup_pending": []})
        ),
        "{}",
        r.text()
    );
    let view = tenant_get(&node, &tenant_a(), &installation_path(&id, "")).json();
    assert_eq!(
        (view["grant"].clone(), view["cleanup_pending"].clone()),
        (json!("cleanup_reported"), json!([]))
    );
    node.stop();
    drop(runner);
}

/// E3b.4a (controller half), contract "Restore": after a restore only the
/// owner's `resume` re-enables a key, by removing `restore` alone, and only
/// for an `active` installation: a withdrawn one is refused, a key that
/// also carries `application` stays disabled, and a second resume finds no
/// restore reason. The resumed key is confirmed enabled at the signer.
#[test]
fn e3b_4a_resume_removes_restore_only_and_only_for_an_active_installation() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    let kept = installed(node, &tenant_a(), &application);
    let withdrawn = installed(node, &tenant_a(), &application);
    let other = approved(&work, 0xac, "none");
    let disabled = installed(node, &tenant_a(), &other);
    let r = action(node, &tenant_a(), &withdrawn, "withdraw");
    assert_eq!(r.status, 200, "{}", r.text());
    let r = application_action(node, &other, "disable");
    assert_eq!(r.status, 200, "{}", r.text());
    let r = action(node, &tenant_a(), &kept, "resume");
    assert_eq!(r.status, 409, "no restore reason yet: {}", r.text());

    // Stand in for the restore's step that marks every key `restore`.
    node.store()
        .mark_all_app_keys_restored_with_operation(
            stratum_node_core::UnixTime::from_secs(node.now()),
            "restore-test",
        )
        .expect("mark restored");
    assert!(app_key(node, &kept)
        .reasons()
        .contains(&KeyDisableReason::Restore));

    let r = action(node, &tenant_a(), &withdrawn, "resume");
    assert_eq!(
        r.status,
        409,
        "a withdrawn installation cannot be resumed: {}",
        r.text()
    );
    let r = action(node, &tenant_a(), &disabled, "resume");
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"keys": "disabled"})),
        "{}",
        r.text()
    );
    assert_eq!(
        app_key(node, &disabled).reasons(),
        [KeyDisableReason::Application],
        "restore removed, application kept"
    );
    let r = action(node, &tenant_a(), &kept, "resume");
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"keys": "enabled"})),
        "{}",
        r.text()
    );
    wait_for("the resumed key confirmed enabled at the signer", || {
        signer_state(&work, &kept) == Some(KeyState::Enabled)
    });
    let r = action(node, &tenant_a(), &kept, "resume");
    assert_eq!(r.status, 409, "resume removes restore once: {}", r.text());
}

/// Contract, Schedule ("a manual run names its period"): `run` creates the
/// job for its period, answers it again for a resend, and answers the same
/// job for another request naming that period; an installation that is
/// not `active` takes no run.
#[test]
fn e3b_6_run_creates_one_job_per_period() {
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    let application = approved(&work, 0xab, "none");
    let pending = install(node, &tenant_a(), &application);
    let pending = pending["installation"].as_str().expect("id").to_owned();
    let r = action_body(node, &tenant_a(), &pending, "run", json!({"period": 7}));
    assert_eq!(r.status, 409, "pending_consent takes no run: {}", r.text());

    let id = installed(node, &tenant_a(), &application);
    let body = json!({"operation_id": op("run"), "period": 7});
    let first = tenant_post(node, &tenant_a(), &installation_path(&id, "run"), &body);
    assert_eq!(first.status, 200, "{}", first.text());
    assert_eq!(first.json()["state"], "pending");
    let replay = tenant_post(node, &tenant_a(), &installation_path(&id, "run"), &body);
    assert_eq!(replay.body, first.body, "a resend replays");
    let other = action_body(node, &tenant_a(), &id, "run", json!({"period": 7}));
    assert_eq!(other.status, 200, "{}", other.text());
    assert_eq!(
        other.json()["job"],
        first.json()["job"],
        "the period's existing job"
    );
    let jobs = tenant_get(node, &tenant_a(), &installation_path(&id, "jobs")).json();
    assert_eq!(jobs["jobs"].as_array().map(Vec::len), Some(1), "{jobs}");
    assert_eq!(jobs["jobs"][0]["period"], 7);
}

// ------------------------------------------------- a signer slow to answer

/// How long the relay holds a signer call: under the controller's 10 s
/// signer timeout, well over [`PROMPT`].
const STALL: Duration = Duration::from_secs(6);

/// The longest a request that must not wait on the signer may take.
const PROMPT: Duration = Duration::from_secs(2);

/// A work node whose signer calls go through a relay. The node is dropped
/// before the relay.
fn relayed_work() -> (WorkNode, Relay) {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let relay = Relay::start(
        volume.dir.path().join("relay.sock"),
        volume.signer_admin.clone(),
    );
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .via(&relay.path)
        .tune(move |options| options.with_pods(pods))
        .run();
    bind(&node, &volume, &[]);
    let socket = runner_socket(&volume);
    std::fs::create_dir_all(socket.parent().expect("runner directory"))
        .expect("create the runner directory");
    let runner = stratum_work_wire::testing::ScriptedRunner::start(&socket, node.did)
        .expect("start the scripted runner");
    (
        WorkNode {
            node,
            runner,
            pod,
            volume,
        },
        relay,
    )
}

/// Whether the store would list `installation`'s key in the directory.
fn listed(node: &Node, installation: &str) -> bool {
    let pk = app_key(node, installation).pk();
    node.store()
        .directory_app_keys()
        .expect("read")
        .iter()
        .any(|k| k.pk == pk)
}

/// What must stay prompt while tenant A's signer call is stalled:
/// `/readyz`, and tenant B installing and consenting, which needs `Core`,
/// the directory and the signer.
fn others_answer_promptly(node: &Node, application: &str, why: &str) {
    let began = Instant::now();
    let ready = node.admin(Req::get("/readyz"));
    let took = began.elapsed();
    // 503 `degraded` here: no proxy runs beside this node. Only how long
    // the answer takes is in question.
    assert!(
        ready.status == 200 || ready.status == 503,
        "{why}: readyz: {}",
        ready.text()
    );
    assert!(took < PROMPT, "{why}: /readyz waited {took:?}");
    let began = Instant::now();
    let theirs = installed(node, &tenant_b(), application);
    let took = began.elapsed();
    assert!(
        took < PROMPT,
        "{why}: another member's install and consent waited {took:?}"
    );
    assert!(listed(node, &theirs), "{why}: and their key is listed");
}

/// The consent key step used to ask the signer while holding `Core` and
/// the owner's lock. Now the consent commits and releases both, and only
/// then asks the signer to enable the key. With the signer slow to answer,
/// `/readyz` and another member's install and consent are answered at
/// once. The guarantees hold: the consent is committed first, the key is
/// not listed before the signer has confirmed it enabled, and the answer
/// is sent only then.
#[test]
fn a_stalled_signer_during_consent_blocks_neither_readyz_nor_another_member() {
    let (work, relay) = relayed_work();
    let node = &work.node;
    active(node, &tenant_a());
    active(node, &tenant_b());
    let application = approved(&work, 0xab, "none");
    let created = install(node, &tenant_a(), &application);
    let id = created["installation"].as_str().expect("id").to_owned();
    let sha = created["grant"]["sha256"].as_str().expect("sha").to_owned();

    relay.stall_next("/enable", 1, STALL);
    let enables = relay.count("/enable");
    std::thread::scope(|scope| {
        let consented = scope.spawn(|| consent_with(node, &tenant_a(), &id, &sha));
        wait_for("the enable to reach the signer", || {
            relay.count("/enable") > enables
        });
        // Committed, and only the signer's confirmation outstanding.
        let stored = node
            .store()
            .installation(&id)
            .expect("read")
            .expect("installation");
        assert_eq!(
            stored.state(),
            stratum_store::InstallationState::Active,
            "the consent is committed"
        );
        assert!(
            !listed(node, &id),
            "not listed before the signer confirms the enable"
        );
        others_answer_promptly(node, &application, "during a stalled consent");
        assert!(
            !consented.is_finished(),
            "all of that was answered while the signer call was still held"
        );
        let r = consented.join().expect("consent thread");
        assert_eq!(r.status, 200, "consent: {}", r.text());
    });
    assert_eq!(
        signer_state(&work, &id),
        Some(KeyState::Enabled),
        "enabled at the signer when the consent answers"
    );
    assert!(listed(node, &id), "and listed");
}

/// An installation's `resume` after a restore used to ask the signer
/// while holding `Core`, the owner's lock and the directory lock. Now it
/// commits, publishes and releases, and only then asks the signer. With
/// the signer slow to answer, `/readyz` and another member's install and
/// consent are answered at once; the key is listed only once the signer
/// has confirmed it enabled.
#[test]
fn a_stalled_signer_during_an_installations_resume_blocks_neither_readyz_nor_another_member() {
    let (work, relay) = relayed_work();
    let node = &work.node;
    active(node, &tenant_a());
    active(node, &tenant_b());
    let application = approved(&work, 0xab, "none");
    let id = installed(node, &tenant_a(), &application);
    // Stand in for the restore's step that marks every key `restore`.
    node.store()
        .mark_all_app_keys_restored_with_operation(
            stratum_node_core::UnixTime::from_secs(node.now()),
            "restore-test",
        )
        .expect("mark restored");
    assert!(!listed(node, &id), "a restored key is not listed");

    relay.stall_next("/enable", 1, STALL);
    let enables = relay.count("/enable");
    std::thread::scope(|scope| {
        let resumed = scope.spawn(|| action(node, &tenant_a(), &id, "resume"));
        wait_for("the enable to reach the signer", || {
            relay.count("/enable") > enables
        });
        let stored = app_key(node, &id);
        assert!(
            stored.is_enabled() && stored.reasons().is_empty(),
            "the resumption is committed"
        );
        assert!(
            !listed(node, &id),
            "not listed before the signer confirms the enable"
        );
        others_answer_promptly(node, &application, "during a stalled resume");
        assert!(
            !resumed.is_finished(),
            "all of that was answered while the signer call was still held"
        );
        let r = resumed.join().expect("resume thread");
        assert_eq!(
            (r.status, r.json()),
            (200, json!({"keys": "enabled"})),
            "{}",
            r.text()
        );
    });
    wait_for("the resumed key confirmed enabled at the signer", || {
        signer_state(&work, &id) == Some(KeyState::Enabled)
    });
    wait_for("the resumed key listed", || listed(node, &id));
}

fn install_sidecar(work: &WorkNode) -> String {
    let node = &work.node;
    let image = image(0x71);
    work.runner.add_image(image.clone(), Vec::new());
    let mut package = manifest(&image, "none");
    package["profile"] = json!("sidecar");
    package["tools"] = json!(["echo"]);
    let approval = approve_with(node, &op("approve"), &package);
    assert_eq!(approval.status, 200, "{}", approval.text());
    installed(
        node,
        &tenant_a(),
        approval.json()["application"].as_str().expect("id"),
    )
}

fn check_sidecar_dispatch(node: &Node, id: &str, exchange: &impl Fn(Value) -> Resp) {
    let path = installation_path(id, "invoke");
    let bad = json!({"operation_id":op("invoke"),"tool":"absent","arguments":{}});
    assert_eq!(
        tenant_post(node, &tenant_a(), &path, &bad).status,
        404,
        "undeclared tool"
    );
    let call = json!({"operation_id":op("invoke"),"tool":"echo","arguments":{"message":"hello"}});
    assert_eq!(
        tenant_post(node, &tenant_b(), &path, &call).status,
        403,
        "owner only"
    );
    let request = node.tenant_req(
        &tenant_a(),
        "POST",
        &path,
        Some(call.to_string().as_bytes()),
    );
    std::thread::scope(|scope| {
        let result = scope.spawn(|| node.tenant(&request));
        let start = Instant::now();
        let command = loop {
            let poll = exchange(Value::Null);
            assert_eq!(poll.status, 200, "{}", poll.text());
            if !poll.json().is_null() {
                break poll.json();
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no dispatch");
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(
            command["arguments"], call["arguments"],
            "arguments unchanged"
        );
        assert_eq!(command["tool"], "echo", "approved tool");
        assert!(exchange(Value::Null).json().is_null(), "no redelivery");
        let busy = json!({"operation_id":op("invoke"),"tool":"echo","arguments":{}});
        assert_eq!(
            tenant_post(node, &tenant_a(), &path, &busy).status,
            409,
            "no overlapping calls"
        );
        let wrong = json!({"id":"another","output":"bad","failed":false});
        assert!(exchange(wrong).json().is_null(), "ignore mismatched reply");
        let reply = json!({"id":command["id"],"output":"hello","failed":false});
        assert_eq!(exchange(reply).status, 200, "valid reply");
        let answer = result.join().expect("invoke");
        assert_eq!(answer.status, 200, "{}", answer.text());
        assert_eq!(answer.json()["output"], "hello", "private return value");
    });
    assert_eq!(
        tenant_post(node, &tenant_a(), &path, &call).status,
        409,
        "replay suppressed"
    );
}

#[test]
fn sidecar_dispatch_requires_a_live_lease_and_the_installation_owner() {
    use crate::common::send_unix;
    use stratum_work_wire::proxy::EXCHANGE_PATH;
    let work = WorkNode::start();
    let node = &work.node;
    active(node, &tenant_a());
    active(node, &tenant_b());
    node.clock
        .set(std::time::UNIX_EPOCH.elapsed().expect("clock").as_secs());
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("proxy");
    let id = install_sidecar(&work);
    let list = "/api/v1/installations/capabilities";
    let discover = || tenant_get(node, &tenant_a(), list).json()["services"][0].clone();
    assert_eq!(discover()["tools"], json!([]));
    assert_eq!(
        tenant_get(node, &tenant_b(), list).json()["services"],
        json!([])
    );
    let start = Instant::now();
    let lease = loop {
        proxy.poll(0).expect("hold");
        if let Some(lease) = node
            .store()
            .current_leases_of(tenant_a().public())
            .expect("leases")
            .into_iter()
            .find(|l| l.state() == stratum_store::LeaseState::Started)
        {
            break lease;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "no sidecar lease {:?} {:?}",
            node.store()
                .sidecars_due(stratum_node_core::UnixTime::from_secs(node.now())),
            node.store().jobs_of(&id)
        );
        std::thread::sleep(Duration::from_millis(75));
    };
    let exchange = |reply: Value| {
        let body = json!({"lease":lease.id(),"exchange":{"reply":reply}}).to_string();
        send_unix(
            &work.proxy_socket(),
            &Req::post(EXCHANGE_PATH, body.as_bytes()),
        )
    };
    let poll = exchange(Value::Null);
    assert_eq!(poll.status, 200, "{}", poll.text());
    assert_eq!(discover()["tools"], json!(["echo"]));
    check_sidecar_dispatch(node, &id, &exchange);
    let service = installation_path(&id, "service");
    let stop = json!({"operation_id":op("stop"),"running":false});
    assert_eq!(tenant_post(node, &tenant_b(), &service, &stop).status, 403);
    assert_eq!(tenant_post(node, &tenant_a(), &service, &stop).status, 200);
    assert_eq!(discover()["state"], "stopped");
    assert_eq!(
        tenant_get(node, &tenant_a(), &installation_path(&id, "")).json()["sidecar_enabled"],
        false
    );
    wait_for("the paused container stopped", || {
        work.runner
            .containers()
            .iter()
            .all(|c| c.lease.to_hex() != lease.id() || !c.state.may_run())
    });
    node.clock.set(node.now() + 35);
    assert_eq!(
        node.store()
            .sidecars_due(stratum_node_core::UnixTime::from_secs(node.now()))
            .expect("due")
            .len(),
        0
    );
    assert_eq!(exchange(Value::Null).status, 409);
    let resume = json!({"operation_id":op("resume"),"running":true});
    assert_eq!(
        tenant_post(node, &tenant_a(), &service, &resume).status,
        200
    );
    assert_eq!(discover()["state"], "unavailable");
    wait_for("the resumed sidecar gets a new lease", || {
        let _ = proxy.poll(0);
        node.store()
            .current_leases_of(tenant_a().public())
            .expect("leases")
            .iter()
            .any(|l| l.state() == stratum_store::LeaseState::Started && l.id() != lease.id())
    });
    assert_eq!(
        exchange(json!({"id":"late","output":1,"failed":false})).status,
        409
    );
}
