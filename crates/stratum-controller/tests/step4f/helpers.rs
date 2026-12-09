//! Shared helpers of the Step 4f controller tests. Every application,
//! installation, consent, run and schedule change goes through the routes;
//! the store is only read, except where a test stands in for a restore.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use stratum_node_core::{ImageId, NostrSecretKey};
use stratum_work_wire::testing::{RecordedCreate, RunnerCall, ScriptedProxy, ScriptedRunner};

use crate::common::{active, admin, op, operation_body, tenant_a, Node, Resp, Start};
use crate::support::{pods_with_work, WorkNode};

/// How long a test waits for a worker to act.
pub(crate) const ACT: Duration = Duration::from_secs(20);

/// How long a test waits to see that a worker does **not** act: three
/// scheduler ticks.
pub(crate) const QUIET: Duration = Duration::from_secs(3);

pub(crate) const FIVE: &str = "*/5 * * * *";
pub(crate) const QUARTER: &str = "*/15 * * * *";

pub(crate) fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

fn real_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

/// Polls `check` every 100 ms until it holds or `timeout` passes.
pub(crate) fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A work node with tenant A active and its clock at 100 s past a quarter
/// hour, a little ahead of the real time: no five-minute or quarter-hour
/// mark is nearer than 200 s, so nothing a test does before it moves the
/// clock meets an occurrence, and the signer (which reads the real time)
/// sees every lease deadline in its future.
pub(crate) fn work_node() -> WorkNode {
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let now = real_now();
    work.node.clock.set(now - now % 900 + 900 + 100);
    work
}

/// The `k`-th five-minute mark after the time [`work_node`] set: `mark0`
/// is the quarter hour the clock stands 100 s after, so `mark(mark0, 1)`
/// is the first occurrence of [`FIVE`] ahead.
pub(crate) fn mark(mark0: u64, k: u64) -> u64 {
    mark0 + 300 * k
}

/// The quarter hour the node's clock stood 100 s after when [`work_node`]
/// returned. Call it before moving the clock.
pub(crate) fn mark0(node: &Node) -> u64 {
    let now = node.now();
    now - now % 900
}

/// The report application's manifest for `image`, with `schedule` as its
/// `schedule` member when given.
pub(crate) fn manifest(image: &ImageId, schedule: Option<&Value>) -> Value {
    let mut manifest = json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image.as_str(),
        "profile": "job",
        "containers": [
            {"path": "reports-input/", "modes": ["Read"], "operations": ["GET", "HEAD"]},
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": "none",
        "max_body_bytes": 65536,
        "limits": {"cpus": 1, "memory_bytes": 268_435_456, "pids": 64, "tmp_bytes": 16_777_216, "timeout_secs": 300}
    });
    if let Some(schedule) = schedule {
        manifest["schedule"] = schedule.clone();
    }
    manifest
}

/// Approves the report manifest for a fresh image the runner holds, with
/// the manifest's `schedule` member when given; returns the application.
pub(crate) fn approved(work: &WorkNode, byte: u8, schedule: Option<&Value>) -> String {
    work.runner.add_image(image(byte), Vec::new());
    let node = &work.node;
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": op("approve"),
        "manifest": manifest(&image(byte), schedule),
    })
    .to_string();
    let r = node.admin_post(&admin(), "/api/v1/applications", body.as_bytes());
    assert_eq!(r.status, 200, "approve: {}", r.text());
    r.json()["application"].as_str().expect("id").to_owned()
}

pub(crate) fn application_action(node: &Node, id: &str, action: &str) -> Resp {
    let body = json!({"node": node.did.to_string(), "operation_id": op(action)}).to_string();
    node.admin_post(
        &admin(),
        &format!("/api/v1/applications/{id}/{action}"),
        body.as_bytes(),
    )
}

pub(crate) fn member_action(node: &Node, key: &NostrSecretKey, name: &str) -> Resp {
    let path = format!("/api/v1/members/{}/{name}", key.public().to_hex());
    node.admin_post(&admin(), &path, &operation_body(node, name))
}

pub(crate) fn tenant_post(node: &Node, key: &NostrSecretKey, path: &str, body: &Value) -> Resp {
    let body = body.to_string();
    node.tenant(&node.tenant_req(key, "POST", path, Some(body.as_bytes())))
}

pub(crate) fn tenant_get(node: &Node, key: &NostrSecretKey, path: &str) -> Resp {
    node.tenant(&node.tenant_req(key, "GET", path, None))
}

pub(crate) fn installation_path(id: &str, action: &str) -> String {
    if action.is_empty() {
        format!("/api/v1/installations/{id}")
    } else {
        format!("/api/v1/installations/{id}/{action}")
    }
}

/// The body of a create: `extra`'s members are added to the alpha.12 ones.
pub(crate) fn create_body(application: &str, schedule_secs: u64, extra: &Value) -> Value {
    let mut body = json!({
        "operation_id": op("install"),
        "application": application,
        "schedule_secs": schedule_secs,
        "workspace": "none",
    });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        for (name, value) in extra {
            body.insert(name.clone(), value.clone());
        }
    }
    body
}

/// The `schedule` member of a body.
pub(crate) fn schedule(cron: &str) -> Value {
    json!({"cron": cron, "tz": "UTC"})
}

/// `POST /api/v1/installations` with a calendar schedule and, when given,
/// a policy.
pub(crate) fn install_calendar(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    cron: &str,
    missed: Option<&str>,
) -> Resp {
    let mut extra = json!({"schedule": schedule(cron)});
    if let Some(missed) = missed {
        extra["missed"] = json!(missed);
    }
    tenant_post(
        node,
        key,
        "/api/v1/installations",
        &create_body(application, 0, &extra),
    )
}

/// `POST /api/v1/installations` on an interval (`schedule_secs` above 0)
/// or manual (0).
pub(crate) fn install_interval(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    schedule_secs: u64,
) -> Resp {
    tenant_post(
        node,
        key,
        "/api/v1/installations",
        &create_body(application, schedule_secs, &json!({})),
    )
}

/// Consents the installation a create answered; returns its identifier.
pub(crate) fn consented(node: &Node, key: &NostrSecretKey, created: &Resp) -> String {
    assert_eq!(created.status, 200, "install: {}", created.text());
    let created = created.json();
    let id = created["installation"].as_str().expect("id").to_owned();
    let sha = created["grant"]["sha256"].as_str().expect("sha");
    let r = tenant_post(
        node,
        key,
        &installation_path(&id, "consent"),
        &json!({"operation_id": op("consent"), "grant_sha256": sha, "read_back": true}),
    );
    assert_eq!(r.status, 200, "consent: {}", r.text());
    id
}

/// An `active` calendar installation of `key`.
pub(crate) fn calendar_installation(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    cron: &str,
    missed: Option<&str>,
) -> String {
    consented(
        node,
        key,
        &install_calendar(node, key, application, cron, missed),
    )
}

/// An `active` interval or manual installation of `key`.
pub(crate) fn plain_installation(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    schedule_secs: u64,
) -> String {
    consented(
        node,
        key,
        &install_interval(node, key, application, schedule_secs),
    )
}

/// `POST …/{id}/schedule` with `extra`'s members beside `node`, a fresh
/// `operation_id` and `action`.
pub(crate) fn schedule_action(
    node: &Node,
    key: &NostrSecretKey,
    id: &str,
    action: &str,
    extra: &Value,
) -> Resp {
    let mut body = json!({
        "node": node.did.to_string(),
        "operation_id": op("schedule"),
        "action": action,
    });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        for (name, value) in extra {
            body.insert(name.clone(), value.clone());
        }
    }
    tenant_post(node, key, &installation_path(id, "schedule"), &body)
}

/// `POST …/{id}/run` with `extra`'s members beside a fresh `operation_id`.
pub(crate) fn run(node: &Node, key: &NostrSecretKey, id: &str, extra: &Value) -> Resp {
    let mut body = json!({"operation_id": op("run")});
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        for (name, value) in extra {
            body.insert(name.clone(), value.clone());
        }
    }
    tenant_post(node, key, &installation_path(id, "run"), &body)
}

/// The owner's view of an installation.
pub(crate) fn view(node: &Node, key: &NostrSecretKey, id: &str) -> Value {
    let r = tenant_get(node, key, &installation_path(id, ""));
    assert_eq!(r.status, 200, "view: {}", r.text());
    r.json()
}

/// The owner's list of an installation's jobs, oldest period first.
pub(crate) fn jobs(node: &Node, key: &NostrSecretKey, id: &str) -> Vec<Value> {
    let r = tenant_get(node, key, &installation_path(id, "jobs"));
    assert_eq!(r.status, 200, "jobs: {}", r.text());
    let mut jobs = r.json()["jobs"].as_array().expect("jobs").clone();
    jobs.reverse();
    jobs
}

/// The details of every audit record named `name`, in order.
pub(crate) fn audit(node: &Node, name: &str) -> Vec<BTreeMap<String, String>> {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .iter()
        .filter(|entry| entry.record().action() == name)
        .map(|entry| entry.record().detail().clone().into_iter().collect())
        .collect()
}

/// Applies configuration `changes` on the head revision.
pub(crate) fn apply_config(node: &Node, changes: &Value) {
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

/// Restarts `work`'s node on the same volume, runner and pod, its clock at
/// `now`.
pub(crate) fn restart(work: WorkNode, now: u64) -> WorkNode {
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
    node.clock.set(now);
    WorkNode {
        node,
        runner,
        pod,
        volume,
    }
}

/// The creates the scripted runner recorded.
pub(crate) fn creates(runner: &ScriptedRunner) -> Vec<RecordedCreate> {
    runner
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RunnerCall::Create(create) => Some(create),
            _ => None,
        })
        .collect()
}

/// The current leases of `owner`'s installations, by installation.
pub(crate) fn current_leases(node: &Node) -> Vec<stratum_store::Lease> {
    node.store().current_leases().expect("leases")
}

/// Has `proxy` hold every lease the view lists until job `job` has a
/// started lease; returns it.
pub(crate) fn until_started(
    node: &Node,
    proxy: &mut ScriptedProxy,
    job: &str,
) -> stratum_store::Lease {
    let mut found = None;
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        found = node
            .store()
            .leases_of_job(job)
            .expect("leases")
            .into_iter()
            .last()
            .filter(|l| l.state() == stratum_store::LeaseState::Started);
        found.is_some()
    });
    found.expect("started")
}
