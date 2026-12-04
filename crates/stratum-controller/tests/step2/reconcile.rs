//! The reconciler with a stand-in pod (E2.6, E2.7).

use std::time::{Duration, Instant};

use serde_json::json;
use stratum_controller::ProvisionFault;
use stratum_store::action;

use crate::common::{
    admin, admit, bind, invitation, operation_body, redeem_req, tenant_a, tenant_b, wait_for_state,
    PodStandIn, Start, Volume, OPERATION, ORIGIN,
};

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn member_json(node: &crate::common::Node, did: &stratum_node_core::DidNostr) -> serde_json::Value {
    let listed = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(listed.status, 200, "members: {}", listed.text());
    listed.json()["members"]
        .as_array()
        .expect("array")
        .iter()
        .find(|m| m["did"] == did.to_string())
        .cloned()
        .unwrap_or_else(|| panic!("member {did} listed"))
}

/// E2.6: a pod that fails, then succeeds. The failure is shown to the
/// administrator and to the tenant; the retry provisions the member with
/// the lowercase key and the admin key from the control directory; the
/// last failure is cleared.
#[test]
fn e2_6_fails_then_succeeds() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| b.fail_next = 3);
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let a = tenant_a();
    admit(&node, &a);
    wait_until("three failed calls", || pod.provision_calls().len() >= 3);
    wait_until("the last error recorded", || {
        node.store()
            .member(a.public())
            .expect("read")
            .is_some_and(|m| m.last_error().is_some())
            || pod.provision_calls().len() > 3
    });
    wait_for_state(&node, &a.public(), "provisioned");
    let calls = pod.provision_calls();
    let key = std::fs::read_to_string(volume.control.join("admin-key")).expect("admin key");
    for call in &calls {
        assert_eq!(call.method, "POST", "method");
        assert_eq!(
            call.path,
            format!("/_admin/provision/{}", a.public().to_hex()),
            "lowercase key in the path"
        );
        assert_eq!(
            call.admin_key.as_deref(),
            Some(key.as_str()),
            "admin key header"
        );
    }
    assert!(
        calls.len() >= 4,
        "retried until it succeeded: {}",
        calls.len()
    );
    let shown = member_json(&node, &a.public());
    assert_eq!(shown["state"], "provisioned", "provisioned");
    assert!(shown["last_error"].is_null(), "failure cleared: {shown}");
}

/// E2.6: while the pod fails, the administrator and the tenant both see the
/// last failure; the member stays reserved.
#[test]
fn e2_6_failure_is_shown() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| b.fail_next = u32::MAX);
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let a = tenant_a();
    admit(&node, &a);
    wait_until("a recorded failure", || {
        node.store()
            .member(a.public())
            .expect("read")
            .is_some_and(|m| m.last_error().is_some())
    });
    let shown = member_json(&node, &a.public());
    assert_eq!(shown["state"], "reserved", "still reserved");
    assert_eq!(
        shown["last_error"], "pod server answered 500",
        "administrator sees it"
    );
    let own = node.tenant(&node.tenant_req(&a, "GET", OPERATION, None));
    assert_eq!(
        own.json()["last_error"],
        "pod server answered 500",
        "tenant sees it"
    );
}

/// E2.6: a pod that returns a different pod URL does not provision the
/// member.
#[test]
fn e2_6_wrong_pod_url_is_refused() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| b.wrong_url = true);
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let a = tenant_a();
    admit(&node, &a);
    wait_until("two calls", || pod.provision_calls().len() >= 2);
    let member = node
        .store()
        .member(a.public())
        .expect("read")
        .expect("member");
    assert_eq!(member.state().to_string(), "reserved", "not provisioned");
    assert_eq!(
        member.last_error(),
        Some("pod server returned an unexpected pod url"),
        "reason recorded"
    );
    assert_eq!(
        member.pod_url(),
        format!("{ORIGIN}/pods/{}/", a.public().to_hex()),
        "the promised URL is unchanged"
    );
}

/// E2.6: the administrator cancels a reserved member, which releases the
/// slot and leaves the invitation used; another invitee then redeems.
#[test]
fn e2_6_cancel_then_redeem_by_another() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| b.fail_next = u32::MAX);
    let node = Start::new(&volume, &pod).run();
    bind(
        &node,
        &volume,
        &[json!({"path": "membership.max_tenants", "value": 1})],
    );
    let a = tenant_a();
    let admitted = admit(&node, &a);
    let a_invitation = node
        .store()
        .member(a.public())
        .expect("read")
        .expect("a")
        .invitation();
    let b_invitation = invitation(&node, &tenant_b().public());
    let full = node.tenant(&redeem_req(&node, &tenant_b(), b_invitation));
    assert_eq!(
        (full.status, full.code()),
        (409, "capacity_exhausted".to_owned()),
        "full"
    );

    let cancel = format!("/api/v1/members/{}/cancel", a.public().to_hex());
    let audit = node.audit_len();
    let cancelled = node.admin_post(&admin(), &cancel, &operation_body(&node, "cancel"));
    assert_eq!(cancelled.status, 200, "cancel: {}", cancelled.text());
    assert_eq!(
        cancelled.json(),
        json!({"did": a.public().to_string(), "state": "cancelled"}),
        "body"
    );
    assert_eq!(node.audit_len(), audit + 1, "audited");
    let record = node
        .store()
        .audit_entries(audit, 1)
        .expect("entries")
        .pop()
        .expect("record");
    assert_eq!(record.record().action(), action::MEMBER_CANCELLED, "action");
    assert_eq!(
        record
            .record()
            .detail()
            .get("provisioning_operation")
            .map(String::as_str),
        admitted["operation_id"].as_str(),
        "the cancelled operation"
    );
    let again = node.admin_post(&admin(), &cancel, &operation_body(&node, "cancel"));
    assert_eq!(
        again.status,
        409,
        "only a reserved member: {}",
        again.text()
    );
    let store = node.store();
    assert_eq!(
        store
            .invitation(a_invitation)
            .expect("read")
            .expect("present")
            .state(stratum_node_core::UnixTime::from_secs(node.now()))
            .as_str(),
        "redeemed",
        "the invitation stays used"
    );
    node.clock.advance(1);
    let b = node.tenant(&redeem_req(&node, &tenant_b(), b_invitation));
    assert_eq!(
        b.status,
        200,
        "another invitee takes the slot: {}",
        b.text()
    );
    let listed = node.admin_get(&admin(), "/api/v1/members").json();
    assert_eq!(listed["capacity"], 1, "capacity");
    assert_eq!(listed["used"], 1, "used");
}

/// E2.7: killed after the pod server created the pod and before the store
/// recorded it, the controller reaches `provisioned` once after restart,
/// with one audit record for the transition.
#[test]
fn e2_7_kill_between_pod_call_and_store_write() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let a = tenant_a();
    {
        let node = Start::new(&volume, &pod)
            .tune(|options| options.with_provision_fault(ProvisionFault::AfterPodCall))
            .run();
        bind(&node, &volume, &[]);
        admit(&node, &a);
        wait_until("the pod call", || !pod.provision_calls().is_empty());
        std::thread::sleep(Duration::from_millis(200));
        let member = node
            .store()
            .member(a.public())
            .expect("read")
            .expect("member");
        assert_eq!(
            member.state().to_string(),
            "reserved",
            "the store did not record it"
        );
        assert!(
            volume.pods.join("pods").join(a.public().to_hex()).is_dir(),
            "the pod server created the pod"
        );
        node.stop();
    }
    let node = Start::new(&volume, &pod).run();
    wait_for_state(&node, &a.public(), "provisioned");
    assert_eq!(
        pod.provision_calls().len(),
        2,
        "called once more after restart"
    );
    let store = node.store();
    let entries = store.audit_entries(0, 10_000).expect("entries");
    let transitions = entries
        .iter()
        .filter(|e| e.record().action() == action::MEMBER_PROVISIONED)
        .count();
    assert_eq!(transitions, 1, "one audit record for the transition");
}

/// Provisioning calls the stand-in received for `did`.
fn calls_for(pod: &PodStandIn, did: &stratum_node_core::DidNostr) -> usize {
    let path = format!("/_admin/provision/{}", did.to_hex());
    pod.provision_calls()
        .iter()
        .filter(|call| call.path == path)
        .count()
}

/// K12: a repair queued behind a cancel on the writer lock re-reads the
/// member under the lock, refuses the now-cancelled member with 409 and
/// makes no pod call for it.
#[test]
fn k12_repair_queued_behind_a_cancel_makes_no_pod_call() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| {
        b.fail_next = u32::MAX;
        b.delay = Duration::from_millis(1500);
    });
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let a = tenant_a().public();
    admit(&node, &tenant_a());
    // The reconciler's call is in flight and holds the writer lock.
    wait_until("the reconciler's pod call", || calls_for(&pod, &a) > 0);
    let before = calls_for(&pod, &a);

    let cancel_path = format!("/api/v1/members/{}/cancel", a.to_hex());
    let cancel_req = node.admin_post_req(&admin(), &cancel_path, &operation_body(&node, "cancel"));
    let repair_path = format!("/api/v1/members/{}/repair", a.to_hex());
    let repair_req = node.admin_post_req(&admin(), &repair_path, &operation_body(&node, "repair"));
    let addr = node.addr;
    let cancel = std::thread::spawn(move || {
        crate::common::send_tcp(addr, &cancel_req.host(&addr.to_string()))
    });
    std::thread::sleep(Duration::from_millis(300));
    let repair = std::thread::spawn(move || {
        crate::common::send_tcp(addr, &repair_req.host(&addr.to_string()))
    });
    let cancel = cancel.join().expect("cancel");
    assert_eq!(cancel.status, 200, "cancel: {}", cancel.text());
    let repair = repair.join().expect("repair");
    assert_eq!(
        repair.status,
        409,
        "the cancelled member is refused: {}",
        repair.text()
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        calls_for(&pod, &a),
        before,
        "no pod call for the cancelled key"
    );
}

/// K12: the reconciler re-reads each member under the writer lock. With
/// two members listed as reserved, cancelling the second while the first
/// is being provisioned leaves the second without a pod call.
#[test]
fn k12_reconciler_skips_a_member_cancelled_while_it_waited() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    pod.set(|b| b.fail_next = u32::MAX);
    let (a, b) = (tenant_a().public(), tenant_b().public());
    {
        let node = Start::new(&volume, &pod).run();
        bind(&node, &volume, &[]);
        admit(&node, &tenant_a());
        admit(&node, &tenant_b());
        node.stop();
    }
    pod.set(|b| {
        b.fail_next = 0;
        b.delay = Duration::from_millis(1500);
    });
    let (a_before, b_before) = (calls_for(&pod, &a), calls_for(&pod, &b));
    let node = Start::new(&volume, &pod).run();
    // The first pass lists both; whichever it calls first holds the lock.
    wait_until("the first pod call", || {
        calls_for(&pod, &a) > a_before || calls_for(&pod, &b) > b_before
    });
    let (first, second, second_before) = if calls_for(&pod, &a) > a_before {
        (a, b, b_before)
    } else {
        (b, a, a_before)
    };
    let cancel = format!("/api/v1/members/{}/cancel", second.to_hex());
    let cancelled = node.admin_post(&admin(), &cancel, &operation_body(&node, "cancel"));
    assert_eq!(cancelled.status, 200, "cancel: {}", cancelled.text());
    wait_for_state(&node, &first, "provisioned");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        calls_for(&pod, &second),
        second_before,
        "no pod call for the member cancelled while the reconciler waited"
    );
    assert!(
        !volume.pods.join("pods").join(second.to_hex()).exists(),
        "no pod created for the cancelled key"
    );
}
