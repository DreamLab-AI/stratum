//! Step 3b-3 tests of the administrator's slot routes
//! (`api/workspace.rs`) and of the workspace evidence at invitation issue
//! and redemption (`api/members.rs`, `api/tenant.rs`): E3b.29.
//!
//! The nodes and helpers are those of [`crate::slots`]. A member's slot
//! reaches `wipe_pending` the way it does on a node: the member is
//! suspended and removed through the routes, the clock is moved past the
//! removal grace, and the purge is recorded through the store, as
//! `stratumd purge` records it.

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_node_core::{DidNostr, EventId, NostrSecretKey, UnixTime};
use stratum_store::{Actor, Mutation, QuarantineCause, Released, SlotState};
use stratum_work_wire::runner::{BlockedEntry, SlotProblem, WipeRequest};
use stratum_work_wire::testing::{ReserveBehaviour, RunnerCall, ScriptedRunner, WipeBehaviour};

use crate::common::{
    admin, invitation, invite, key, op, redeem_req, tenant_a, tenant_b, Node, Resp,
};
use crate::slots::{
    approved, audit_count, change_slot, consent, facts, generation, install, installed_on, marker,
    member_action, restarted_with_the_runner_down, row, runner_marker, slot, slot_node, wait_for,
    wait_kicking, TOTAL, USABLE,
};
use crate::support::WorkNode;

// ------------------------------------------------------------- helpers

pub(crate) fn wipes(runner: &ScriptedRunner) -> Vec<(String, WipeRequest)> {
    runner
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RunnerCall::Wipe { slot, request } => Some((slot, request)),
            _ => None,
        })
        .collect()
}

/// `body` addressed to `node`, as the client sends every administrator
/// request: the signed body names the node it is meant for. A body that
/// already has a `node` member is left as it is.
pub(crate) fn addressed(node: &Node, body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(object) = body.as_object_mut() {
        object
            .entry("node")
            .or_insert_with(|| json!(node.did.to_string()));
    }
    body
}

/// An administrator `POST` of `body`, addressed to `node`.
pub(crate) fn post(node: &Node, path: &str, body: &Value) -> Resp {
    node.admin_post(&admin(), path, addressed(node, body).to_string().as_bytes())
}

pub(crate) fn member_wipe_path(did: DidNostr) -> String {
    format!("/api/v1/members/{}/wipe-workspace", did.to_hex())
}

pub(crate) fn member_release_path(did: DidNostr) -> String {
    format!("/api/v1/members/{}/release-workspace", did.to_hex())
}

pub(crate) fn slot_wipe_path(slot: &str) -> String {
    format!("/api/v1/workspace/slots/{slot}/wipe")
}

fn listed(node: &Node) -> Value {
    let r = node.admin_get(&admin(), "/api/v1/workspace/slots");
    assert_eq!(r.status, 200, "list: {}", r.text());
    r.json()
}

/// Suspends, removes (archive waived) and purges `member`, so that its
/// slot waits for a wipe. Returns the generation that was purged.
pub(crate) fn purged(node: &Node, member: &NostrSecretKey) -> u64 {
    let did = member.public();
    let purged_generation = generation(node, did);
    let r = member_action(node, member, "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let body = json!({"node": node.did.to_string(), "operation_id": op("remove"), "require_archive": false});
    let r = post(
        node,
        &format!("/api/v1/members/{}/remove", did.to_hex()),
        &body,
    );
    assert_eq!(r.status, 200, "remove: {}", r.text());
    let not_before = r.json()["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");
    node.clock.set(not_before + 1);
    let now = UnixTime::from_secs(node.now());
    let mut store = node.store();
    store
        .begin_purge(did, now, Actor::Operator)
        .expect("begin the purge");
    store
        .finish_purge(did, purged_generation, now, Actor::Operator)
        .expect("finish the purge");
    purged_generation
}

/// A node with one slot assigned to tenant A, then A removed and purged:
/// `slot0` waits for A's wipe.
fn node_with_a_slot_waiting() -> (WorkNode, u64) {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    let purged_generation = purged(&work.node, &tenant_a());
    assert_eq!(
        facts(&work.node, "slot0"),
        (
            SlotState::WipePending,
            Some((tenant_a().public(), purged_generation)),
            None
        ),
        "the purge moved the slot to wipe_pending"
    );
    (work, purged_generation)
}

/// Suspends and removes (archive waived) `member`, and no more: the grace
/// is running and the slot is still the member's. Returns the generation
/// and `purge_not_before`.
fn removed(node: &Node, member: &NostrSecretKey) -> (u64, u64) {
    let did = member.public();
    let held = generation(node, did);
    let r = member_action(node, member, "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let body = json!({"node": node.did.to_string(), "operation_id": op("remove"), "require_archive": false});
    let r = post(
        node,
        &format!("/api/v1/members/{}/remove", did.to_hex()),
        &body,
    );
    assert_eq!(r.status, 200, "remove: {}", r.text());
    let not_before = r.json()["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");
    (held, not_before)
}

/// A node with one slot assigned to tenant A, then A removed and the grace
/// still running: `slot0` is A's and nothing has been purged.
fn node_with_a_removed_members_slot() -> (WorkNode, u64, u64) {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    let (held, not_before) = removed(&work.node, &tenant_a());
    assert_eq!(
        facts(&work.node, "slot0"),
        (SlotState::Assigned, Some((tenant_a().public(), held)), None),
        "removal keeps the slot"
    );
    (work, held, not_before)
}

/// A node whose `slot0` is quarantined with no owner because its marker
/// names `named` in generation 3 while the store says free.
fn node_with_a_quarantined_slot(named: DidNostr) -> WorkNode {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    change_slot(&work.runner, "slot0", |s| s.marker = Some(marker(named, 3)));
    wait_kicking(&work.node, "the slot to be quarantined", || {
        facts(&work.node, "slot0").0 == SlotState::Quarantined
    });
    work
}

/// Finding 2: after a restart the controller sweeps a removed member's
/// leftovers. The member is removed while its workspace worker runs, the
/// controller restarts, and the first pass stops the worker as an owner
/// stop, though no suspension proof survived the restart.
#[test]
fn e3b_22_a_restart_stops_a_removed_members_workspace_worker() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    let a = tenant_a().public();
    let (generation, _) = removed(&work.node, &tenant_a());
    // The worker appears after the removal's own enforcement ran, as one
    // whose stop never took effect; stops keep failing, so that no retry of
    // the live work removes it before the restart.
    work.runner.fail_owner_stops();
    work.runner.insert_workspace(a, generation, "slot0");

    let (node, runner, _pod, _volume) = crate::slots::restarted_with_the_runner_down(work);
    runner.allow_owner_stops();
    runner.come_up();
    wait_for("the removed member's worker to be stopped", || {
        runner.workspaces().is_empty()
    });
    assert!(
        runner.calls().contains(&RunnerCall::StopOwner(a)),
        "the sweep stopped the owner"
    );
    drop(node);
}

/// #76: a finished purge is not proof that a removed member's containers
/// are stopped (the purge runs offline and deletes pod data only), so a
/// restart sweeps a purged removed member too. Its worker is still found
/// and stopped.
#[test]
fn e3b_22_a_restart_stops_the_worker_of_a_removed_member_whose_purge_is_done() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    let a = tenant_a().public();
    let (generation, not_before) = removed(&work.node, &tenant_a());
    work.runner.fail_owner_stops();
    work.runner.insert_workspace(a, generation, "slot0");
    work.node.clock.set(not_before + 1);
    let now = UnixTime::from_secs(work.node.now());
    {
        let mut store = work.node.store();
        store
            .begin_purge(a, now, Actor::Operator)
            .expect("begin the purge");
        store
            .finish_purge(a, generation, now, Actor::Operator)
            .expect("finish the purge");
    }
    let done = work.node.store().member(a).expect("read").expect("member");
    assert!(
        matches!(done.purge(), stratum_store::PurgeProgress::Done { .. }),
        "the purge is done"
    );

    let (node, runner, _pod, _volume) = crate::slots::restarted_with_the_runner_down(work);
    runner.allow_owner_stops();
    runner.come_up();
    wait_for("the purged member's worker to be stopped", || {
        runner.workspaces().is_empty()
    });
    assert!(
        runner.calls().contains(&RunnerCall::StopOwner(a)),
        "the sweep stopped the owner although its purge was done"
    );
    drop(node);
}

/// Finding 4 of the alpha.22 external review: a failed full scan at start
/// (a transient store read error) must not lose the sweep. One scan fails,
/// reads then succeed, and with no further administrative mutation the
/// leftover workspace worker of the removed member is stopped by the retry.
#[test]
fn e3b_22_a_failed_startup_scan_is_retried_and_the_leftover_worker_is_stopped() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let application = approved(&work, 0xab, "write");
    installed_on(&work.node, &tenant_a(), &application, "write", "slot0");
    let a = tenant_a().public();
    let (generation, _) = removed(&work.node, &tenant_a());
    work.runner.fail_owner_stops();
    work.runner.insert_workspace(a, generation, "slot0");

    let (node, runner, _pod, _volume) = crate::slots::restarted_with_failing_scans(work, 1);
    runner.allow_owner_stops();
    runner.come_up();
    wait_for(
        "the retried scan to stop the removed member's worker",
        || runner.workspaces().is_empty(),
    );
    assert!(
        runner.calls().contains(&RunnerCall::StopOwner(a)),
        "the retried scan stopped the owner"
    );
    drop(node);
}

// --------------------------------------------------------------- tests

/// E3b.29: a wipe is refused unless the slot waits for a wipe. A member
/// whose slot is assigned has nothing to wipe, by name or without; the
/// runner is never asked and nothing is recorded. Once the member is
/// purged the wipe runs, expecting that member's marker, frees the slot,
/// and a resend gets the same answer without wiping again. Only the
/// administrator may ask.
#[test]
fn e3b_29_wipe_route_refuses_unless_wipe_pending() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");

    let audit = node.audit_len();
    for body in [
        json!({"operation_id": op("wipe")}),
        json!({"operation_id": op("wipe"), "slot": "slot0"}),
        json!({"operation_id": op("wipe"), "slot": "slot1"}),
    ] {
        let r = post(node, &member_wipe_path(a), &body);
        assert_eq!(
            (r.status, r.code().as_str()),
            (409, "conflict"),
            "{body}: {}",
            r.text()
        );
    }
    let r = post(
        node,
        &member_wipe_path(a),
        &json!({"operation_id": op("wipe"), "slot": "not-a-slot"}),
    );
    assert_eq!(r.status, 400, "a malformed slot name: {}", r.text());
    let r = post(
        node,
        &member_wipe_path(a),
        &json!({"operation_id": op("wipe"), "force": true}),
    );
    assert_eq!(r.status, 400, "an unknown member: {}", r.text());
    let r = node.admin_post(
        &admin(),
        &member_wipe_path(a),
        json!({"operation_id": op("wipe")}).to_string().as_bytes(),
    );
    assert_eq!(r.status, 400, "a body that names no node: {}", r.text());
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
    assert_eq!(node.audit_len(), audit, "nothing was recorded");
    assert_eq!(facts(node, "slot0").0, SlotState::Assigned);

    let purged_generation = purged(node, &tenant_a());
    assert_eq!(facts(node, "slot0").0, SlotState::WipePending);
    // `"slot": null`, as the client writes an unset slot, is the same as
    // the member absent.
    let body = addressed(
        node,
        &json!({"operation_id": op("wipe"), "slot": null, "quarantined": false}),
    );
    let r = node.admin_post(
        &tenant_b(),
        &member_wipe_path(a),
        body.to_string().as_bytes(),
    );
    assert_eq!(r.status, 403, "only the administrator: {}", r.text());
    let r = post(
        node,
        &member_wipe_path(tenant_b().public()),
        &json!({"operation_id": op("wipe"), "slot": "slot0"}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "another member's wipe does not reach A's slot: {}",
        r.text()
    );
    assert!(wipes(&work.runner).is_empty(), "still never asked");

    work.runner.set_wipe(WipeBehaviour::Ok(1234));
    let r = post(node, &member_wipe_path(a), &body);
    let answer = json!({"slot": "slot0", "entries_removed": 1234});
    assert_eq!((r.status, r.json()), (200, answer.clone()), "{}", r.text());
    assert_eq!(
        wipes(&work.runner),
        [(
            "slot0".to_owned(),
            WipeRequest {
                expect: Some(marker(a, purged_generation)),
                quarantined: false
            }
        )],
        "the runner was told whose marker to expect"
    );
    let freed = row(node, "slot0");
    assert_eq!(
        (
            freed.state(),
            freed.owner(),
            freed.generation(),
            freed.wipe_begun_at()
        ),
        (SlotState::Free, None, None, None),
        "the slot is free and names nobody"
    );
    let again = post(node, &member_wipe_path(a), &body);
    assert_eq!((again.status, again.json()), (200, answer), "the resend");
    assert_eq!(wipes(&work.runner).len(), 1, "wipes nothing again");
    assert_eq!(audit_count(node, "workspace.wipe.begun"), 1);
    assert_eq!(audit_count(node, "workspace.wipe.done"), 1);
    let view = node
        .admin_get(&admin(), &format!("/api/v1/members/{}", a.to_hex()))
        .json();
    assert_eq!(view["workspace"], json!(null), "the member view is clear");
}

/// E3b.38: releasing a removed member's slot wipes it in the same request,
/// before the grace ends. The runner is told whose marker to expect, the
/// slot is free and can be given to another member, the audit trail has
/// `workspace.released`, `workspace.wipe.begun` and `workspace.wipe.done`
/// and no purge record, and the member and its purge time are untouched.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "refusals that touch nothing, the release, its audit and the slot's next owner"
)]
fn e3b_38_release_route_wipes_and_frees_the_slot() {
    let (work, held, not_before) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    let view_path = format!("/api/v1/members/{}", a.to_hex());
    let view_before = node.admin_get(&admin(), &view_path).json();
    assert!(node.now() < not_before, "the grace is still running");

    // Refusals that touch nothing.
    let audit = node.audit_len();
    let body = json!({"operation_id": op("release")});
    let r = node.admin_post(
        &tenant_b(),
        &member_release_path(a),
        addressed(node, &body).to_string().as_bytes(),
    );
    assert_eq!(r.status, 403, "only the administrator: {}", r.text());
    let r = node.admin_post(
        &admin(),
        &member_release_path(a),
        body.to_string().as_bytes(),
    );
    assert_eq!(r.status, 400, "a body that names no node: {}", r.text());
    for reason in ["", "two\nlines"] {
        let r = post(
            node,
            &member_release_path(a),
            &json!({"operation_id": op("release"), "reason": reason}),
        );
        assert_eq!(r.status, 400, "reason {reason:?}: {}", r.text());
    }
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release"), "slot": "slot0"}),
    );
    assert_eq!(r.status, 400, "an unknown member of the body: {}", r.text());
    let r = post(
        node,
        &member_release_path(key(0x77).public()),
        &json!({"operation_id": op("release")}),
    );
    assert_eq!(r.status, 404, "a key with no membership: {}", r.text());
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
    assert_eq!(node.audit_len(), audit, "nothing was recorded");

    work.runner.set_wipe(WipeBehaviour::Ok(5));
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release"), "reason": "throwaway member"}),
    );
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 5})),
        "{}",
        r.text()
    );
    assert_eq!(
        wipes(&work.runner),
        [(
            "slot0".to_owned(),
            WipeRequest {
                expect: Some(marker(a, held)),
                quarantined: false
            }
        )],
        "the runner was told whose marker to expect"
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
    assert_eq!(audit_count(node, "workspace.released"), 1);
    assert_eq!(audit_count(node, "workspace.wipe.begun"), 1);
    assert_eq!(audit_count(node, "workspace.wipe.done"), 1);
    assert_eq!(audit_count(node, "workspace.wipe_pending"), 0, "no purge");
    assert_eq!(audit_count(node, "purge.begun"), 0, "no purge");
    let released = node
        .store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .into_iter()
        .map(|entry| entry.record().clone())
        .find(|record| record.action() == "workspace.released")
        .expect("the record");
    assert_eq!(released.detail()["reason"], "throwaway member", "reason");
    assert_eq!(released.detail()["member_state"], "removed", "state");
    assert_eq!(
        released.detail()["purge_not_before"],
        not_before.to_string(),
        "the purge time that was still ahead"
    );
    assert_eq!(
        node.admin_get(&admin(), &view_path).json()["state"],
        view_before["state"],
        "the member is still removed"
    );
    assert_eq!(
        node.admin_get(&admin(), &view_path).json()["purge_not_before"],
        view_before["purge_not_before"],
        "and its purge time is the same"
    );

    // The freed slot goes to another member, empty.
    let application = approved(&work, 0xac, "write");
    installed_on(node, &tenant_b(), &application, "write", "slot0");
    assert_eq!(
        facts(node, "slot0"),
        (
            SlotState::Assigned,
            Some((tenant_b().public(), generation(node, tenant_b().public()))),
            None
        ),
        "B holds it"
    );
}

/// E3b.38: a runner that finds the slot in use refuses the wipe; the slot
/// stays `wipe_pending` with its intent recorded, and the same release
/// sent again, or another, finishes it with one `workspace.released`.
#[test]
fn e3b_38_release_route_in_use_is_409_and_leaves_wipe_pending() {
    let (work, held, _) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    let waiting = (SlotState::WipePending, Some((a, held)), None);

    work.runner.set_wipe(WipeBehaviour::InUse);
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_in_use"),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), waiting, "waits for its wipe");
    assert!(
        row(node, "slot0").wipe_begun_at().is_some(),
        "the intent is recorded"
    );
    assert_eq!(audit_count(node, "workspace.released"), 1);

    work.runner.set_wipe(WipeBehaviour::Ok(2));
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release-again")}),
    );
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 2})),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
    assert_eq!(audit_count(node, "workspace.released"), 1, "recorded once");
    assert_eq!(audit_count(node, "workspace.wipe.begun"), 1, "begun once");
    assert_eq!(audit_count(node, "workspace.wipe.done"), 1);
}

/// Finding 7: an operation ID that finished member A's release and wipe is
/// a conflict, not a replay, for member B's request that names the same
/// slot with a byte-identical body, on `release-workspace` and on
/// `wipe-workspace`: nothing is wiped, B's slot does not move, and A's own
/// retry still gets the stored answer.
#[test]
fn e3b_38_an_operation_id_finished_for_one_members_slot_is_a_conflict_for_the_next_member() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let application = approved(&work, 0xab, "write");
    let (a, b) = (tenant_a().public(), tenant_b().public());
    installed_on(node, &tenant_a(), &application, "write", "slot0");
    removed(node, &tenant_a());
    work.runner.set_wipe(WipeBehaviour::Ok(4));
    let body = json!({"operation_id": op("shared")});
    let r = post(node, &member_release_path(a), &body);
    let answer = json!({"slot": "slot0", "entries_removed": 4});
    assert_eq!((r.status, r.json()), (200, answer.clone()), "{}", r.text());
    assert_eq!(wipes(&work.runner).len(), 1, "A's slot was wiped");

    // B is given the slot A left and is removed.
    installed_on(node, &tenant_b(), &application, "write", "slot0");
    let held = generation(node, b);
    removed(node, &tenant_b());
    let audit = node.audit_len();
    let r = post(node, &member_release_path(b), &body);
    assert_eq!(r.status, 409, "release: {}", r.text());
    assert_eq!(r.code(), "conflict", "{}", r.text());
    // The request is byte for byte the first member's: the message must not
    // call it a different request.
    assert!(
        !r.text().contains("for a different request") || r.text().contains("another member"),
        "the refusal names the true difference, the member or membership: {}",
        r.text()
    );
    assert!(
        r.text().contains("another member") && r.text().contains("earlier membership"),
        "the refusal names the member and the membership: {}",
        r.text()
    );
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((b, held)), None),
        "B's slot did not move"
    );
    assert_eq!(wipes(&work.runner).len(), 1, "nothing more was wiped");
    // `audit_len()` is already the next sequence number, so `from = audit`
    // is the first record written after the snapshot. Every record since
    // then is a failure except `key.*`. The one background task that
    // records anything for the members removed above is the key sync worker
    // (`keysync.rs` `pass`, through `reconcile_keys`, which writes `key.*`
    // records); it is the suspected source of the stray record in #130, not
    // an observed one. The refusal route (`release_workspace`) never writes
    // a key record, so the exclusion cannot hide the refusal's own write.
    let new_audit: Vec<_> = node
        .store()
        .audit_entries(audit, 50)
        .expect("audit entries")
        .into_iter()
        .filter(|e| !e.record().action().starts_with("key."))
        .collect();
    assert!(
        new_audit.is_empty(),
        "the refusal wrote an audit record: {new_audit:?}"
    );

    // The wipe route: B purged, its slot waiting for a wipe.
    let not_before = node
        .store()
        .member(b)
        .expect("read")
        .and_then(|m| m.purge_not_before())
        .expect("purge_not_before");
    node.clock.set(not_before.as_secs() + 1);
    let now = UnixTime::from_secs(node.now());
    {
        let mut store = node.store();
        store
            .begin_purge(b, now, Actor::Operator)
            .expect("begin the purge");
        store
            .finish_purge(b, held, now, Actor::Operator)
            .expect("finish the purge");
    }
    let r = post(node, &member_wipe_path(b), &body);
    assert_eq!(r.status, 409, "wipe-workspace: {}", r.text());
    assert_eq!(wipes(&work.runner).len(), 1, "B's data was not wiped");
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::WipePending, Some((b, held)), None),
        "B's slot waits for its own wipe"
    );

    // A's own retry is answered from the store.
    let again = post(node, &member_release_path(a), &body);
    assert_eq!((again.status, again.json()), (200, answer), "A's retry");
    assert_eq!(wipes(&work.runner).len(), 1, "and wipes nothing");
}

/// E3b.38: a release that finished, sent again, gets its stored answer
/// without asking the runner, even after the member's purge; and with
/// nothing to release a new request is a 409.
#[test]
fn e3b_38_release_replay_returns_the_stored_response() {
    let (work, held, not_before) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    work.runner.set_wipe(WipeBehaviour::Ok(9));
    let body = json!({"operation_id": op("release")});
    let r = post(node, &member_release_path(a), &body);
    let answer = json!({"slot": "slot0", "entries_removed": 9});
    assert_eq!((r.status, r.json()), (200, answer.clone()), "{}", r.text());

    let again = post(node, &member_release_path(a), &body);
    assert_eq!(
        (again.status, again.json()),
        (200, answer.clone()),
        "resend"
    );
    assert_eq!(wipes(&work.runner).len(), 1, "wiped once");

    // The purge runs later, as the operator's command does; the resend is
    // still answered.
    node.clock.set(not_before + 1);
    let now = UnixTime::from_secs(node.now());
    {
        let mut store = node.store();
        store
            .begin_purge(a, now, Actor::Operator)
            .expect("begin the purge");
        store
            .finish_purge(a, held, now, Actor::Operator)
            .expect("finish the purge");
    }
    assert_eq!(
        audit_count(node, "workspace.wipe_pending"),
        0,
        "no slot moved"
    );
    let after = post(node, &member_release_path(a), &body);
    assert_eq!(
        (after.status, after.json()),
        (200, answer),
        "after the purge"
    );
    assert_eq!(wipes(&work.runner).len(), 1, "still wiped once");

    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release-new")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "nothing left to release: {}",
        r.text()
    );
    assert_eq!(audit_count(node, "workspace.released"), 1);
}

/// E3b.38: a crash between the release and the wipe leaves the slot
/// `wipe_pending`, and the member's `wipe-workspace` finishes it.
#[test]
fn e3b_38_crash_after_release_is_finished_by_wipe_workspace() {
    let (work, held, _) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    // The release alone, as a request that died after its transaction.
    let mutation = Mutation::new(
        EventId::from_bytes([0xcd; 32]),
        admin().public(),
        UnixTime::from_secs(node.now()),
    )
    .with_operation_id(op("release").parse().expect("an operation id"));
    let rows = node
        .store()
        .release_workspace(&mutation, a, None)
        .expect("release in the store only");
    let Released::Slots(rows) = rows else {
        panic!("a release that moved the slot: {rows:?}");
    };
    assert_eq!(rows.len(), 1, "one slot");
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::WipePending, Some((a, held)), None)
    );
    assert!(wipes(&work.runner).is_empty(), "nothing wiped yet");

    work.runner.set_wipe(WipeBehaviour::Ok(4));
    let r = post(
        node,
        &member_wipe_path(a),
        &json!({"operation_id": op("wipe")}),
    );
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 4})),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
    assert_eq!(audit_count(node, "workspace.released"), 1);
    assert_eq!(audit_count(node, "workspace.wipe.done"), 1);
}

/// E3b.38: an operation ID that finished a different request (here the
/// configuration change) is refused 409 before anything moves: the slot is
/// still the member's, nothing is recorded and the runner is not asked.
#[test]
fn e3b_38_release_route_refuses_a_foreign_operation_id_and_writes_nothing() {
    let (work, held, _) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    // An earlier, different request finishes under a fixed operation ID.
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        json!({
            "node": node.did.to_string(),
            "operation_id": "foreign-operation",
            "base_revision": node.store().head_revision().expect("head").get(),
            "changes": [{"path": "membership.stewards", "value": [tenant_b().public().to_hex()]}],
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
    let audit = node.audit_len();
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": "foreign-operation"}),
    );
    assert_eq!(r.status, 409, "{}", r.text());
    assert!(
        r.text().contains("operation id"),
        "the refusal names the operation ID: {}",
        r.text()
    );
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((a, held)), None),
        "the slot did not move"
    );
    assert_eq!(audit_count(node, "workspace.released"), 0, "no record");
    assert_eq!(node.audit_len(), audit, "nothing was written");
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
}

/// E3b.38: a `reserved` slot whose marker was never written (a crash
/// between the reservation and the marker) is released and wiped to
/// `free`: the runner accepts an absent marker, so nothing is
/// quarantined.
///
/// The row is made by the product: the runner is down when A consents, so
/// the slot is reserved and has no marker, and the slot pass, which keeps
/// trying to finish it, leaves it so. Rewriting the runner's slot list and
/// the store behind the running node races that pass, which quarantines an
/// assigned slot whose marker went missing and clears its owner.
#[test]
fn e3b_38_release_route_frees_a_reserved_slot_that_has_no_marker() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    let created = install(node, &tenant_a(), &application, "write");
    work.runner.set_reserve(ReserveBehaviour::Down);
    let r = consent(node, &tenant_a(), &created);
    assert_eq!(r.status, 503, "{}", r.text());
    let (held, _) = removed(node, &tenant_a());
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Reserved, Some((a, held)), None),
        "reserved, and the runner shows no marker"
    );
    assert_eq!(runner_marker(&work.runner, "slot0"), None);

    work.runner.set_wipe(WipeBehaviour::Ok(0));
    // The slot pass starts a reserve of the row on every wake while the
    // runner is down, and the route refuses 409 for as long as one runs:
    // "send the request again once it has finished". A reserve the runner
    // does not answer ends at once, so the second send finds none, unless
    // another pass has begun; the same operation ID is sent each time.
    let release = json!({"operation_id": op("release")});
    let mut r = post(node, &member_release_path(a), &release);
    let deadline = Instant::now() + Duration::from_secs(20);
    while r.status == 409
        && r.text()
            .contains("a reservation of this member's slot is running")
    {
        assert!(Instant::now() < deadline, "the reservation never ended");
        std::thread::sleep(Duration::from_millis(20));
        r = post(node, &member_release_path(a), &release);
    }
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 0})),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
    assert_eq!(audit_count(node, "workspace.released"), 1);
    assert_eq!(
        audit_count(node, "workspace.quarantined"),
        0,
        "not quarantined"
    );
}

/// E3b.38: a steward (a key listed in `membership.stewards`) is not the
/// administrator: its request to the release route is 403, nothing is
/// recorded and the runner is not asked.
#[test]
fn e3b_38_release_route_refuses_a_steward() {
    let (work, held, _) = node_with_a_removed_members_slot();
    let node = &work.node;
    let a = tenant_a().public();
    let steward = tenant_b();
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        json!({
            "node": node.did.to_string(),
            "operation_id": op("stewards"),
            "base_revision": node.store().head_revision().expect("head").get(),
            "changes": [{"path": "membership.stewards", "value": [steward.public().to_hex()]}],
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());

    let audit = node.audit_len();
    let body = addressed(node, &json!({"operation_id": op("release")}));
    let r = node.admin_post(
        &steward,
        &member_release_path(a),
        body.to_string().as_bytes(),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (403, "forbidden"),
        "a steward is not the administrator: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing was recorded");
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
    assert_eq!(
        facts(node, "slot0"),
        (SlotState::Assigned, Some((a, held)), None),
        "the slot is untouched"
    );
}

/// E3b.38: an active or suspended member's slot is not released: 409, the
/// runner is not asked and nothing is recorded.
#[test]
fn e3b_38_release_route_refuses_a_suspended_member() {
    let work = slot_node(vec![slot("slot0"), slot("slot1")]);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot0");

    let audit = node.audit_len();
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "an active member: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing recorded");

    let r = member_action(node, &tenant_a(), "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let audit = node.audit_len();
    let r = post(
        node,
        &member_release_path(a),
        &json!({"operation_id": op("release-2")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "a suspended member: {}",
        r.text()
    );
    assert!(
        r.text().contains("suspend and remove the member first"),
        "the refusal says what to do: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing recorded");
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
    assert_eq!(facts(node, "slot0").0, SlotState::Assigned, "kept");
}

/// E3b.38: a `provisioned` member (admitted, its pod made, not yet
/// confirmed) holds no slot to release: the route answers 409 `conflict`,
/// the runner is not asked and nothing is recorded.
#[test]
fn e3b_38_release_route_refuses_a_provisioned_member() {
    let work = slot_node(vec![slot("slot0")]);
    let node = &work.node;
    let newcomer = spare_newcomer();
    crate::common::provisioned(node, &newcomer);
    let did = newcomer.public();
    let audit = node.audit_len();
    let r = post(
        node,
        &member_release_path(did),
        &json!({"operation_id": op("release")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "a provisioned member: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing recorded");
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
}

/// A key that is not yet a member of the node.
fn spare_newcomer() -> NostrSecretKey {
    crate::common::key(0x77)
}

/// E3b.29: a quarantined slot is wiped only when the request says
/// `quarantined: true`. Without it, by member or by slot, the request is
/// refused and the runner is not asked. Addressed to a member, the slot
/// must name that member. With the option the runner is told to accept
/// whatever marker is there, and the slot is freed.
#[test]
fn e3b_29_a_quarantined_slot_needs_the_option() {
    let d = key(0x64).public();
    let work = node_with_a_quarantined_slot(d);
    let node = &work.node;
    let audit = node.audit_len();

    let r = post(
        node,
        &member_wipe_path(d),
        &json!({"operation_id": op("wipe"), "slot": "slot0"}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "by member, without the option: {}",
        r.text()
    );
    let r = post(
        node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe")}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (400, "bad_request"),
        "by slot, without the option: {}",
        r.text()
    );
    let r = post(
        node,
        &member_wipe_path(d),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(
        r.status,
        400,
        "the option needs the slot named: {}",
        r.text()
    );
    let r = post(
        node,
        &member_wipe_path(tenant_b().public()),
        &json!({"operation_id": op("wipe"), "slot": "slot0", "quarantined": true}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "the slot does not name that member: {}",
        r.text()
    );
    let r = post(
        node,
        &slot_wipe_path("slot1"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "conflict"),
        "a free slot is not wiped: {}",
        r.text()
    );
    let r = post(
        node,
        &slot_wipe_path("slot7"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(r.status, 404, "an unknown slot: {}", r.text());
    assert!(wipes(&work.runner).is_empty(), "the runner was never asked");
    assert_eq!(node.audit_len(), audit, "nothing was recorded");
    assert_eq!(facts(node, "slot0").0, SlotState::Quarantined);

    work.runner.set_wipe(WipeBehaviour::Ok(7));
    let r = post(
        node,
        &member_wipe_path(d),
        &json!({"operation_id": op("wipe"), "slot": "slot0", "quarantined": true}),
    );
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 7})),
        "{}",
        r.text()
    );
    assert_eq!(
        wipes(&work.runner),
        [(
            "slot0".to_owned(),
            WipeRequest {
                expect: None,
                quarantined: true
            }
        )]
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
}

/// E3b.29: the slot route wipes a quarantined slot whoever its marker
/// names, here a key the store has never held. The body's `slot` may be
/// absent, `null` (as the client sends it) or the path's own slot; any
/// other slot is 400 and nothing is wiped.
#[test]
fn e3b_29_the_slot_route_takes_its_slot_from_the_path() {
    let d = key(0x6c).public();
    let work = node_with_a_quarantined_slot(d);
    let r = post(
        &work.node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(r.status, 200, "slot absent: {}", r.text());
    assert_eq!(facts(&work.node, "slot0").0, SlotState::Free);

    let work = node_with_a_quarantined_slot(d);
    let r = post(
        &work.node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "slot": "slot1", "quarantined": true}),
    );
    assert_eq!(
        (r.status, r.code().as_str()),
        (400, "bad_request"),
        "a body naming another slot: {}",
        r.text()
    );
    let r = post(
        &work.node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "slot": null, "quarantined": true}),
    );
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 0})),
        "slot: null is accepted: {}",
        r.text()
    );
    assert_eq!(facts(&work.node, "slot0").0, SlotState::Free);
    let work = node_with_a_quarantined_slot(d);
    let r = post(
        &work.node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "slot": "slot0", "quarantined": true}),
    );
    assert_eq!(r.status, 200, "the path's own slot: {}", r.text());
    assert_eq!(facts(&work.node, "slot0").0, SlotState::Free);
}

/// E3b.29: a wipe the runner refuses because a container of the owner
/// still exists is 409 `workspace_in_use`; a wipe that stops at an entry
/// is 409 `workspace_wipe_incomplete` naming the entry; a wipe still
/// running is 503 `runner_unavailable`. None changes the slot's state or
/// owner, and the store records the wipe begun once. The same request
/// sent again then finishes it.
#[test]
fn e3b_29_in_use_is_409_and_changes_nothing() {
    let (work, purged_generation) = node_with_a_slot_waiting();
    let node = &work.node;
    let a = tenant_a().public();
    let waiting = (SlotState::WipePending, Some((a, purged_generation)), None);
    let body = json!({"operation_id": op("wipe")});

    work.runner.set_wipe(WipeBehaviour::InUse);
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_in_use"),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), waiting, "state and owner unchanged");
    assert!(
        row(node, "slot0").wipe_begun_at().is_some(),
        "the intent is recorded, so the slot is never treated as empty"
    );

    work.runner
        .set_wipe(WipeBehaviour::Incomplete(vec![BlockedEntry {
            path: "a/b".to_owned(),
            reason: "mount_point".to_owned(),
        }]));
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_wipe_incomplete"),
        "{}",
        r.text()
    );
    assert_eq!(
        r.json()["error"]["errors"],
        json!([{"path": "a/b", "reason": "mount_point"}]),
        "the blocked entry is named"
    );
    assert_eq!(facts(node, "slot0"), waiting);

    work.runner.set_wipe(WipeBehaviour::Running);
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), waiting);
    let entry = &listed(node)["slots"][0];
    assert_eq!(
        (
            &entry["state"],
            &entry["wipe_begun"],
            &entry["runner"]["wiping"]
        ),
        (&json!("wipe_pending"), &json!(true), &json!(true)),
        "the list shows the unfinished wipe: {entry}"
    );
    assert_eq!(audit_count(node, "workspace.wipe.begun"), 1, "begun once");
    assert_eq!(audit_count(node, "workspace.wipe.done"), 0);

    // A slot whose wipe has begun is given to nobody.
    let application = approved(&work, 0xac, "write");
    installed_on(node, &tenant_b(), &application, "write", "slot1");

    work.runner.set_wipe(WipeBehaviour::Ok(3));
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(
        (r.status, r.json()),
        (200, json!({"slot": "slot0", "entries_removed": 3})),
        "the same request finishes it: {}",
        r.text()
    );
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
    assert_eq!(wipes(&work.runner).len(), 4, "four calls in all");
}

/// E3b.29: a wipe the runner refuses because the slot's marker is not
/// the one the wipe expected removes nothing and quarantines the slot
/// with its owner cleared; the administrator sees 409
/// `workspace_mismatch`.
#[test]
fn e3b_29_a_wrong_marker_quarantines_the_slot() {
    let (work, _) = node_with_a_slot_waiting();
    let node = &work.node;
    let a = tenant_a().public();
    let other = marker(key(0x65).public(), 2);
    change_slot(&work.runner, "slot0", |s| s.marker = Some(other));

    work.runner.set_wipe(WipeBehaviour::Mismatch);
    let body = json!({"operation_id": op("wipe")});
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_mismatch"),
        "{}",
        r.text()
    );
    let quarantined = row(node, "slot0");
    assert_eq!(
        (quarantined.state(), quarantined.owner()),
        (SlotState::Quarantined, None),
        "quarantined, owner cleared"
    );
    let quarantine = quarantined.quarantine().expect("a reason");
    assert_eq!(quarantine.cause, QuarantineCause::MarkerMismatch);
    assert_eq!(
        quarantine.marker.map(|m| (m.owner, m.generation)),
        Some((other.owner, 2)),
        "the reason keeps the marker the runner reports"
    );
    assert!(
        quarantined.wipe_begun_at().is_some(),
        "and the slot stays recorded half-wiped"
    );
    assert_eq!(audit_count(node, "workspace.wipe.done"), 0);

    // The member's route no longer reaches it; the slot route does.
    let r = post(node, &member_wipe_path(a), &body);
    assert_eq!(r.status, 409, "{}", r.text());
    work.runner.set_wipe(WipeBehaviour::Ok(0));
    let r = post(
        node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(facts(node, "slot0"), (SlotState::Free, None, None));
}

/// E3b.29: a key is not admitted while a slot marker names it, in any
/// generation: the invitation is 409 `workspace_present`, and so is the
/// redemption of an invitation issued before the marker was seen, which
/// stays issued. The store's own rows refuse the same way without any
/// marker. Once the slot is wiped the key is invited and admitted.
#[test]
fn e3b_29_invitation_is_workspace_present_while_a_marker_names_the_key() {
    let d = key(0x66);
    let x = key(0x67);
    let y = key(0x68);
    let work = node_with_a_quarantined_slot(d.public());
    let node = &work.node;

    // Y is invited while nothing names it.
    let for_y = invitation(node, &y.public());

    // The marker on the quarantined slot now names X, then Y: only the
    // runner's report says so; the row still names D.
    change_slot(&work.runner, "slot0", |s| {
        s.marker = Some(marker(x.public(), 8));
    });
    wait_kicking(node, "the marker to be read", || {
        listed(node)["slots"][0]["runner"]["marker"]["generation"] == json!(8)
    });
    assert_eq!(
        row(node, "slot0")
            .quarantine()
            .and_then(|q| q.marker)
            .map(|m| m.owner),
        Some(d.public()),
        "the row still names D"
    );
    let audit = node.audit_len();
    let r = invite(node, &x.public(), None);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_present"),
        "a marker names X: {}",
        r.text()
    );
    let r = invite(node, &d.public(), None);
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_present"),
        "a row names D: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "a refusal writes nothing");

    change_slot(&work.runner, "slot0", |s| {
        s.marker = Some(marker(y.public(), 1));
    });
    wait_kicking(node, "the marker to be read", || {
        listed(node)["slots"][0]["runner"]["marker"]["generation"] == json!(1)
    });
    let r = node.tenant(&redeem_req(node, &y, for_y));
    assert_eq!(
        (r.status, r.code().as_str()),
        (409, "workspace_present"),
        "redemption is refused too: {}",
        r.text()
    );
    assert!(
        node.store().member(y.public()).expect("read").is_none(),
        "Y was not admitted"
    );
    let r = invite(node, &x.public(), None);
    assert_eq!(r.status, 200, "X is no longer named: {}", r.text());

    // The wipe clears the marker and the row.
    let r = post(
        node,
        &slot_wipe_path("slot0"),
        &json!({"operation_id": op("wipe"), "quarantined": true}),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    let r = node.tenant(&redeem_req(node, &y, for_y));
    assert_eq!(
        r.status,
        200,
        "the same invitation now admits: {}",
        r.text()
    );
    let r = invite(node, &d.public(), None);
    assert_eq!(r.status, 200, "and D can be invited: {}", r.text());
}

/// E3b.29: after a start, until the runner has been read, a node whose
/// store holds slot rows refuses every invitation and redemption with
/// 503 `runner_unavailable` and stores nothing: a marker the store does
/// not know may name the key. Once the runner answers they go through.
#[test]
fn e3b_29_no_runner_read_with_slot_rows_refuses_invitations_503() {
    let x = key(0x69);
    let y = key(0x6a);
    let work = slot_node(vec![slot("slot0")]);
    let for_y = invitation(&work.node, &y.public());
    let (node, runner, _pod, _volume) = restarted_with_the_runner_down(work);

    let audit = node.audit_len();
    let r = invite(&node, &x.public(), None);
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    let r = node.tenant(&redeem_req(&node, &y, for_y));
    assert_eq!(
        (r.status, r.code().as_str()),
        (503, "runner_unavailable"),
        "{}",
        r.text()
    );
    assert_eq!(node.audit_len(), audit, "nothing was stored");
    assert_eq!(
        listed(&node)["slots"][0]["runner"],
        json!(null),
        "the list says the runner has not been read"
    );

    runner.come_up();
    wait_for("the runner to be read", || {
        listed(&node)["slots"][0]["runner"] != json!(null)
    });
    let r = invite(&node, &x.public(), None);
    assert_eq!(r.status, 200, "{}", r.text());
    let r = node.tenant(&redeem_req(&node, &y, for_y));
    assert_eq!(r.status, 200, "{}", r.text());
}

/// E3b.29: the slot list shows every row with its state, owner,
/// generation, sizes, quarantine and the runner's last report, so the
/// administrator can read what a marker names before wiping. It is the
/// administrator's alone.
#[test]
fn e3b_29_the_slot_list_joins_each_row_with_the_runners_last_report() {
    let d = key(0x6b).public();
    let work = node_with_a_quarantined_slot(d);
    let node = &work.node;
    let a = tenant_a().public();
    let application = approved(&work, 0xab, "write");
    installed_on(node, &tenant_a(), &application, "write", "slot1");
    change_slot(&work.runner, "slot1", |s| {
        s.problem = Some(SlotProblem::NotMounted);
    });
    wait_kicking(node, "slot1 to be quarantined", || {
        facts(node, "slot1").0 == SlotState::Quarantined
    });

    let d_marker = json!({"owner": d.to_hex(), "generation": 3});
    let a_marker = json!({"owner": a.to_hex(), "generation": generation(node, a)});
    assert_eq!(
        listed(node),
        json!({"slots": [
            {
                "slot": "slot0", "state": "quarantined", "owner": null, "generation": null,
                "total_bytes": TOTAL, "usable_bytes": USABLE, "wipe_begun": false,
                "quarantine": {"cause": "marker_on_free_slot", "marker": d_marker},
                "runner": {"marker": d_marker, "wiping": false, "problem": null}
            },
            {
                "slot": "slot1", "state": "quarantined", "owner": a.to_string(),
                "generation": generation(node, a),
                "total_bytes": TOTAL, "usable_bytes": USABLE, "wipe_begun": false,
                "quarantine": {"cause": "not_mounted", "marker": a_marker},
                "runner": {"marker": a_marker, "wiping": false, "problem": "not_mounted"}
            }
        ]})
    );

    work.runner.set_slots(vec![slot("slot1")]);
    wait_kicking(node, "the runner's shorter list to be read", || {
        listed(node)["slots"][0]["runner"]["problem"] == json!("not_listed")
    });
    let r = node.admin_get(&tenant_a(), "/api/v1/workspace/slots");
    assert_eq!(r.status, 403, "only the administrator: {}", r.text());
    let r = node.tenant(&node.tenant_req(&tenant_a(), "GET", "/api/v1/workspace/slots", None));
    assert_eq!(r.status, 404, "never on the tenant socket: {}", r.text());
}
