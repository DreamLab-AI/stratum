//! Step 3b-3 tests of the slot reconcile, consent's reservation and its
//! finishing step, the scheduler and the launch (E3b.28; `work/slots.rs`,
//! `work/scheduler.rs`, `work/launch.rs`, `api/installations.rs`).
//!
//! Each node is a real `stratumd` with pods and work, the in-process
//! signer, `ScriptedRunner` on `runner.sock` with a slot list, and the
//! manual clock set to the real time. Applications, installations,
//! consents and runs go through the routes; the store is only read.
//!
//! The slot reconcile runs after a full pass of the container reconcile:
//! at start, at least every 30 s, and on any wake. A test that needs a
//! pass now suspends and resumes a spare member ([`kick`]), which wakes
//! every worker and changes nothing a test looks at.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use stratum_node_core::{DidNostr, ImageId, NostrSecretKey, WorkspaceMode};
use stratum_store::{JobState, LeaseState, QuarantineCause, ResultKind, SlotState, WorkspaceSlot};
use stratum_work_wire::runner::{SlotInfo, SlotMarker, SlotProblem, WorkspaceMount};
use stratum_work_wire::testing::{
    CreateBehaviour, RecordedCreate, ReserveBehaviour, RunnerCall, ScriptedRunner,
};

use crate::common::{
    active, admin, captured, init_capture, key, op, operation_body, tenant_a, tenant_b, Node, Resp,
    Start,
};
use crate::support::{pods_with_work, WorkNode};

// ------------------------------------------------------------- helpers

pub(crate) const GIB: u64 = 1 << 30;
/// `limits.workspace_bytes_per_tenant` as seeded: 10 GiB.
pub(crate) const MIN_USABLE: u64 = 10 * GIB;
/// The usable size the scripted slots report.
pub(crate) const USABLE: u64 = 11 * GIB;
/// Their filesystem size.
pub(crate) const TOTAL: u64 = 12 * GIB;

/// How long a test waits for a worker to act without a kick.
const ACT: Duration = Duration::from_secs(20);

/// The spare member whose suspension and resumption wake the workers.
pub(crate) fn spare() -> NostrSecretKey {
    key(0x5a)
}

pub(crate) fn real_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

pub(crate) fn image(byte: u8) -> ImageId {
    ImageId::from_digest([byte; 32])
}

/// A healthy, unmarked slot.
pub(crate) fn slot(name: &str) -> SlotInfo {
    SlotInfo {
        slot: name.to_owned(),
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
        marker: None,
        wiping: false,
        problem: None,
    }
}

/// Changes what the scripted runner reports for the slot `name`.
pub(crate) fn change_slot(runner: &ScriptedRunner, name: &str, change: impl FnOnce(&mut SlotInfo)) {
    assert!(
        runner.update_slot(name, change),
        "the scripted runner lists {name}"
    );
}

pub(crate) fn marker(owner: DidNostr, generation: u64) -> SlotMarker {
    SlotMarker { owner, generation }
}

pub(crate) fn member_action(node: &Node, key: &NostrSecretKey, name: &str) -> Resp {
    let path = format!("/api/v1/members/{}/{name}", key.public().to_hex());
    node.admin_post(&admin(), &path, &operation_body(node, name))
}

/// Wakes every worker: the spare member is suspended and resumed.
pub(crate) fn kick(node: &Node) {
    for name in ["suspend", "resume"] {
        let r = member_action(node, &spare(), name);
        assert_eq!(r.status, 200, "{name} the spare member: {}", r.text());
    }
}

/// Polls `check` every 100 ms until it holds.
pub(crate) fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + ACT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Kicks the workers until `check` holds: a slot pass that was running
/// when the kick came is followed by another.
pub(crate) fn wait_kicking(node: &Node, what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        kick(node);
        for _ in 0..10 {
            if check() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
    }
}

pub(crate) fn rows(node: &Node) -> Vec<WorkspaceSlot> {
    node.store().workspace_slots().expect("slot rows")
}

pub(crate) fn row(node: &Node, name: &str) -> WorkspaceSlot {
    node.store()
        .workspace_slot(name)
        .expect("read")
        .unwrap_or_else(|| panic!("no row for {name}"))
}

pub(crate) fn generation(node: &Node, did: DidNostr) -> u64 {
    node.store()
        .member(did)
        .expect("read")
        .expect("member")
        .generation()
}

/// The state, holder and quarantine cause of a row, for one assertion.
pub(crate) fn facts(
    node: &Node,
    name: &str,
) -> (SlotState, Option<(DidNostr, u64)>, Option<QuarantineCause>) {
    let row = row(node, name);
    (
        row.state(),
        row.owner().zip(row.generation()),
        row.quarantine().map(|q| q.cause),
    )
}

pub(crate) fn audit_count(node: &Node, name: &str) -> usize {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .iter()
        .filter(|e| e.record().action() == name)
        .count()
}

/// A work node with tenants A and B and the spare member active, the
/// clock at the real time, the runner listing `slots`, and every one of
/// them recorded by a slot pass.
pub(crate) fn slot_node(slots: Vec<SlotInfo>) -> WorkNode {
    let work = WorkNode::start();
    for member in [tenant_a(), tenant_b(), spare()] {
        active(&work.node, &member);
    }
    work.node.clock.set(real_now());
    let count = slots.len();
    work.runner.set_slots(slots);
    wait_kicking(&work.node, "the slots to be recorded", || {
        rows(&work.node).len() == count
    });
    work
}

/// The report application's manifest for `image`, allowing `workspace`.
pub(crate) fn manifest(image: &ImageId, workspace: &str) -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image.as_str(),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": workspace,
        "max_body_bytes": 65536,
        "limits": {"cpus": 1, "memory_bytes": 268_435_456, "pids": 64, "tmp_bytes": 16_777_216, "timeout_secs": 300}
    })
}

/// Approves the report manifest for a fresh image the runner holds;
/// returns the application identifier.
pub(crate) fn approved(work: &WorkNode, byte: u8, workspace: &str) -> String {
    work.runner.add_image(image(byte), Vec::new());
    let body = json!({"node": work.node.did.to_string(), "operation_id": op("approve"), "manifest": manifest(&image(byte), workspace)})
            .to_string();
    let r = work
        .node
        .admin_post(&admin(), "/api/v1/applications", body.as_bytes());
    assert_eq!(r.status, 200, "approve: {}", r.text());
    r.json()["application"].as_str().expect("id").to_owned()
}

pub(crate) fn tenant_post(node: &Node, key: &NostrSecretKey, path: &str, body: &Value) -> Resp {
    let body = body.to_string();
    node.tenant(&node.tenant_req(key, "POST", path, Some(body.as_bytes())))
}

pub(crate) fn tenant_get(node: &Node, key: &NostrSecretKey, path: &str) -> Resp {
    node.tenant(&node.tenant_req(key, "GET", path, None))
}

pub(crate) fn install_with(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    workspace: &str,
) -> Resp {
    tenant_post(
        node,
        key,
        "/api/v1/installations",
        &json!({"operation_id": op("install"), "application": application, "schedule_secs": 0, "workspace": workspace}),
    )
}

/// A created installation: its identifier and the offered hash.
pub(crate) struct Created {
    pub(crate) id: String,
    sha: String,
    pub(crate) answer: Value,
}

pub(crate) fn install(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    workspace: &str,
) -> Created {
    let r = install_with(node, key, application, workspace);
    assert_eq!(r.status, 200, "install: {}", r.text());
    let answer = r.json();
    Created {
        id: answer["installation"].as_str().expect("id").to_owned(),
        sha: answer["grant"]["sha256"].as_str().expect("sha").to_owned(),
        answer,
    }
}

/// Sends a consent under `operation`.
pub(crate) fn consent_as(
    node: &Node,
    key: &NostrSecretKey,
    created: &Created,
    operation: &str,
) -> Resp {
    tenant_post(
        node,
        key,
        &format!("/api/v1/installations/{}/consent", created.id),
        &json!({"operation_id": operation, "grant_sha256": created.sha, "read_back": true}),
    )
}

pub(crate) fn consent(node: &Node, key: &NostrSecretKey, created: &Created) -> Resp {
    consent_as(node, key, created, &op("consent"))
}

/// Installs with `workspace` and consents; the consent must give `slot`.
pub(crate) fn installed_on(
    node: &Node,
    key: &NostrSecretKey,
    application: &str,
    workspace: &str,
    slot: &str,
) -> Created {
    let created = install(node, key, application, workspace);
    let r = consent(node, key, &created);
    assert_eq!(
        (r.status, r.json()),
        (
            200,
            json!({"state": "active", "workspace": {"slot": slot, "usable_bytes": USABLE}})
        ),
        "consent: {}",
        r.text()
    );
    created
}

/// Asks for the job of `period`; returns its identifier.
pub(crate) fn run(node: &Node, key: &NostrSecretKey, installation: &str, period: u64) -> String {
    let r = tenant_post(
        node,
        key,
        &format!("/api/v1/installations/{installation}/run"),
        &json!({"operation_id": op("run"), "period": period}),
    );
    assert_eq!(r.status, 200, "run: {}", r.text());
    r.json()["job"].as_str().expect("job").to_owned()
}

pub(crate) fn job(node: &Node, id: &str) -> stratum_store::Job {
    node.store().job(id).expect("read").expect("job")
}

pub(crate) fn leases(node: &Node, job: &str) -> Vec<stratum_store::Lease> {
    node.store().leases_of_job(job).expect("leases")
}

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

pub(crate) fn reserves(runner: &ScriptedRunner) -> Vec<(String, DidNostr, u64, u64)> {
    runner
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RunnerCall::Reserve { slot, request } => Some((
                slot,
                request.owner,
                request.generation,
                request.min_usable_bytes,
            )),
            _ => None,
        })
        .collect()
}

pub(crate) fn runner_marker(runner: &ScriptedRunner, name: &str) -> Option<SlotMarker> {
    runner
        .slots()
        .into_iter()
        .find(|s| s.slot == name)
        .and_then(|s| s.marker)
}

fn member_workspace(node: &Node, key: &NostrSecretKey) -> Value {
    let r = node.admin_get(
        &admin(),
        &format!("/api/v1/members/{}", key.public().to_hex()),
    );
    assert_eq!(r.status, 200, "member view: {}", r.text());
    r.json()["workspace"].clone()
}

/// Asserts that a job failed `workspace_unavailable` without ever being
/// given a container.
fn assert_failed_without_a_slot(node: &Node, id: &str) {
    wait_for("the job to fail", || {
        job(node, id).state() == JobState::Failed
    });
    let failed = job(node, id);
    assert_eq!(
        failed.outcome(),
        Some(ResultKind::WorkspaceUnavailable),
        "the outcome names the workspace"
    );
    assert_eq!(failed.attempts(), 0, "no attempt is counted");
}

// --------------------------------------------------------------- tests

/// E3b.28: a consent that asks for a workspace reserves a slot in its own
/// transaction and the answer carries the slot once the runner has
/// checked it and written the marker. The create answer says the least
/// usable size before the member agrees. Two owners get two slots; an
/// owner's second installation reuses the first's; a resend asks the
/// runner nothing more.
#[test]
fn e3b_28_consent_reserves_and_assigns_a_slot() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");

    let plain = install(node, &tenant_a(), &application, "none");
    assert_eq!(
        plain.answer.get("workspace_min_usable_bytes"),
        None,
        "an installation without a workspace is told no size"
    );
    let r = consent(node, &tenant_a(), &plain);
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "active", "workspace": null})),
        "no workspace asked, none given"
    );
    assert!(
        rows(node).iter().all(|r| r.state() == SlotState::Free),
        "and no slot reserved"
    );

    let created = install(node, &tenant_a(), &application, "write");
    assert_eq!(
        created.answer["workspace_min_usable_bytes"],
        json!(MIN_USABLE),
        "the create answer carries limits.workspace_bytes_per_tenant"
    );
    assert!(
        rows(node).iter().all(|r| r.state() == SlotState::Free),
        "a create reserves nothing"
    );
    let operation = op("consent");
    let r = consent_as(node, &tenant_a(), &created, &operation);
    let answer = json!({"state": "active", "workspace": {"slot": "slot0", "usable_bytes": USABLE}});
    assert_eq!((r.status, r.json()), (200, answer.clone()), "{}", r.text());
    let generation_a = generation(node, a);
    let assigned = row(node, "slot0");
    assert_eq!(
        (
            assigned.state(),
            assigned.owner(),
            assigned.generation(),
            assigned.total_bytes(),
            assigned.usable_bytes()
        ),
        (
            SlotState::Assigned,
            Some(a),
            Some(generation_a),
            Some(TOTAL),
            Some(USABLE)
        ),
        "the row is assigned with the sizes the runner measured"
    );
    assert_eq!(
        runner_marker(&work.runner, "slot0"),
        Some(marker(a, generation_a)),
        "the runner wrote the marker"
    );
    assert_eq!(
        reserves(&work.runner),
        [("slot0".to_owned(), a, generation_a, MIN_USABLE)],
        "one reserve, carrying the configured minimum"
    );

    let again = consent_as(node, &tenant_a(), &created, &operation);
    assert_eq!((again.status, again.json()), (200, answer), "the resend");
    assert_eq!(reserves(&work.runner).len(), 1, "asks the runner nothing");

    let second = install(node, &tenant_a(), &application, "read");
    let r = consent(node, &tenant_a(), &second);
    assert_eq!(
        r.json()["workspace"]["slot"],
        json!("slot0"),
        "the owner's second installation reuses the slot: {}",
        r.text()
    );
    assert_eq!(facts(node, "slot1").0, SlotState::Free, "slot1 untouched");

    installed_on(node, &tenant_b(), &application, "write", "slot1");
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Assigned, Some((b, generation(node, b))), None),
        "another owner gets another slot"
    );
    assert_eq!(
        member_workspace(node, &tenant_a()),
        json!({"slot": "slot0", "state": "assigned", "usable_bytes": USABLE}),
        "the member view shows the slot"
    );
    assert_eq!(
        audit_count(node, "workspace.reserved"),
        2,
        "two reservations"
    );
    assert_eq!(
        audit_count(node, "workspace.assigned"),
        2,
        "two assignments"
    );
}

/// E3b.28: with the runner unreachable the consent is committed (the
/// installation is `active`, the slot `reserved`) and the answer is 503
/// `runner_unavailable`. A job of that installation waits. The resend
/// finishes the slot and answers with it.
#[test]
fn e3b_28_consent_answers_runner_unavailable_until_the_slot_is_assigned() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = install(node, &tenant_a(), &application, "write");

    work.runner.set_reserve(ReserveBehaviour::Down);
    let operation = op("consent");
    let r = consent_as(node, &tenant_a(), &created, &operation);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    let shown = tenant_get(
        node,
        &tenant_a(),
        &format!("/api/v1/installations/{}", created.id),
    );
    assert_eq!(
        shown.json()["state"],
        json!("active"),
        "the consent is recorded"
    );
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Reserved, Some((a, generation(node, a))), None),
        "the slot is reserved, not assigned"
    );
    assert_eq!(
        member_workspace(node, &tenant_a())["state"],
        json!("reserved"),
        "the member view says so"
    );

    let waiting = run(node, &tenant_a(), &created.id, 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        job(node, &waiting).state(),
        JobState::Pending,
        "a job waits while the slot is only reserved"
    );
    assert!(leases(node, &waiting).is_empty(), "and is not claimed");

    let again = consent_as(node, &tenant_a(), &created, &operation);
    assert_eq!(
        (again.status, again.code().as_str()),
        (503, "runner_unavailable"),
        "still unreachable: {}",
        again.text()
    );
    work.runner.set_reserve(ReserveBehaviour::Ok);
    let done = consent_as(node, &tenant_a(), &created, &operation);
    assert_eq!(
        (done.status, done.json()),
        (
            200,
            json!({"state": "active", "workspace": {"slot": "slot0", "usable_bytes": USABLE}})
        ),
        "the resend finishes the slot: {}",
        done.text()
    );
    assert_eq!(facts(node, "slot0").0, SlotState::Assigned);
    assert_eq!(audit_count(node, "workspace.reserved"), 1, "reserved once");
    assert_eq!(audit_count(node, "consent.recorded"), 1, "consented once");
}

/// E3b.28: a controller that stops between the reservation and the
/// marker leaves a `reserved` row with no marker, and one that stops
/// after the marker leaves a `reserved` row with its marker. The slot
/// reconcile finishes both: the second from the marker's sizes while the
/// runner still answers no reserve, the first at the runner once it does.
#[test]
fn e3b_28_a_crash_between_reservation_and_marker_is_finished_by_the_reconcile() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    let for_a = install(node, &tenant_a(), &application, "write");
    let for_b = install(node, &tenant_b(), &application, "write");

    work.runner.set_reserve(ReserveBehaviour::Down);
    for (key, created) in [(tenant_a(), &for_a), (tenant_b(), &for_b)] {
        let r = consent(node, &key, created);
        assert_eq!(r.status, 503, "{}", r.text());
    }
    assert_eq!(facts(node, "slot0").0, SlotState::Reserved);
    assert_eq!(facts(node, "slot1").0, SlotState::Reserved);
    assert_eq!(runner_marker(&work.runner, "slot0"), None, "no marker yet");

    // B's marker was written before the stop; A's was not. While the
    // runner still answers no reserve, only B's row can be finished, and
    // only from its marker.
    let generation_b = generation(node, b);
    change_slot(&work.runner, "slot1", |s| {
        s.marker = Some(marker(b, generation_b));
        s.usable_bytes = Some(USABLE - 4096);
    });
    wait_kicking(
        node,
        "B's reservation to be finished from its marker",
        || facts(node, "slot1").0 == SlotState::Assigned,
    );
    assert_eq!(
        row(node, "slot1").usable_bytes(),
        Some(USABLE - 4096),
        "B's row took the sizes the marker records, with no reserve answered"
    );
    assert_eq!(
        facts(node, "slot0").0,
        SlotState::Reserved,
        "A's row waits: it has no marker and the runner does not answer"
    );

    work.runner.set_reserve(ReserveBehaviour::Ok);
    wait_kicking(node, "A's reservation to be finished at the runner", || {
        facts(node, "slot0").0 == SlotState::Assigned
    });
    assert_eq!(
        runner_marker(&work.runner, "slot0"),
        Some(marker(a, generation(node, a))),
        "A's reservation was finished at the runner"
    );
    assert_eq!(row(node, "slot0").usable_bytes(), Some(USABLE));
    let resent = consent(node, &tenant_a(), &for_a);
    assert_eq!(
        resent.status,
        409,
        "a new consent of an active installation is refused: {}",
        resent.text()
    );
}

/// E3b.28: a slot the runner refuses at reservation is quarantined with
/// its owner cleared and the next free slot is reserved and tried, in
/// the same request. When every slot fails its emptiness check the
/// consent still stands, the answer says `workspace: null`, and the
/// reconcile gives the installation a slot once one is free.
///
/// The scripted runner refuses every reserve or none, so the "next slot"
/// half uses a slot that gained a marker after the controller last read
/// the runner; the emptiness refusal itself is the second half. The
/// marker appears when the reserve for the slot arrives
/// ([`ScriptedRunner::mark_on_reserve`]) and not before: the slot pass
/// reads the runner on every wake and at least every 30 s and would
/// quarantine a free slot that shows a marker as `marker_on_free_slot`,
/// which is right, and not the refused reserve this test is about.
#[test]
fn e3b_28_a_failed_emptiness_check_quarantines_and_reserves_the_next_slot() {
    let work = slot_node(vec![slot("slot0"), slot("slot1"), slot("slot2")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    let stale = marker(key(0x61).public(), 9);

    // slot0 holds something the controller's last reading does not show,
    // and no reading shows it before the reserve does.
    work.runner.mark_on_reserve("slot0", stale);
    let created = install(node, &tenant_a(), &application, "write");
    let r = consent(node, &tenant_a(), &created);
    assert_eq!(
        (r.status, r.json()),
        (
            200,
            json!({"state": "active", "workspace": {"slot": "slot1", "usable_bytes": USABLE}})
        ),
        "the next slot is given: {}",
        r.text()
    );
    let refused = row(node, "slot0");
    assert_eq!(
        (refused.state(), refused.owner(), refused.generation()),
        (SlotState::Quarantined, None, None),
        "the refused slot is quarantined with its owner cleared"
    );
    let quarantine = refused.quarantine().expect("a reason");
    assert_eq!(quarantine.cause, QuarantineCause::MarkerMismatch);
    assert_eq!(
        quarantine.marker.map(|m| (m.owner, m.generation)),
        Some((stale.owner, 9)),
        "and the reason keeps the marker the runner showed"
    );
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Assigned, Some((a, generation(node, a))), None)
    );
    assert_eq!(
        reserves(&work.runner)
            .iter()
            .map(|(slot, ..)| slot.as_str())
            .collect::<Vec<_>>(),
        ["slot0", "slot1"],
        "slot0 was tried first, then slot1"
    );

    // Every remaining slot fails its emptiness check.
    work.runner
        .set_reserve(ReserveBehaviour::Mismatch("not_empty"));
    let for_b = install(node, &tenant_b(), &application, "write");
    let r = consent(node, &tenant_b(), &for_b);
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "active", "workspace": null})),
        "the consent stands without a slot: {}",
        r.text()
    );
    assert_eq!(
        facts(node, "slot2"),
        (
            SlotState::Quarantined,
            None,
            Some(QuarantineCause::NotEmpty)
        ),
        "the slot that was not empty is quarantined for that"
    );
    assert_eq!(
        node.store()
            .workspace_slot_of(b, generation(node, b))
            .expect("read"),
        None,
        "B holds no slot"
    );
    assert_eq!(member_workspace(node, &tenant_b()), json!(null));

    // The administrator wipes the quarantined slot; the reconcile then
    // reserves it for the installation that has none.
    work.runner.set_reserve(ReserveBehaviour::Ok);
    let body =
        json!({"node": node.did.to_string(), "operation_id": op("wipe"), "quarantined": true})
            .to_string();
    let wiped = node.admin_post(
        &admin(),
        "/api/v1/workspace/slots/slot2/wipe",
        body.as_bytes(),
    );
    assert_eq!(wiped.status, 200, "wipe: {}", wiped.text());
    wait_kicking(node, "B to be given the freed slot", || {
        facts(node, "slot2") == (SlotState::Assigned, Some((b, generation(node, b))), None)
    });
    assert_eq!(
        runner_marker(&work.runner, "slot2"),
        Some(marker(b, generation(node, b)))
    );
}

/// E3b.28: a job's create names the slot assigned to the job's own owner
/// and the mode of its own installation, and nothing else: A's write
/// installation mounts A's slot read-write, B's read installation mounts
/// B's slot read-only, and an installation without a workspace mounts
/// none.
#[test]
fn e3b_28_a_job_gets_only_its_owners_assigned_slot_in_its_installations_mode() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    let for_a = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let for_b = installed_on(node, &tenant_b(), &application, "read", "slot1");
    let plain = install(node, &tenant_b(), &application, "none");
    assert_eq!(consent(node, &tenant_b(), &plain).status, 200);

    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let jobs = [
        run(node, &tenant_a(), &for_a.id, 1),
        run(node, &tenant_b(), &for_b.id, 1),
        run(node, &tenant_b(), &plain.id, 1),
    ];
    wait_for("the three creates", || {
        let _ = proxy.poll(0);
        creates(&work.runner).len() == 3
    });
    let mount = |installation: &str| -> (DidNostr, Option<WorkspaceMount>) {
        let create = creates(&work.runner)
            .into_iter()
            .find(|c| c.installation.to_hex() == installation)
            .expect("the installation's create");
        (create.owner, create.mount)
    };
    assert_eq!(
        mount(&for_a.id),
        (
            a,
            Some(WorkspaceMount {
                slot: "slot0".to_owned(),
                mode: WorkspaceMode::Write
            })
        ),
        "A's job mounts A's slot read-write"
    );
    assert_eq!(
        mount(&for_b.id),
        (
            b,
            Some(WorkspaceMount {
                slot: "slot1".to_owned(),
                mode: WorkspaceMode::Read
            })
        ),
        "B's job mounts B's slot read-only"
    );
    assert_eq!(mount(&plain.id), (b, None), "no workspace, no mount");
    for id in &jobs {
        wait_for("the lease to start", || {
            let _ = proxy.poll(0);
            leases(node, id)
                .last()
                .is_some_and(|l| l.state() == LeaseState::Started)
        });
    }
}

/// E3b.28: an installation with a workspace whose owner holds no slot
/// that can be mounted gets no container. Its job is failed
/// `workspace_unavailable` without a lease, so the owner sees it and the
/// scheduler is not held up; the next job fails the same way.
#[test]
fn e3b_28_a_job_without_an_assigned_slot_fails_workspace_unavailable() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");

    // The marker now names someone else: the slot is quarantined and A's
    // installation has no slot (and there is no other to reserve).
    let other = marker(key(0x62).public(), 1);
    change_slot(&work.runner, "slot0", |s| s.marker = Some(other));
    wait_kicking(node, "the slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });

    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    for period in [1, 2] {
        let id = run(node, &tenant_a(), &created.id, period);
        assert_failed_without_a_slot(node, &id);
        assert!(leases(node, &id).is_empty(), "never claimed");
    }
    assert!(creates(&work.runner).is_empty(), "no create was sent");
    let listed = tenant_get(
        node,
        &tenant_a(),
        &format!("/api/v1/installations/{}/jobs", created.id),
    )
    .json();
    assert_eq!(
        listed["jobs"][0]["outcome"],
        json!("workspace_unavailable"),
        "the owner sees why: {listed}"
    );
}

/// E3b.28: a slot that is no longer mounted is quarantined on the next
/// reconcile with its owner kept (the marker still names the owner; only
/// the filesystem is at fault), and it is mounted into nobody: the
/// owner's job fails and no create names the slot.
#[test]
fn e3b_28_an_unmounted_slot_is_quarantined_and_mounted_into_nobody() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_a = generation(node, a);

    change_slot(&work.runner, "slot0", |s| {
        s.problem = Some(SlotProblem::NotMounted);
    });
    wait_kicking(node, "the unmounted slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    assert_eq!(
        facts(node, "slot0"),
        (
            SlotState::Quarantined,
            Some((a, generation_a)),
            Some(QuarantineCause::NotMounted)
        ),
        "the owner is kept and the cause is the problem"
    );
    assert_eq!(
        member_workspace(node, &tenant_a()),
        json!({"slot": "slot0", "state": "quarantined", "usable_bytes": USABLE}),
        "the member view shows it"
    );

    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let id = run(node, &tenant_a(), &created.id, 1);
    assert_failed_without_a_slot(node, &id);
    kick(node);
    std::thread::sleep(Duration::from_secs(2));
    assert!(creates(&work.runner).is_empty(), "no create was sent");
    assert_eq!(
        facts(node, "slot1").0,
        SlotState::Free,
        "the owner is not given a second slot while its own is kept for it"
    );

    // A second installation cannot be consented either: the owner's slot
    // is quarantined, and consent refuses with nothing committed.
    let second = install(node, &tenant_a(), &application, "read");
    let r = consent(node, &tenant_a(), &second);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_unavailable"),
        "{}",
        r.text()
    );
}

/// E3b.28: a create the runner refuses `workspace_mismatch` quarantines
/// the slot under the slot lock, expires the lease without counting the
/// attempt and fails the job `workspace_unavailable`. The refusal is
/// scripted here whatever the slot holds; a refusal the runner makes
/// because the marker names another owner is
/// `review::e3b_28_f7_a_job_launched_before_the_reconcile_sees_another_owners_marker_is_refused`,
/// and one where the runner cannot be read again afterwards is
/// `review::e3b_28_f1_a_refused_create_with_the_runner_unreadable_leaves_the_slot_assigned`.
#[test]
fn e3b_28_a_create_refused_for_its_workspace_quarantines_the_slot_and_fails_the_job_uncounted() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_a = generation(node, a);

    work.runner.set_create(CreateBehaviour::Refuse {
        status: 409,
        code: "workspace_mismatch".to_owned(),
    });
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let id = run(node, &tenant_a(), &created.id, 1);
    wait_for("the job to fail", || {
        let _ = proxy.poll(0);
        job(node, &id).state() == JobState::Failed
    });
    let failed = job(node, &id);
    assert_eq!(failed.outcome(), Some(ResultKind::WorkspaceUnavailable));
    assert_eq!(failed.attempts(), 0, "the attempt is not counted");
    let lease = leases(node, &id).pop().expect("the lease");
    assert_eq!(lease.state(), LeaseState::Expired, "the lease expired");
    assert_eq!(
        creates(&work.runner).len(),
        1,
        "one create was sent and it is not retried"
    );
    let quarantined = row(node, "slot0");
    assert_eq!(
        (quarantined.state(), quarantined.owner()),
        (SlotState::Quarantined, None),
        "a refusal that names no filesystem fault clears the owner"
    );
    let quarantine = quarantined.quarantine().expect("a reason");
    assert_eq!(quarantine.cause, QuarantineCause::MarkerMismatch);
    assert_eq!(
        quarantine.marker.map(|m| (m.owner, m.generation)),
        Some((a, generation_a)),
        "the marker the runner shows is kept in the reason"
    );
    assert_eq!(audit_count(node, "workspace.quarantined"), 1);
}

/// E3b.28 (restore case 1): the store says a slot is free and its marker
/// names an owner. The slot is quarantined with no owner and the marker
/// in the reason, and a consent tried once it is quarantined is refused.
/// A slot first seen already carrying a marker is recorded quarantined.
///
/// This test changes the marker while the controller runs, so it does not
/// show the window between a start on a restored store and the first slot
/// pass. `review::e3b_28_f2_no_replacement_is_reserved_while_a_marker_names_the_owner_and_reinstate_works`
/// restarts the controller on such a store and shows that the marked slot
/// is given to nobody there, and the owner it names no other slot.
#[test]
fn e3b_28_a_free_slot_with_a_marker_is_quarantined() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let d = key(0x63).public();
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));

    change_slot(&work.runner, "slot0", |s| s.marker = Some(marker(d, 3)));
    let mut unseen = slot("slot1");
    unseen.marker = Some(marker(d, 4));
    let mut listed = work.runner.slots();
    listed.push(unseen);
    work.runner.set_slots(listed);
    wait_kicking(node, "both slots to be quarantined", || {
        rows(node).len() == 2 && facts(node, "slot0").0 == SlotState::Quarantined
    });
    let first = row(node, "slot0");
    assert_eq!(
        (first.state(), first.owner(), first.generation()),
        (SlotState::Quarantined, None, None)
    );
    let quarantine = first.quarantine().expect("a reason");
    assert_eq!(quarantine.cause, QuarantineCause::MarkerOnFreeSlot);
    assert_eq!(
        quarantine.marker.map(|m| (m.owner, m.generation)),
        Some((d, 3)),
        "the marker's owner and generation are kept"
    );
    let second = row(node, "slot1");
    assert_eq!(
        second
            .quarantine()
            .map(|q| (q.cause, q.marker.map(|m| m.generation))),
        Some((QuarantineCause::MarkerUnrecorded, Some(4))),
        "a slot first seen with a marker is recorded quarantined"
    );
    assert_eq!(
        runner_marker(&work.runner, "slot0"),
        Some(marker(d, 3)),
        "the marker is not touched"
    );

    let application = approved(&work, 0xab, "write");
    let created = install(node, &tenant_a(), &application, "write");
    let r = consent(node, &tenant_a(), &created);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_unavailable"),
        "a quarantined slot is offered to nobody: {}",
        r.text()
    );
}

/// E3b.28 (restore case 2): the store says a slot is assigned to A and
/// its marker names another owner. The slot is quarantined with its
/// owner cleared, so the data is handed to neither. The same for an
/// assigned slot whose marker is gone; a slot the runner no longer lists
/// keeps its owner.
#[test]
fn e3b_28_an_assigned_slot_whose_marker_names_another_owner_is_quarantined() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");
    installed_on(node, &tenant_b(), &application, "write", "slot1");
    let generation_b = generation(node, b);

    // slot0's marker names B; slot1's marker is gone.
    change_slot(&work.runner, "slot0", |s| {
        s.marker = Some(marker(b, generation_b));
    });
    change_slot(&work.runner, "slot1", |s| s.marker = None);
    wait_kicking(node, "both slots to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
            && facts(node, "slot1").0 == SlotState::Quarantined
    });
    let first = row(node, "slot0");
    assert_eq!(
        (first.owner(), first.quarantine().map(|q| q.cause)),
        (None, Some(QuarantineCause::MarkerMismatch)),
        "the owner is cleared"
    );
    assert_eq!(
        first
            .quarantine()
            .and_then(|q| q.marker)
            .map(|m| (m.owner, m.generation)),
        Some((b, generation_b)),
        "the reason names whom the marker names"
    );
    assert_eq!(
        facts(node, "slot1"),
        (
            SlotState::Quarantined,
            None,
            Some(QuarantineCause::MarkerMissing)
        ),
        "an assigned slot without its marker: the data is gone"
    );
    assert_eq!(
        runner_marker(&work.runner, "slot0"),
        Some(marker(b, generation_b)),
        "nothing was reserved over the other owner's marker"
    );
    assert!(
        node.store()
            .workspace_slot_of(a, generation(node, a))
            .expect("read")
            .is_none(),
        "A holds no slot now"
    );

    // A third slot, assigned and then no longer listed by the runner.
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");
    work.runner.set_slots(Vec::new());
    wait_kicking(node, "the unlisted slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    assert_eq!(
        facts(node, "slot0"),
        (
            SlotState::Quarantined,
            Some((a, generation(node, a))),
            Some(QuarantineCause::SlotMissing)
        ),
        "a slot the runner does not list keeps its owner"
    );
}

/// E3b.28: the administrator returns a quarantined slot to `assigned`
/// once the runner shows the same marker, no problem and no wipe; until
/// then the answer is 409 `workspace_mismatch` and nothing changes. A
/// slot quarantined with its owner cleared is reinstated to the owner
/// its marker names, if that member still holds that generation.
///
/// The cleared-owner case here is a member with no workspace
/// installation, so nothing competes to give that member another slot.
/// The case where the member has one, and the reconcile must not reserve
/// a replacement that would bar the reinstate, is
/// `review::e3b_28_f2_no_replacement_is_reserved_while_a_marker_names_the_owner_and_reinstate_works`.
#[test]
fn e3b_28_reinstate_returns_a_matching_slot_to_assigned() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let (a, b) = (tenant_a().public(), tenant_b().public());
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let generation_a = generation(node, a);
    let reinstate = |slot: &str, operation: &str| {
        let body = json!({"node": node.did.to_string(), "operation_id": operation}).to_string();
        node.admin_post(
            &admin(),
            &format!("/api/v1/workspace/slots/{slot}/reinstate"),
            body.as_bytes(),
        )
    };

    let r = reinstate("slot0", &op("reinstate"));
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "an assigned slot is not reinstated: {}",
        r.text()
    );
    change_slot(&work.runner, "slot0", |s| {
        s.problem = Some(SlotProblem::NotMounted);
    });
    wait_kicking(node, "the slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });

    let audit = node.audit_len();
    let r = reinstate("slot0", &op("reinstate"));
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_mismatch"),
        "still unmounted: {}",
        r.text()
    );
    let r = node.admin_post(
        &tenant_a(),
        "/api/v1/workspace/slots/slot0/reinstate",
        json!({"node": node.did.to_string(), "operation_id": op("reinstate")})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(r.status, 403, "only the administrator: {}", r.text());
    assert_eq!(facts(node, "slot0").0, SlotState::Quarantined);
    assert_eq!(node.audit_len(), audit, "a refusal changes nothing");

    // Root remounts the slot.
    change_slot(&work.runner, "slot0", |s| s.problem = None);
    let operation = op("reinstate");
    let r = reinstate("slot0", &operation);
    let answer = json!({
        "slot": "slot0", "state": "assigned", "owner": a.to_string(), "generation": generation_a
    });
    assert_eq!((r.status, r.json()), (200, answer.clone()), "{}", r.text());
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((a, generation_a)), None)
    );
    let again = reinstate("slot0", &operation);
    assert_eq!((again.status, again.json()), (200, answer), "the resend");
    assert_eq!(audit_count(node, "workspace.reinstated"), 1, "once");

    // The owner's job runs again.
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    run(node, &tenant_a(), &created.id, 1);
    wait_for("the create with the slot", || {
        let _ = proxy.poll(0);
        creates(&work.runner)
            .iter()
            .any(|c| c.mount.as_ref().is_some_and(|m| m.slot == "slot0"))
    });

    // A free slot whose marker names B in B's generation: quarantined
    // with no owner, then reinstated to B.
    let generation_b = generation(node, b);
    change_slot(&work.runner, "slot1", |s| {
        s.marker = Some(marker(b, generation_b));
    });
    wait_kicking(node, "slot1 to be quarantined", || {
        facts(node, "slot1").0 == SlotState::Quarantined
    });
    let r = reinstate("slot1", &op("reinstate"));
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Assigned, Some((b, generation_b)), None),
        "reinstated to the owner the marker names"
    );
}

/// E3b.28: a quarantined slot whose marker names a generation the
/// member does not hold is not reinstated: another generation's data is
/// never handed over. It can only be wiped.
#[test]
fn e3b_28_reinstate_refuses_a_marker_of_a_generation_the_member_does_not_hold() {
    let a = tenant_a().public();
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let stale_generation = generation(node, a) + 5;
    change_slot(&work.runner, "slot0", |s| {
        s.marker = Some(marker(a, stale_generation));
    });
    wait_kicking(node, "the slot to be quarantined", || {
        facts(node, "slot0").0 == SlotState::Quarantined
    });
    let body = json!({"node": node.did.to_string(), "operation_id": op("reinstate")}).to_string();
    let r = node.admin_post(
        &admin(),
        "/api/v1/workspace/slots/slot0/reinstate",
        body.as_bytes(),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_mismatch"),
        "another generation's data is not handed over: {}",
        r.text()
    );
    assert_eq!(facts(node, "slot0").0, SlotState::Quarantined);
}

/// E3b.28: with every slot taken, a consent that asks for a workspace is
/// 409 `workspace_unavailable` and commits nothing: the installation is
/// still `pending_consent`, no row changed and no audit record was
/// written. The same on a slot too small for the configured minimum.
#[test]
fn e3b_28_no_free_slot_at_consent_is_409() {
    let mut small = slot("slot1");
    small.usable_bytes = Some(MIN_USABLE - 1);
    let work = slot_node(vec![slot("slot0"), small]);
    let node = &work.node;
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");

    let created = install(node, &tenant_b(), &application, "write");
    let audit = node.audit_len();
    let before = reserves(&work.runner).len();
    let r = consent(node, &tenant_b(), &created);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_unavailable"),
        "{}",
        r.text()
    );
    let shown = tenant_get(
        node,
        &tenant_b(),
        &format!("/api/v1/installations/{}", created.id),
    );
    assert_eq!(
        shown.json()["state"],
        json!("pending_consent"),
        "nothing was committed"
    );
    assert_eq!(node.audit_len(), audit, "no audit record");
    assert_eq!(
        facts(node, "slot1"),
        (SlotState::Free, None, None),
        "a slot below the minimum is neither reserved nor quarantined"
    );
    assert_eq!(
        reserves(&work.runner).len(),
        before,
        "the runner was not asked"
    );
}

/// E3b.28: a slot the controller's reading offered but the runner then
/// measures below the minimum is never assigned. The store has no way
/// back from `reserved` to `free`, so the slot is quarantined with its
/// owner cleared (recorded as a changed size) instead of holding the
/// owner's reservation for ever; the consent stands without a slot.
#[test]
fn e3b_28_a_reserved_slot_the_runner_finds_too_small_is_quarantined_not_assigned() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let application = approved(&work, 0xab, "write");
    let created = install(node, &tenant_a(), &application, "write");

    work.runner.set_reserve(ReserveBehaviour::TooSmall);
    let r = consent(node, &tenant_a(), &created);
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"state": "active", "workspace": null})),
        "{}",
        r.text()
    );
    assert_eq!(
        facts(node, "slot0"),
        (
            SlotState::Quarantined,
            None,
            Some(QuarantineCause::SizeChanged)
        ),
        "quarantined with no owner"
    );
    assert_eq!(
        runner_marker(&work.runner, "slot0"),
        None,
        "no marker written"
    );
}

/// E3b.28: a create the runner refuses 409 `conflict` (it is reserving
/// the slot) is tried again: the lease expires without counting the
/// attempt, the job goes back to `pending`, the slot stays `assigned` and
/// nothing is quarantined. Once the runner accepts, the same job starts
/// with the slot.
#[test]
fn e3b_28_a_create_refused_conflict_is_retried_and_never_quarantines() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = installed_on(node, &tenant_a(), &application, "write", "slot0");
    let assigned = (SlotState::Assigned, Some((a, generation(node, a))), None);

    work.runner.set_create(CreateBehaviour::Refuse {
        status: 409,
        code: "conflict".to_owned(),
    });
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let id = run(node, &tenant_a(), &created.id, 1);
    wait_for("the refused lease to expire", || {
        let _ = proxy.poll(0);
        leases(node, &id)
            .first()
            .is_some_and(|l| l.state() == LeaseState::Expired)
    });
    let after = job(node, &id);
    assert_ne!(after.state(), JobState::Failed, "the job is not failed");
    assert_eq!(after.attempts(), 0, "the attempt is not counted");
    assert_eq!(after.outcome(), None, "and has no outcome");
    assert_eq!(facts(node, "slot0"), assigned, "the slot is untouched");
    assert_eq!(audit_count(node, "workspace.quarantined"), 0);

    // The next attempt waits for the store's backoff, on the node's
    // manual clock, and until the earlier lease is settled, which a list
    // can prove only 30 s after the controller started (rule 3 of "What
    // stopped means"), in real time.
    work.runner.set_create(CreateBehaviour::Run);
    node.clock.advance(600);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let _ = proxy.poll(0);
        if leases(node, &id)
            .last()
            .is_some_and(|l| l.state() == LeaseState::Started)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the job to start on a later attempt"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(
        creates(&work.runner)
            .last()
            .and_then(|c| c.mount.clone())
            .is_some_and(|m| m.slot == "slot0"),
        "the retry mounts the same slot"
    );
    assert_eq!(facts(node, "slot0"), assigned);
}

/// E3b.28: a reservation the runner neither finishes nor refuses for
/// what the slot holds is retried, never quarantined: with the runner
/// unreachable, and with 502 `daemon_error` (a check container that left
/// no report). From the third failure in a row for one slot the
/// controller logs an error naming the slot. The next resend finishes
/// it.
#[test]
fn e3b_28_a_reservation_that_keeps_failing_is_retried_and_logged_as_an_error_from_the_third() {
    init_capture();
    // The capture is shared by every test in this binary, so the line is
    // looked for by a member only this test has.
    let member = key(0x6d);
    let a = member.public();
    let logged = || {
        String::from_utf8_lossy(&captured())
            .lines()
            .any(|line| line.contains("a reservation keeps failing") && line.contains(&a.to_hex()))
    };
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    active(node, &member);
    node.clock.set(real_now());
    let application = approved(&work, 0xab, "write");
    let created = install(node, &member, &application, "write");
    let reserved = (SlotState::Reserved, Some((a, generation(node, a))), None);
    let operation = op("consent");

    work.runner.set_reserve(ReserveBehaviour::Down);
    let first = consent_as(node, &member, &created, &operation);
    assert_eq!(first.status, 503, "{}", first.text());
    // A resend that arrives while a slot pass has the same reserve out
    // answers at once and leaves the count to that pass, so a fixed number
    // of resends does not make a fixed number of counted failures. Resend
    // until the error is logged: every answer on the way is the same
    // refusal, and three resends are the least that can reach it.
    let deadline = Instant::now() + ACT;
    let mut resends = 0;
    while resends < 3 || !logged() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for failures in a row to be logged as an error"
        );
        let r = consent_as(node, &member, &created, &operation);
        assert_eq!(
            (r.status, r.code().as_str()),
            (503, "runner_unavailable"),
            "{}",
            r.text()
        );
        resends += 1;
        if resends >= 3 && !logged() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    assert_eq!(facts(node, "slot0"), reserved, "still reserved");

    // The slot pass the first consent woke has run by now, so the next
    // call the runner gets is this resend's reserve.
    work.runner.set_reserve(ReserveBehaviour::Ok);
    work.runner.refuse_next(502, "daemon_error");
    let r = consent_as(node, &member, &created, &operation);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "a check container without a report: {}",
        r.text()
    );
    assert_eq!(
        facts(node, "slot0"),
        reserved,
        "502 is no evidence about the slot: reserved, not quarantined"
    );
    assert_eq!(audit_count(node, "workspace.quarantined"), 0);

    let done = consent_as(node, &member, &created, &operation);
    assert_eq!(
        (done.status, done.json()["workspace"]["slot"].clone()),
        (200, json!("slot0")),
        "{}",
        done.text()
    );
}

/// E3b.28: a reservation refused for a changed size or a changed
/// filesystem identity is a mismatch like the others: the slot is
/// quarantined with its owner cleared, both recorded as `size_changed`,
/// and the consent stands without a slot.
#[test]
fn e3b_28_a_reservation_refused_for_a_changed_filesystem_quarantines_as_size_changed() {
    for field in ["size_changed", "filesystem_changed"] {
        let work = slot_node(vec![slot("slot0")]);
        let node = &work.node;
        let application = approved(&work, 0xab, "write");
        let created = install(node, &tenant_a(), &application, "write");
        work.runner.set_reserve(ReserveBehaviour::Mismatch(field));
        let r = consent(node, &tenant_a(), &created);
        assert_eq!(
            (r.status, r.json()),
            (200, json!({"state": "active", "workspace": null})),
            "{field}: {}",
            r.text()
        );
        assert_eq!(
            facts(node, "slot0"),
            (
                SlotState::Quarantined,
                None,
                Some(QuarantineCause::SizeChanged)
            ),
            "{field}"
        );
    }
}

/// E3b.28: before the runner has been read since the controller started,
/// a consent that asks for a workspace is 503 `runner_unavailable` with
/// nothing committed, because the controller does not yet know which
/// slots carry a marker. Once the runner answers, the same consent goes
/// through.
#[test]
fn e3b_28_consent_before_the_runner_is_read_is_503_and_commits_nothing() {
    let work = slot_node(vec![slot("slot0")]);
    let application = approved(&work, 0xab, "write");
    let created = install(&work.node, &tenant_a(), &application, "write");
    let (node, runner, _pod, _volume) = restarted_with_the_runner_down(work);

    let audit = node.audit_len();
    let r = consent(&node, &tenant_a(), &created);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing was committed");
    assert_eq!(facts(&node, "slot0"), (SlotState::Free, None, None));

    runner.come_up();
    let mut answer = None;
    wait_for("the consent to go through", || {
        let r = consent(&node, &tenant_a(), &created);
        let done = r.status == 200;
        answer = Some(r);
        done
    });
    assert_eq!(
        answer.expect("an answer").json()["workspace"]["slot"],
        json!("slot0")
    );
}

/// Stops `work`'s node and starts it again on the same volume with the
/// runner unreachable: the store holds its slot rows and the controller
/// has not read the runner since it started.
pub(crate) fn restarted_with_the_runner_down(
    work: WorkNode,
) -> (
    Node,
    ScriptedRunner,
    crate::common::PodStandIn,
    crate::common::Volume,
) {
    restarted_with_failing_scans(work, 0)
}

/// As [`restarted_with_the_runner_down`], with the enforcement worker's
/// first `scan_failures` full scans of the store failing.
pub(crate) fn restarted_with_failing_scans(
    work: WorkNode,
    scan_failures: u32,
) -> (
    Node,
    ScriptedRunner,
    crate::common::PodStandIn,
    crate::common::Volume,
) {
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    runner.go_down();
    node.stop();
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .tune(move |options| {
            options
                .with_pods(pods)
                .with_enforce_scan_failures(scan_failures)
        })
        .run();
    node.clock.set(real_now());
    (node, runner, pod, volume)
}

/// A per-slot credential, cache or skill directory the host never made is
/// named to the member, with no host path, in place of "send the request
/// again"; the slot stays `reserved`, and once the runner can make the
/// check the slot reconcile finishes it.
#[test]
fn e_slot_dir_missing_is_named_not_try_again() {
    for (field, phrase) in [
        ("workspace_auth_root", "credential directory"),
        ("workspace_cache_root", "cache directory"),
        ("workspace_member_skills_root", "skill directory"),
    ] {
        let work = slot_node(vec![slot("slot0")]);
        let node = &work.node;
        let application = approved(&work, 0xab, "write");
        let created = install(node, &tenant_a(), &application, "write");
        work.runner
            .set_reserve(ReserveBehaviour::MountMissing(field));
        let r = consent(node, &tenant_a(), &created);
        let text = r.text();
        assert_eq!(
            r.json()["error"]["code"],
            "workspace_unavailable",
            "{field}: {text}"
        );
        assert!(text.contains(phrase), "{field}: {text}");
        assert!(text.contains("ask the operator"), "{field}: {text}");
        assert!(!text.contains("send the request again"), "{field}: {text}");
        assert!(!text.contains("try again"), "{field}: {text}");
        assert!(!text.contains('/'), "{field}: no path is shown: {text}");
        assert_eq!(
            facts(node, "slot0").0,
            SlotState::Reserved,
            "{field}: the slot waits"
        );
        // The operator makes the directory; the slot reconcile finishes it.
        work.runner.set_reserve(ReserveBehaviour::Ok);
        wait_kicking(node, "the reservation to be finished", || {
            facts(node, "slot0").0 == SlotState::Assigned
        });
    }
}
