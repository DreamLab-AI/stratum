//! Step 3a: suspension, resumption, removal, enforcement and the
//! administrator routes (E3a.1, E3a.2, E3a.3, E3a.7, E3a.8 restart, E3a.10,
//! E3a.17, E3a.19, E3a.25).

use std::time::Duration;

use serde_json::{json, Value};
use stratum_store::Actor;

use crate::common::{
    active, admin, bind, confirm, fresh, gate_id, invitation, key, op, provisioned, redeem_req,
    stranger, tenant_a, tenant_b, wait_for_state, Node, PodStandIn, Req, Start, Volume, CONFIRM,
    OPERATION,
};
use crate::e3a::{
    act, act_did, action_body, assert_audited, enforcement, gate_a, gate_ack, gate_connect,
    gate_poll, last_audit, listed, member_path, remove, remove_body, resume, show, suspend, Basis,
};

/// E3a.1: `suspend` moves a `provisioned` or `active` member to
/// `suspended`, raises the suspension number, audits actor, target,
/// generation and operation, and publishes a directory revision that lists
/// the member as `suspended`. From any other state it is 409 and changes
/// nothing.
#[test]
fn e3a_1_suspend_from_every_state() {
    let (_volume, pod, node) = fresh();
    active(&node, &tenant_a());
    provisioned(&node, &tenant_b());
    pod.set(|b| b.fail_next = u32::MAX);
    crate::common::admit(&node, &stranger());
    let (epoch, rev0) = gate_connect(&node);

    for key in [tenant_a(), tenant_b()] {
        let did = key.public();
        let before = show(&node, &did)["state"].clone();
        let answer = suspend(&node, &key);
        assert_eq!(answer["state"], "suspended", "{before}: state");
        assert_eq!(answer["suspension"], 1, "{before}: first suspension");
        assert_eq!(
            answer["enforcement"], "enforcing",
            "{before}: a new suspension"
        );
        let rev = answer["directory_rev"].as_u64().expect("directory_rev");
        assert!(rev > rev0, "{before}: a new revision");
        assert_audited(&node, "member.suspended", &did, 1);
        assert_eq!(
            last_audit(&node).2.get("from"),
            before.as_str().map(str::to_owned).as_ref(),
            "remembered state audited"
        );
        let directory = gate_ack(&node, &epoch, rev - 1);
        assert_eq!(
            directory["rev"].as_u64(),
            Some(rev),
            "{before}: published at once"
        );
        assert_eq!(
            listed(&directory, &did),
            Some(json!({"pk": did.to_hex(), "state": "suspended", "over_quota": false})),
            "{before}: listed as suspended"
        );
        let view = show(&node, &did);
        assert_eq!(view["suspension"], 1, "{before}: read back");
        assert!(view["suspended_at"].is_u64(), "{before}: suspended_at");
    }

    // Reserved (the stranger, whose provisioning keeps failing), suspended
    // and unknown members.
    let audit = node.audit_len();
    for (did, status, what) in [
        (stranger().public(), 409, "reserved"),
        (tenant_a().public(), 409, "already suspended"),
        (key(0x44).public(), 404, "unknown"),
    ] {
        let refused = act_did(&node, &did, "suspend");
        assert_eq!(refused.status, status, "{what}: {}", refused.text());
    }
    assert_eq!(node.audit_len(), audit, "refusals change nothing");
    assert_eq!(
        show(&node, &stranger().public())["state"],
        "reserved",
        "unchanged"
    );
}

/// E3a.2: enforcement follows the gate's acknowledgement of the revision
/// that listed the suspension, only while that suspension is current; a
/// restarted gate takes over at once, the replaced one is refused, and the
/// new gate's acknowledgement counts only from 310 s after the replaced
/// gate's last answer.
#[test]
fn e3a_2_enforcement_with_a_scripted_gate() {
    let (_volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    let a = tenant_a().public();
    let (epoch, _) = gate_connect(&node);

    let first = suspend(&node, &tenant_a());
    let rev = first["directory_rev"].as_u64().expect("rev");
    assert_eq!(enforcement(&node, &a), "enforcing", "nothing acknowledged");
    gate_ack(&node, &epoch, rev - 1);
    assert_eq!(enforcement(&node, &a), "enforcing", "an older revision");
    gate_ack(&node, &epoch, rev);
    assert_eq!(enforcement(&node, &a), "enforced", "acknowledged");
    let replay = node.admin_post(
        &admin(),
        &member_path(&a, Some("suspend")),
        &action_body(&node, "x"),
    );
    assert_eq!(
        replay.status,
        409,
        "suspending a suspended member: {}",
        replay.text()
    );

    // Resume, then a poll at the resume's revision: the ended suspension is
    // not what the poll acknowledges, and a second one starts at enforcing.
    resume(&node, &tenant_a());
    assert_eq!(enforcement(&node, &a), Value::Null, "not suspended");
    let after_resume = gate_ack(&node, &epoch, rev)["rev"].as_u64().expect("rev");
    gate_ack(&node, &epoch, after_resume);
    let second = suspend(&node, &tenant_a());
    assert_eq!(second["suspension"], 2, "second suspension");
    assert_eq!(second["enforcement"], "enforcing", "starts again");
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "the resume's revision does not count"
    );

    // 100 s later a restarted gate takes over at once and acknowledges the
    // second suspension; gate A is refused from then on.
    let rev2 = second["directory_rev"].as_u64().expect("rev");
    node.clock.advance(100);
    let other = gate_poll(&node, &gate_id(0xb2), Some((&epoch, rev2)), 0);
    assert_eq!(other.status, 200, "the new gate: {}", other.text());
    assert_eq!(
        other.json()["rev"].as_u64(),
        Some(rev2),
        "answered normally"
    );
    let replaced = gate_poll(&node, &gate_a(), Some((&epoch, rev2)), 0);
    assert_eq!(replaced.status, 409, "gate A: {}", replaced.text());
    assert_eq!(replaced.code(), "conflict", "gate A code");
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "gate A's lease may still run"
    );

    // Gate A was last answered at T0; the new gate at T0 + 100, so the
    // fallback alone would wait until T0 + 410.
    node.clock.advance(209);
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "309 s after gate A's last answer"
    );
    node.clock.advance(1);
    assert_eq!(
        enforcement(&node, &a),
        "enforced",
        "310 s after gate A's last answer, by the new gate's acknowledgement"
    );
}

/// E3a.2: the fallback counts from when an answer was sent, not from when
/// the poll arrived: a long poll parked across the suspension is answered
/// then, and the 310 s run from that moment.
#[test]
fn e3a_2_delayed_answer_and_a_parked_poll() {
    let (_volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    let a = tenant_a().public();
    let (epoch, rev) = gate_connect(&node);
    let parked = park(&node, &epoch, rev);
    node.clock.advance(400);

    let answer = suspend(&node, &tenant_a());
    let woke = parked.join().expect("parked poll");
    assert_eq!(woke.status, 200, "parked poll answered");
    assert_eq!(
        woke.json()["rev"].as_u64(),
        answer["directory_rev"].as_u64(),
        "answered with the suspension's revision"
    );
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "the gate has not acknowledged it"
    );
    node.clock.advance(309);
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "309 s after the delayed answer"
    );
    node.clock.advance(1);
    assert_eq!(
        enforcement(&node, &a),
        "enforced",
        "310 s after the delayed answer"
    );
}

/// E3a.2: a new gate takes over while gate A's long poll is parked. The
/// takeover wakes the parked poll at once and it is refused, not
/// answered; the new gate is answered normally.
#[test]
fn e3a_2_a_takeover_wakes_and_refuses_the_parked_poll() {
    let (_volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    let (epoch, rev) = gate_connect(&node);
    let parked = park(&node, &epoch, rev);
    let started = std::time::Instant::now();
    let taken = gate_poll(&node, &gate_id(0xb2), None, 0);
    assert_eq!(taken.status, 200, "the new gate: {}", taken.text());
    let woke = parked.join().expect("parked poll");
    assert_eq!(woke.status, 409, "the parked poll: {}", woke.text());
    assert_eq!(woke.code(), "conflict", "parked poll code");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "woken by the takeover, not by its 30 s wait: {:?}",
        started.elapsed()
    );
}

/// Gate A's long poll holding `rev` of `epoch`, parked for up to 30 s on
/// its own thread; returns once the controller reports the poll parked
/// (review R43: not after a sleep that assumes it has).
fn park(node: &Node, epoch: &str, rev: u64) -> std::thread::JoinHandle<crate::common::Resp> {
    let before = node.parked_polls();
    let socket = node.gate.clone();
    let parked_epoch = epoch.to_owned();
    let parked = std::thread::spawn(move || {
        crate::common::poll(
            &socket,
            &crate::common::Poll {
                gate: &crate::e3a::gate_a(),
                applied: Some((&parked_epoch, rev)),
                drained: false,
                tainted: false,
                wait: 30,
            },
        )
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while node.parked_polls() <= before {
        assert!(!parked.is_finished(), "the poll was answered, not parked");
        assert!(
            std::time::Instant::now() < deadline,
            "the poll never parked"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    parked
}

/// E3a.2 and review R43: the controller is killed (`abort`, no shutdown)
/// straight after a suspension commits, before any poll. Started again, the
/// suspension is there and `enforcing` until the gate polls naming the new
/// epoch. The kill happens in a child process (this test, re-run).
#[test]
fn e3a_2_killed_after_commit_before_any_poll() {
    const CHILD: &str = "STRATUM_TEST_KILL_AFTER_SUSPEND";
    if let Some(root) = std::env::var_os(CHILD) {
        let volume = Volume::reopen(std::path::Path::new(&root));
        let pod = PodStandIn::start(volume.pods.clone());
        let node = Start::new(&volume, &pod).run();
        bind(&node, &volume, &[]);
        active(&node, &tenant_a());
        suspend(&node, &tenant_a());
        std::process::abort();
    }
    let volume = Volume::new();
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "e3a_lifecycle::e3a_2_killed_after_commit_before_any_poll",
            "--test-threads=1",
        ])
        .env(CHILD, volume.dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run the child");
    {
        use std::os::unix::process::ExitStatusExt as _;
        assert_eq!(
            status.signal(),
            Some(6),
            "the child was killed by SIGABRT: {status:?}"
        );
    }
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    let a = tenant_a().public();
    let view = show(&node, &a);
    assert_eq!(view["state"], "suspended", "the commit survived the kill");
    assert_eq!(view["enforcement"], "enforcing", "after the kill");
    let first = gate_poll(&node, &gate_a(), None, 0).json();
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "answered, not acknowledged"
    );
    let epoch = first["epoch"].as_str().expect("epoch");
    gate_ack(&node, epoch, first["rev"].as_u64().expect("rev"));
    assert_eq!(
        enforcement(&node, &a),
        "enforced",
        "a poll naming the new epoch"
    );
}

/// E3a.2 and E3a.8: a suspension committed with no poll after it survives a
/// restart and is `enforcing` in the new epoch until the gate polls naming
/// that epoch, or 310 s after the start.
#[test]
fn e3a_2_restart_after_commit_before_any_poll() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    active(&node, &tenant_a());
    let a = tenant_a().public();
    suspend(&node, &tenant_a());
    node.stop();

    let node = Start::new(&volume, &pod).run();
    let view = show(&node, &a);
    assert_eq!(view["state"], "suspended", "survives the restart");
    assert_eq!(view["enforcement"], "enforcing", "after a restart");
    let first = gate_poll(&node, &crate::e3a::gate_a(), None, 0).json();
    assert_eq!(
        listed(&first, &a).map(|m| m["state"].clone()),
        Some(json!("suspended")),
        "the first directory lists the suspension"
    );
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "answered, not yet acknowledged"
    );
    let epoch = first["epoch"].as_str().expect("epoch");
    gate_ack(&node, epoch, first["rev"].as_u64().expect("rev"));
    assert_eq!(
        enforcement(&node, &a),
        "enforced",
        "a poll naming the new epoch"
    );
    node.stop();

    let node = Start::new(&volume, &pod).run();
    assert_eq!(enforcement(&node, &a), "enforcing", "another restart");
    let first = gate_poll(&node, &crate::e3a::gate_a(), None, 0);
    assert_eq!(first.status, 200, "first poll");
    assert_eq!(
        enforcement(&node, &a),
        "enforcing",
        "a poll naming no epoch acknowledges nothing"
    );
    node.clock.advance(310);
    assert_eq!(
        enforcement(&node, &a),
        "enforced",
        "310 s after the last answer"
    );
}

/// E3a.3 (review D07): `redeem` and `confirm` by a suspended key are 403
/// `suspended` before any stored response is looked up: an exact resend of
/// the original request, a stale one, and a fresh redemption. The key may
/// still read `operation`.
#[test]
fn e3a_3_admission_routes_refuse_a_suspended_key_first() {
    let (_volume, _pod, node) = fresh();
    let a = tenant_a();
    let id = invitation(&node, &a.public());
    let redeem = redeem_req(&node, &a, id);
    let redeemed = node.tenant(&redeem);
    assert_eq!(redeemed.status, 200, "redeem: {}", redeemed.text());
    wait_for_state(&node, &a.public(), "provisioned");
    let operation_id = redeemed.json()["operation_id"]
        .as_str()
        .expect("operation")
        .to_owned();
    let body = json!({"node": node.did.to_string(), "operation_id": operation_id})
        .to_string()
        .into_bytes();
    let confirm_req = node.tenant_req(&a, "POST", CONFIRM, Some(&body));
    let confirmed = node.tenant(&confirm_req);
    assert_eq!(confirmed.status, 200, "confirm: {}", confirmed.text());
    suspend(&node, &a);

    for (name, req) in [("redeem", &redeem), ("confirm", &confirm_req)] {
        let resent = node.tenant(req);
        assert_eq!(resent.status, 403, "{name} resend: {}", resent.text());
        assert_eq!(resent.code(), "suspended", "{name} resend code");
    }
    node.clock.advance(120);
    for (name, req) in [("redeem", &redeem), ("confirm", &confirm_req)] {
        let stale = node.tenant(req);
        assert_eq!(stale.status, 403, "{name} stale resend: {}", stale.text());
        assert_eq!(stale.code(), "suspended", "{name} stale resend code");
    }
    let again = confirm(&node, &a, &operation_id);
    assert_eq!(
        again.code(),
        "suspended",
        "a fresh confirm: {}",
        again.text()
    );
    let fresh_invitation = invitation(&node, &a.public());
    let fresh_redeem = node.tenant(&redeem_req(&node, &a, fresh_invitation));
    assert_eq!(
        fresh_redeem.status,
        403,
        "a fresh redemption: {}",
        fresh_redeem.text()
    );
    assert_eq!(fresh_redeem.code(), "suspended", "a fresh redemption code");

    let read = node.tenant(&node.tenant_req(&a, "GET", OPERATION, None));
    assert_eq!(
        read.status,
        200,
        "operation is still readable: {}",
        read.text()
    );
    assert_eq!(read.json()["state"], "suspended", "its own membership");
}

/// E3a.7: `resume` returns a member to the state it had, `provisioned` or
/// `active`, audits it, and publishes the change.
#[test]
fn e3a_7_resume_returns_to_the_remembered_state() {
    let (_volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    provisioned(&node, &tenant_b());
    let (epoch, _) = gate_connect(&node);
    for (key, remembered) in [(tenant_a(), "active"), (tenant_b(), "provisioned")] {
        let did = key.public();
        suspend(&node, &key);
        let resumed = resume(&node, &key);
        assert_eq!(resumed, json!({"state": remembered}), "answer");
        assert_audited(&node, "member.resumed", &did, 1);
        let view = show(&node, &did);
        assert_eq!(view["state"], remembered, "read back");
        assert_eq!(view["suspension"], 1, "the number is kept");
        assert_eq!(view["suspended_at"], Value::Null, "no longer suspended");
        let directory = gate_ack(&node, &epoch, 0);
        assert_eq!(
            listed(&directory, &did).map(|m| m["state"].clone()),
            Some(json!(remembered)),
            "published"
        );
        let again = act(&node, &key, "resume");
        assert_eq!(
            again.status,
            409,
            "resume from {remembered}: {}",
            again.text()
        );
    }
}

/// E3a.10: a suspended member holds its slot; removing one frees it.
#[test]
fn e3a_10_a_suspended_member_holds_its_slot() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({"path": "membership.max_tenants", "value": 2})],
    );
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    suspend(&node, &tenant_b());
    let c = key(0x55);
    let id = invitation(&node, &c.public());
    let refused = node.tenant(&redeem_req(&node, &c, id));
    assert_eq!(
        refused.status,
        409,
        "suspension frees no slot: {}",
        refused.text()
    );
    assert_eq!(refused.code(), "capacity_exhausted", "code");
    let removed = remove(&node, &tenant_b(), Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    let admitted = node.tenant(&redeem_req(&node, &c, id));
    assert_eq!(
        admitted.status,
        200,
        "removal frees the slot: {}",
        admitted.text()
    );
    let list = node.admin_get(&admin(), "/api/v1/members").json();
    assert_eq!(list["used"], 2, "a and c hold the slots");
}

/// E3a.17: `remove` needs an archive for the current suspension or a
/// recorded waiver; it frees the slot, fixes `purge_not_before`, revokes
/// the key's unredeemed invitations, says other members' grants are
/// untouched, audits the waiver, and drops the key from the directory.
#[test]
fn e3a_17_remove_needs_an_archive_or_a_waiver() {
    let (volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    let a = tenant_a().public();
    let (epoch, _) = gate_connect(&node);
    let refused = remove(&node, &tenant_a(), Basis::RequireArchive);
    assert_eq!(refused.status, 409, "active: {}", refused.text());
    assert_eq!(refused.code(), "conflict", "not suspended");
    suspend(&node, &tenant_a());
    let pending = invitation(&node, &a);

    let audit = node.audit_len();
    let required = remove(&node, &tenant_a(), Basis::RequireArchive);
    assert_eq!(required.status, 409, "no archive: {}", required.text());
    assert_eq!(required.code(), "archive_required", "code");
    assert_eq!(node.audit_len(), audit, "nothing recorded");

    let removed = remove(&node, &tenant_a(), Basis::Waive);
    assert_eq!(removed.status, 200, "waived: {}", removed.text());
    let answer = removed.json();
    assert_eq!(answer["state"], "removed", "state");
    assert_eq!(answer["archive"], "waived", "waiver");
    assert_eq!(answer["did"], a.to_string(), "the key");
    assert_eq!(answer["other_members_grants"], "untouched", "grants");
    let not_before = answer["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");
    assert_eq!(
        not_before,
        node.now() + 30 * 86_400,
        "the default grace, fixed now"
    );
    assert_audited(&node, "member.removed", &a, 1);
    let detail = last_audit(&node).2;
    assert_eq!(
        detail.get("archive").map(String::as_str),
        Some("waived"),
        "waiver audited"
    );
    assert_eq!(
        detail.get("waived_by"),
        Some(&admin().public().to_string()),
        "by whom"
    );

    let invitations = node.admin_get(&admin(), "/api/v1/invitations").json();
    let entry = invitations["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|i| i["invitation"] == pending.to_string())
        .cloned()
        .expect("pending invitation");
    assert_eq!(entry["state"], "revoked", "unredeemed invitation revoked");
    assert_eq!(
        listed(&gate_ack(&node, &epoch, 0), &a),
        None,
        "not in the directory"
    );
    let view = show(&node, &a);
    assert_eq!(view["state"], "removed", "read back");
    assert_eq!(
        view["purge_not_before"].as_u64(),
        Some(not_before),
        "stored"
    );
    assert!(
        crate::e3a::pod_dir(&volume.pods, &a).is_dir(),
        "removal is not deletion"
    );
    for action in ["suspend", "resume", "archive"] {
        let after = act(&node, &tenant_a(), action);
        assert_eq!(
            after.status,
            409,
            "{action} after removal: {}",
            after.text()
        );
    }
}

/// E3a.19: repair refuses a suspended and a removed member with no call to
/// the pod server; the reconciler does not provision them.
#[test]
fn e3a_19_repair_refuses_suspended_and_removed_before_the_pod_call() {
    let (_volume, pod, node) = fresh();
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    suspend(&node, &tenant_a());
    suspend(&node, &tenant_b());
    let removed = remove(&node, &tenant_b(), Basis::Waive);
    assert_eq!(removed.status, 200, "remove: {}", removed.text());
    let calls = pod.provision_calls().len();
    for (key, state) in [(tenant_a(), "suspended"), (tenant_b(), "removed")] {
        let refused = act(&node, &key, "repair");
        assert_eq!(refused.status, 409, "repair {state}: {}", refused.text());
        assert_eq!(refused.code(), "conflict", "repair {state} code");
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(pod.provision_calls().len(), calls, "no pod call");
    assert_eq!(
        show(&node, &tenant_a().public())["state"],
        "suspended",
        "unchanged"
    );
}

/// Review R05: a repair whose operation ID is already bound to another
/// member is refused 409 before the pod server is called; a resend of the
/// original repair is answered from the store, also without a pod call.
#[test]
fn r05_repair_checks_the_operation_before_the_pod_call() {
    let (_volume, pod, node) = fresh();
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let id = crate::common::op("repair");
    let first = node.admin_post(
        &admin(),
        &member_path(&tenant_a().public(), Some("repair")),
        &action_body(&node, &id),
    );
    assert_eq!(first.status, 200, "repair A: {}", first.text());
    std::thread::sleep(Duration::from_millis(100));
    let calls = pod.provision_calls().len();
    let reused = node.admin_post(
        &admin(),
        &member_path(&tenant_b().public(), Some("repair")),
        &action_body(&node, &id),
    );
    assert_eq!(reused.status, 409, "reused for B: {}", reused.text());
    node.clock.advance(1);
    let resent = node.admin_post(
        &admin(),
        &member_path(&tenant_a().public(), Some("repair")),
        &action_body(&node, &id),
    );
    assert_eq!(resent.status, 200, "re-signed resend: {}", resent.text());
    assert_eq!(resent.text(), first.text(), "the stored answer");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        pod.provision_calls().len(),
        calls,
        "neither reached the pod server"
    );
}

/// E3a.25: every new route needs the administrator's signature; a resend
/// gets the stored response byte for byte; an operation ID reused with
/// another action, member or body is 409; the member read is never stored
/// and reports current enforcement.
#[test]
fn e3a_25_routes_need_the_administrator_and_bind_operation_ids() {
    let (_volume, _pod, node) = fresh();
    active(&node, &tenant_a());
    active(&node, &tenant_b());
    let a = tenant_a().public();
    let b = tenant_b().public();
    for action in ["suspend", "resume", "archive", "remove"] {
        let path = member_path(&a, Some(action));
        let body = action_body(&node, &op(action));
        let unsigned = node.admin(Req::post(&path, &body));
        assert_eq!(
            unsigned.status,
            401,
            "{action} unsigned: {}",
            unsigned.text()
        );
        let foreign = node.admin_post(&stranger(), &path, &body);
        assert_eq!(
            foreign.status,
            403,
            "{action} by a stranger: {}",
            foreign.text()
        );
    }
    let unsigned_read = node.admin(Req::get(&member_path(&a, None)));
    assert_eq!(unsigned_read.status, 401, "read unsigned");
    let foreign_read = node.admin_get(&stranger(), &member_path(&a, None));
    assert_eq!(foreign_read.status, 403, "read by a stranger");

    let id = op("suspend");
    let path = member_path(&a, Some("suspend"));
    let req = node.admin_post_req(&admin(), &path, &action_body(&node, &id));
    let first = node.admin(req.clone());
    assert_eq!(first.status, 200, "suspend: {}", first.text());
    let audit = node.audit_len();
    assert_eq!(node.admin(req).body, first.body, "an exact resend");
    let resigned = node.admin_post(&admin(), &path, &action_body(&node, &id));
    assert_eq!(resigned.body, first.body, "a re-signed resend");
    assert_eq!(node.audit_len(), audit, "resends record nothing");

    let other_action = node.admin_post(
        &admin(),
        &member_path(&a, Some("resume")),
        &action_body(&node, &id),
    );
    assert_eq!(
        other_action.status,
        409,
        "another action: {}",
        other_action.text()
    );
    let other_member = node.admin_post(
        &admin(),
        &member_path(&b, Some("suspend")),
        &action_body(&node, &id),
    );
    assert_eq!(
        other_member.status,
        409,
        "another member: {}",
        other_member.text()
    );
    let remove_id = op("remove");
    let remove_path = member_path(&a, Some("remove"));
    let waived = node.admin_post(
        &admin(),
        &remove_path,
        &remove_body(&node, &remove_id, Basis::Waive),
    );
    assert_eq!(waived.status, 200, "remove: {}", waived.text());
    let other_body = node.admin_post(
        &admin(),
        &remove_path,
        &remove_body(&node, &remove_id, Basis::RequireArchive),
    );
    assert_eq!(
        other_body.status,
        409,
        "another body: {}",
        other_body.text()
    );

    // The read is current, never stored: B's enforcement moves on.
    let (epoch, _) = gate_connect(&node);
    let b_suspended = suspend(&node, &tenant_b());
    let read = || node.admin_get(&admin(), &member_path(&b, None));
    let before = read();
    assert_eq!(before.json()["enforcement"], "enforcing", "before the poll");
    gate_ack(
        &node,
        &epoch,
        b_suspended["directory_rev"].as_u64().expect("rev"),
    );
    assert_eq!(read().json()["enforcement"], "enforced", "after the poll");
    assert_eq!(
        b_suspended["enforcement"], "enforcing",
        "the stored answer is what was true then"
    );
    let audit = node.audit_len();
    read();
    assert_eq!(node.audit_len(), audit, "reads record nothing");
    assert_eq!(
        last_audit(&node).1,
        Actor::Principal(admin().public()),
        "last record is the suspension"
    );
}
