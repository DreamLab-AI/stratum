//! E3b.12 (proxy half): the view is a lease from the sending of the poll;
//! a late answer renews nothing; sockets are bound before the poll that
//! reports their revision; lease directories follow the view; a restarted
//! proxy rebinds at the same path.

use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

use crate::support::{lease, lease_id, pod, request, with_state, Harness};
use stratum_work_wire::proxy::ViewLeaseState;

fn get(n: u8) -> Vec<u8> {
    request(
        "GET",
        &pod("inputs/a"),
        Some(&Harness::bearer(n)),
        &[],
        None,
    )
}

#[tokio::test]
async fn e3b_12_with_the_controller_stopped_requests_continue_until_the_lease_runs_out() {
    let h = Harness::new(vec![lease(1)]).await;
    // The first poll was sent at the clock's start reading.
    h.controller.stop();
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.clock.advance(299);
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        answer.status,
        201,
        "299 s after the sending: {}",
        answer.text()
    );
    h.clock.advance(1);
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        (answer.status, answer.code().as_deref()),
        (503, Some("lease_expired")),
        "300 s after the sending: {}",
        answer.text()
    );
    let result = request(
        "POST",
        "/_lease/v1/result",
        Some(&Harness::bearer(1)),
        &[],
        Some(br#"{"outcome":"created","resource":null,"sha256":null,"length":null}"#),
    );
    let answer = h.send(1, &result).await;
    assert_eq!(
        answer.code().as_deref(),
        Some("lease_expired"),
        "every job request: {}",
        answer.text()
    );
    assert_eq!(h.signer.calls().len(), 1, "only the first was signed");
}

#[tokio::test]
async fn e3b_12_the_lease_runs_from_the_sending_of_the_poll_not_the_answer() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    // The first answer arrives 40 s (by the clock) after its poll was sent.
    h.controller.advance_before_next(40);
    h.start_proxy().await;
    h.controller.stop();
    // 299 s after the sending, 259 s after the answer.
    h.clock.advance(259);
    assert_eq!(h.send(1, &get(1)).await.status, 201, "inside the lease");
    h.clock.advance(1);
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        answer.code().as_deref(),
        Some("lease_expired"),
        "300 s after the sending, though only 260 s after the answer: {}",
        answer.text()
    );
}

#[tokio::test]
async fn e3b_12_a_late_answer_is_discarded_and_renews_nothing() {
    let mut h = Harness::peers(vec![lease(1)]).await;
    h.timeouts.poll_deadline = Duration::from_millis(600);
    h.start_proxy().await;
    // Every answer now comes after the poll deadline. Revision 2 adds
    // lease 2.
    h.controller
        .delay_answers(Some(Duration::from_millis(1200)));
    let rev = h.controller.publish(vec![lease(1), lease(2)]);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!h.socket(2).exists(), "no late answer was applied");
    let boot = h.proxy().boot();
    let polls = h.controller.polls();
    assert!(
        polls.iter().filter(|p| p.query.proxy == boot).count() >= 3,
        "the proxy kept polling: {polls:?}"
    );
    assert!(
        polls
            .iter()
            .all(|p| p.query.applied.is_none_or(|a| a.rev < rev)),
        "no poll reported revision {rev}"
    );
    // Nor did they renew the view: 300 s after the first poll it has run
    // out, though answers kept arriving.
    h.clock.advance(300);
    let answer = h.send(1, &get(1)).await;
    assert_eq!(
        answer.code().as_deref(),
        Some("lease_expired"),
        "{}",
        answer.text()
    );
    // A timely answer is applied again.
    h.controller.delay_answers(None);
    h.wait_applied(rev).await;
    assert!(h.socket(2).exists(), "applied from a timely answer");
    assert_eq!(
        h.send(1, &get(1)).await.status,
        201,
        "and it renewed the lease"
    );
}

#[tokio::test]
async fn e3b_12_an_answer_late_by_the_clock_is_discarded_too() {
    let h = Harness::new(vec![lease(1)]).await;
    // The parked poll's answer comes 46 s (by the clock) after it was
    // sent: past the 45 s poll deadline.
    h.controller.advance_before_next(46);
    let rev = h.controller.publish(vec![lease(1), lease(2)]);
    // The proxy's next poll still reports the old revision, and the
    // second answer (sent at +46 s) is applied.
    h.controller
        .wait_poll("re-sent after the discard", |p| {
            p.query.applied.is_some_and(|a| a.rev == rev - 1) && p.sockets_present.len() == 1
        })
        .await;
    h.wait_applied(rev).await;
    // That view runs from +46 s: at +345 s it is still current.
    h.controller.stop();
    h.clock.advance(299);
    assert_eq!(
        h.send(2, &get(2)).await.status,
        201,
        "the timely answer's lease"
    );
}

#[tokio::test]
async fn e3b_12_a_socket_is_bound_before_the_poll_that_reports_its_revision() {
    let h = Harness::new(vec![lease(1)]).await;
    let first = h.wait_applied(1).await;
    assert_eq!(
        first.sockets_present,
        vec![lease_id(1)],
        "bound before the first report"
    );
    let boot = h.proxy().boot();
    assert!(
        h.controller.polls().iter().all(|p| p.query.proxy == boot),
        "every poll names the boot"
    );
    let rev = h.controller.publish(vec![lease(1), lease(2), lease(3)]);
    let report = h.wait_applied(rev).await;
    let mut present = report.sockets_present.clone();
    present.sort_by_key(stratum_work_wire::lease::LeaseId::to_hex);
    assert_eq!(
        present,
        vec![lease_id(1), lease_id(2), lease_id(3)],
        "all three before the report"
    );
    for n in 1..=3 {
        assert_eq!(h.send(n, &get(n)).await.status, 201, "lease {n} served");
    }
}

#[tokio::test]
async fn e3b_12_directories_follow_the_view_and_only_stale_ones_go_at_start() {
    let h0 = Harness::peers(vec![lease(1)]).await;
    let dir = h0.lease_dir();
    // Left by an earlier process: lease 1's directory (still listed), lease
    // 9's (not listed), and an unrelated file.
    std::fs::create_dir(dir.join(lease_id(1).to_hex())).expect("lease 1 dir");
    std::fs::create_dir(dir.join(lease_id(9).to_hex())).expect("lease 9 dir");
    std::fs::write(dir.join("keep.txt"), b"x").expect("other file");
    let inode = std::fs::metadata(dir.join(lease_id(1).to_hex()))
        .expect("meta")
        .ino();
    let mut h = h0;
    h.start_proxy().await;
    assert!(
        !dir.join(lease_id(9).to_hex()).exists(),
        "a stale lease directory is removed at start"
    );
    assert!(dir.join("keep.txt").exists(), "anything else is left");
    assert_eq!(
        std::fs::metadata(dir.join(lease_id(1).to_hex()))
            .expect("meta")
            .ino(),
        inode,
        "a listed lease keeps its directory"
    );
    assert_eq!(h.send(1, &get(1)).await.status, 201, "and is served");

    h.publish(vec![lease(2)]).await;
    assert!(
        !dir.join(lease_id(1).to_hex()).exists(),
        "a lease that left the view is removed"
    );
    assert!(
        dir.join(lease_id(2).to_hex()).join("pod.sock").exists(),
        "the new lease is bound"
    );
}

#[tokio::test]
async fn e3b_12_a_stopped_proxy_removes_only_the_directories_of_ended_leases() {
    let mut h = Harness::new(vec![lease(1), with_state(lease(2), ViewLeaseState::Ended)]).await;
    let running = h.lease_dir().join(lease_id(1).to_hex());
    let ended = h.lease_dir().join(lease_id(2).to_hex());
    assert!(running.exists() && ended.exists(), "both are bound");
    if let Some(proxy) = h.proxy.take() {
        proxy.shutdown().await;
    }
    assert!(running.exists(), "a running lease keeps its directory");
    assert!(!ended.exists(), "an ended lease's directory is removed");
}

#[tokio::test]
async fn e3b_12_a_restarted_proxy_rebinds_at_the_same_path_with_a_new_boot() {
    let mut h = Harness::new(vec![lease(1)]).await;
    let dir = h.lease_dir().join(lease_id(1).to_hex());
    let inode = std::fs::metadata(&dir).expect("meta").ino();
    let first_boot = h.proxy().boot();
    if let Some(proxy) = h.proxy.take() {
        proxy.shutdown().await;
    }
    assert!(dir.exists(), "a stopped proxy leaves its directories");
    h.start_proxy().await;
    let second_boot = h.proxy().boot();
    assert_ne!(first_boot, second_boot, "a new boot identifier");
    assert!(
        h.controller
            .polls()
            .iter()
            .any(|p| p.query.proxy == second_boot && p.query.applied.is_none()),
        "the new boot starts without an applied revision"
    );
    assert_eq!(
        std::fs::metadata(&dir).expect("meta").ino(),
        inode,
        "same directory"
    );
    assert_eq!(
        h.send(1, &get(1)).await.status,
        201,
        "served on the same path"
    );
}
