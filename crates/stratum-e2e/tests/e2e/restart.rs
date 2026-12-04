//! Scenario 5: the controller stopped and restarted under tenant traffic
//! (E2.14).

use std::time::Duration;

use crate::support::{eventually, http, Stack, AUTHORITY};

/// With `stratumd` stopped, an existing tenant's reads and writes go on and
/// admission routes answer 503; started again (a new epoch), a newly
/// invited tenant joins and is admitted by the same gate process.
#[test]
fn controller_restart_does_not_interrupt_pod_traffic() {
    let mut stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.put(&a, "before.txt", b"written before the stop").ok();
    let gate_pid = stack.gate_pid();
    let gate_boot = stack.gate_boot.clone();

    let reconnections = stack.gate_reconnections();
    stack.stop_controller();
    let notice = http::exchange(
        stack.gate(),
        &http::request("GET", "/api/v1/admission/notice", AUTHORITY, &[], None),
    );
    assert_eq!(
        notice.status,
        503,
        "admission without a controller: {}",
        notice.text()
    );
    assert_eq!(notice.code().as_deref(), Some("gate_unavailable"));
    assert_eq!(
        stack
            .get(&a, "before.txt")
            .expect("A reads with the controller stopped"),
        b"written before the stop"
    );
    stack.put(&a, "during.txt", b"written while stopped").ok();
    assert_eq!(
        stack.get(&a, "during.txt").expect("A reads its new write"),
        b"written while stopped"
    );
    stack.tenant(&a, &["pod", "rm", "during.txt", "--yes"]).ok();

    stack.start_controller();
    // The gate's directory client retries with backoff (up to 5 s), so the
    // test waits for it to reconnect before C's probe needs the new
    // directory; see the report on a join racing that window.
    eventually("the gate to reconnect", Duration::from_secs(30), || {
        (stack.gate_reconnections() > reconnections).then_some(())
    });
    // A newly invited tenant is admitted: the gate replaced its directory
    // with the new epoch's (whose revision restarts lower) without a
    // restart of its own.
    let c = stack.new_tenant("c");
    let invitation = stack.invite(&c);
    let run = stack.join(&c, &invitation, &[]).ok();
    assert_eq!(run.json()["state"], "active", "{run}");
    stack.put(&c, "hello.txt", b"C was admitted").ok();
    assert_eq!(
        stack.get(&c, "hello.txt").expect("C reads"),
        b"C was admitted"
    );
    assert_eq!(
        stack.get(&a, "before.txt").expect("A still reads"),
        b"written before the stop"
    );
    assert_eq!(stack.gate_pid(), gate_pid, "the same gate process");
    assert_eq!(stack.gate_boot, gate_boot, "the gate was not restarted");
    assert!(
        stack.gate_log().lines().count() > 10,
        "the gate logged the traffic"
    );
}
