//! The scheduler worker and calendar schedules (SJ12 to SJ24), and a
//! backup and restore (SJ30). The node's `ManualClock` is the only clock
//! the scheduler reads: a test moves it to a five-minute mark and waits for
//! the worker's next pass.

use std::time::Duration;

use serde_json::json;
use stratum_controller::restore_with_pods;
use stratum_node_core::{MissedPolicy, Sha256Digest, UnixTime};
use stratum_store::{LeaseState, Store};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{Outcome, ResultReport};

use crate::common::{
    active, admin, bind, listing, op, pq_identity, tenant_a, tenant_b, write_0600, GateMode,
    GateSim, Node, PodStandIn, Start, Volume, T0,
};
use crate::helpers::{
    application_action, apply_config, approved, audit, calendar_installation, creates,
    current_leases, installation_path, jobs, mark, mark0, member_action, plain_installation,
    restart, run, schedule_action, tenant_post, until_started, wait_for, work_node, ACT, FIVE,
    QUARTER, QUIET,
};

/// The jobs of `id`, read from the store (the owner's routes are refused
/// while the owner is suspended).
fn stored_jobs(node: &Node, id: &str) -> Vec<stratum_store::Job> {
    let mut jobs = node.store().jobs_of(id).expect("jobs");
    jobs.reverse();
    jobs
}

fn cursor(node: &Node, id: &str) -> Option<u64> {
    node.store()
        .installation(id)
        .expect("read")
        .expect("row")
        .schedule_cursor()
        .map(UnixTime::as_secs)
}

/// The `schedule.missed` records of installation `id`.
fn missed(node: &Node, id: &str) -> Vec<std::collections::BTreeMap<String, String>> {
    audit(node, "schedule.missed")
        .into_iter()
        .filter(|detail| detail["target"] == id)
        .collect()
}

fn secs(value: u64) -> String {
    value.to_string()
}

/// SJ12: when an occurrence passes, one job is made with period equal to
/// the occurrence in minutes since the epoch and `scheduled_for` set; its
/// container's `STRATUM_PERIOD_END` is the occurrence and
/// `STRATUM_PERIOD_START` the one before.
///
/// SJ13: the occurrence never yields a second job: on later passes, across
/// a restart, or with the clock set back past it.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one occurrence followed from the job to the container and across a restart"
)]
fn sj12_sj13_an_occurrence_makes_one_job_whose_container_gets_its_bounds_and_never_a_second() {
    let work = work_node();
    let a = tenant_a();
    let m0 = mark0(&work.node);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(&work.node, &a, &application, FIVE, None);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");

    std::thread::sleep(QUIET);
    assert!(
        jobs(&work.node, &a, &id).is_empty(),
        "no job before an occurrence"
    );

    work.node.clock.set(mark(m0, 1));
    wait_for("the occurrence's job", ACT, || {
        jobs(&work.node, &a, &id).len() == 1
    });
    let job = jobs(&work.node, &a, &id)[0].clone();
    assert_eq!(
        job["period"],
        mark(m0, 1) / 60,
        "period: minutes since the epoch"
    );
    assert_eq!(
        job["scheduled_for"],
        mark(m0, 1),
        "scheduled_for: the occurrence"
    );
    let created = audit(&work.node, "job.created");
    assert_eq!(created.len(), 1, "one job.created");
    assert_eq!(
        created[0]["scheduled_for"],
        secs(mark(m0, 1)),
        "audited occurrence"
    );

    // The whole launch: the container is told the period and its bounds.
    let job_id = job["job"].as_str().expect("job id").to_owned();
    let lease = until_started(&work.node, &mut proxy, &job_id);
    let recorded = creates(&work.runner);
    assert_eq!(recorded.len(), 1, "one create");
    assert_eq!(recorded[0].period, mark(m0, 1) / 60, "STRATUM_PERIOD");
    assert_eq!(
        recorded[0].period_end,
        Some(UnixTime::from_secs(mark(m0, 1))),
        "STRATUM_PERIOD_END is the occurrence"
    );
    assert_eq!(
        recorded[0].period_start,
        Some(UnixTime::from_secs(mark(m0, 0))),
        "STRATUM_PERIOD_START is the occurrence before"
    );
    for name in [
        "STRATUM_PERIOD",
        "STRATUM_PERIOD_START",
        "STRATUM_PERIOD_END",
    ] {
        assert!(
            recorded[0].env_names.iter().any(|n| n == name),
            "the container's environment names {name}"
        );
    }

    // SJ13: later passes make nothing more.
    work.node.clock.advance(30);
    std::thread::sleep(QUIET);
    assert_eq!(
        jobs(&work.node, &a, &id).len(),
        1,
        "no second job on later passes"
    );

    // The job ends; the clock is set back before the occurrence, then
    // forward over it again.
    let lease_id: LeaseId = lease.id().parse().expect("lease id");
    proxy
        .report(&ResultReport {
            length: Some(12),
            lease: lease_id,
            outcome: Outcome::Created,
            resource: Some(format!("/pods/{}/reports/x.json", a.public().to_hex())),
            sha256: Some(Sha256Digest::of(b"listing body")),
        })
        .expect("the result is recorded");
    wait_for("the job succeeded", ACT, || {
        jobs(&work.node, &a, &id)[0]["state"] == "succeeded"
    });
    work.node.clock.set(mark(m0, 1) - 60);
    std::thread::sleep(QUIET);
    work.node.clock.set(mark(m0, 1) + 40);
    std::thread::sleep(QUIET);
    assert_eq!(
        jobs(&work.node, &a, &id).len(),
        1,
        "the clock set back and forward over the occurrence makes no second job"
    );

    // Across a restart: the cursor is in the store.
    let work = restart(work, mark(m0, 1) + 50);
    std::thread::sleep(QUIET);
    assert_eq!(jobs(&work.node, &a, &id).len(), 1, "nor does a restart");
    assert_eq!(
        cursor(&work.node, &id),
        Some(mark(m0, 1)),
        "the cursor is the occurrence"
    );
    assert_eq!(
        audit(&work.node, "job.created").len(),
        1,
        "one job.created in all"
    );
    assert!(missed(&work.node, &id).is_empty(), "and nothing was missed");

    // The next occurrence still runs.
    work.node.clock.set(mark(m0, 2));
    wait_for("the next occurrence's job", ACT, || {
        jobs(&work.node, &a, &id).len() == 2
    });
    assert_eq!(
        jobs(&work.node, &a, &id)[1]["scheduled_for"],
        mark(m0, 2),
        "the next occurrence"
    );
}

/// SJ14: with several occurrences passed while the controller was down and
/// `run_latest`, exactly one job is made, for the latest, and one
/// `schedule.missed` record carries the first, the last, the count and the
/// reason `downtime`; no row exists for a passed-over occurrence.
///
/// SJ15: with `skip`, a latest occurrence more than 300 s old makes no
/// job; the cursor still moves and the record is written.
#[test]
fn sj14_sj15_after_downtime_run_latest_runs_the_latest_once_and_skip_runs_nothing_stale() {
    let work = work_node();
    let a = tenant_a();
    let m0 = mark0(&work.node);
    let application = approved(&work, 0xa1, None);
    let latest = calendar_installation(&work.node, &a, &application, FIVE, None);
    let skip = calendar_installation(&work.node, &a, &application, QUARTER, Some("skip"));
    // Nothing is claimed: the runner answers for another node.
    work.runner.set_node(tenant_b().public());

    // The controller is down from before the first mark until 10 s after
    // the fourth. The quarter-hour schedule had one occurrence, at the
    // third mark, now 310 s old.
    let now = mark(m0, 4) + 10;
    let work = restart(work, now);
    wait_for("the catch-up job", ACT, || {
        jobs(&work.node, &a, &latest).len() == 1
    });
    std::thread::sleep(QUIET);

    let made = jobs(&work.node, &a, &latest);
    assert_eq!(
        made.len(),
        1,
        "exactly one job, no row per missed occurrence"
    );
    assert_eq!(
        made[0]["scheduled_for"],
        mark(m0, 4),
        "for the latest occurrence"
    );
    assert_eq!(made[0]["state"], "pending", "to run");
    let record = missed(&work.node, &latest);
    assert_eq!(record.len(), 1, "one schedule.missed record");
    assert_eq!(record[0]["first"], secs(mark(m0, 1)), "first");
    assert_eq!(record[0]["last"], secs(mark(m0, 3)), "last");
    assert_eq!(record[0]["count"], "3", "count");
    assert_eq!(record[0]["reason"], "downtime", "reason");
    assert_eq!(record[0]["policy"], "run_latest", "policy");
    assert!(
        audit(&work.node, "job.skipped").is_empty(),
        "no skipped job stands for a missed occurrence"
    );

    // SJ15.
    assert!(
        jobs(&work.node, &a, &skip).is_empty(),
        "skip: nothing stale runs"
    );
    assert_eq!(
        cursor(&work.node, &skip),
        Some(mark(m0, 3)),
        "the cursor still moved"
    );
    let record = missed(&work.node, &skip);
    assert_eq!(record.len(), 1, "and the record is written");
    assert_eq!(
        (record[0]["first"].as_str(), record[0]["last"].as_str()),
        (secs(mark(m0, 3)).as_str(), secs(mark(m0, 3)).as_str()),
        "the one stale occurrence"
    );
    assert_eq!(record[0]["count"], "1", "count");
    assert_eq!(record[0]["reason"], "downtime", "reason");
    assert_eq!(record[0]["policy"], "skip", "policy");
}

/// SJ16: with `skip`, a job not claimed within 300 s of `scheduled_for`
/// becomes `skipped` with outcome `late`, with no lease and no container.
#[test]
fn sj16_a_skip_job_not_claimed_within_300_s_is_skipped_late_with_no_lease_and_no_container() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, QUARTER, Some("skip"));
    // The node cannot start anything: its runner answers for another node.
    work.runner.set_node(tenant_b().public());

    node.clock.set(mark(m0, 3));
    wait_for("the job", ACT, || jobs(node, &a, &id).len() == 1);
    let job = jobs(node, &a, &id)[0]["job"]
        .as_str()
        .expect("id")
        .to_owned();

    node.clock.set(mark(m0, 3) + 300);
    std::thread::sleep(QUIET);
    assert_eq!(
        jobs(node, &a, &id)[0]["state"],
        "pending",
        "300 s is still in time"
    );

    node.clock.set(mark(m0, 3) + 301);
    wait_for("the job skipped", ACT, || {
        jobs(node, &a, &id)[0]["state"] == "skipped"
    });
    let shown = jobs(node, &a, &id)[0].clone();
    assert_eq!(shown["outcome"], "late", "outcome late: {shown}");
    assert_eq!(shown["attempts"], 0, "never attempted");
    assert!(
        node.store().leases_of_job(&job).expect("leases").is_empty(),
        "no lease"
    );
    assert!(creates(&work.runner).is_empty(), "no container");
    let skipped = audit(node, "job.skipped");
    assert_eq!(skipped.len(), 1, "one job.skipped");
    assert_eq!(skipped[0]["outcome"], "late", "it names the outcome");
    assert_eq!(skipped[0]["target"], job, "and the job");

    // With a runner again, the late job is still never started.
    work.runner.set_node(node.did);
    std::thread::sleep(QUIET);
    assert!(current_leases(node).is_empty(), "nothing is claimed for it");
    assert!(creates(&work.runner).is_empty(), "still no container");
}

/// SJ17: while a job of an installation is `pending` or `running`, no
/// further job of it is made and the cursor does not move; when it ends
/// the missed-run rule applies with the reason `overlap`.
#[test]
fn sj17_occurrences_behind_a_job_in_progress_make_no_job_and_are_then_recorded_as_overlap() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, FIVE, None);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    // The first job waits: the runner answers for another node.
    work.runner.set_node(tenant_b().public());

    node.clock.set(mark(m0, 1));
    wait_for("the first job", ACT, || jobs(node, &a, &id).len() == 1);
    let first = jobs(node, &a, &id)[0]["job"]
        .as_str()
        .expect("id")
        .to_owned();

    // Two more occurrences pass while it is pending.
    for k in [2, 3] {
        node.clock.set(mark(m0, k));
        std::thread::sleep(QUIET);
        assert_eq!(jobs(node, &a, &id).len(), 1, "mark {k}: no further job");
        assert_eq!(
            cursor(node, &id),
            Some(mark(m0, 1)),
            "mark {k}: the cursor does not move"
        );
    }
    assert!(
        missed(node, &id).is_empty(),
        "nothing recorded while it waits"
    );

    // The runner is back: the job is claimed, started (it is `running`
    // now), and still nothing further is made.
    node.clock.set(mark(m0, 3) + 60);
    work.runner.set_node(node.did);
    let lease = until_started(node, &mut proxy, &first);
    std::thread::sleep(QUIET);
    assert_eq!(jobs(node, &a, &id).len(), 1, "no further job while it runs");
    assert_eq!(
        cursor(node, &id),
        Some(mark(m0, 1)),
        "the cursor still held"
    );

    // It ends: the latest occurrence runs and the one before it is recorded.
    proxy
        .report(&ResultReport {
            length: Some(12),
            lease: lease.id().parse().expect("lease id"),
            outcome: Outcome::Created,
            resource: Some(format!("/pods/{}/reports/x.json", a.public().to_hex())),
            sha256: Some(Sha256Digest::of(b"listing body")),
        })
        .expect("the result is recorded");
    wait_for("the next job", ACT, || jobs(node, &a, &id).len() == 2);
    let next = jobs(node, &a, &id)[1].clone();
    assert_eq!(next["scheduled_for"], mark(m0, 3), "the latest occurrence");
    let record = missed(node, &id);
    assert_eq!(record.len(), 1, "one record");
    assert_eq!(record[0]["reason"], "overlap", "reason");
    assert_eq!(record[0]["first"], secs(mark(m0, 2)), "first");
    assert_eq!(record[0]["last"], secs(mark(m0, 2)), "last");
    assert_eq!(record[0]["count"], "1", "count");
    assert_eq!(
        cursor(node, &id),
        Some(mark(m0, 3)),
        "the cursor moved to the latest"
    );
}

/// SJ18: an installation never has two current leases, whatever made the
/// jobs. SJ19: a member holds at most `runner.max_concurrent_jobs_per_tenant`
/// current leases (default 2). SJ20: with one slot free and eligible jobs
/// of two members, the member with fewer current leases is claimed first,
/// whichever job is older. SJ28: both limits take effect without a restart.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one node walked through each limit in turn"
)]
fn sj18_sj19_sj20_claims_are_one_per_installation_capped_per_member_and_fewest_leases_first() {
    let work = work_node();
    let node = &work.node;
    let (a, b) = (tenant_a(), tenant_b());
    active(node, &b);
    let application = approved(&work, 0xa1, None);
    let a1 = plain_installation(node, &a, &application, 0);
    let a2 = plain_installation(node, &a, &application, 0);
    let a3 = plain_installation(node, &a, &application, 0);
    let b1 = plain_installation(node, &b, &application, 0);
    // The jobs are made while nothing can be claimed.
    work.runner.set_node(b.public());
    let job = |key, id: &str, period: u64| {
        let r = run(node, key, id, &json!({"period": period}));
        assert_eq!(r.status, 200, "run: {}", r.text());
        node.clock.advance(1);
        r.json()["job"].as_str().expect("job").to_owned()
    };
    // Member A's three jobs are all older than member B's one. A second
    // `run` on the first installation is refused while its first job
    // waits (SJ41): nothing queues behind a job in progress.
    let a1_first = job(&a, &a1, 1);
    let before = node.audit_len();
    let refused = run(node, &a, &a1, &json!({"period": 2}));
    assert_eq!(refused.status, 409, "a second run: {}", refused.text());
    assert_eq!(refused.code(), "conflict", "code");
    assert_eq!(node.audit_len(), before, "nothing written");
    let a2_job = job(&a, &a2, 1);
    let a3_job = job(&a, &a3, 1);
    let b1_job = job(&b, &b1, 1);
    let holder = |job: &str| {
        node.store()
            .leases_of_job(job)
            .expect("leases")
            .iter()
            .any(|l| l.state().is_current())
    };
    let held = || -> Vec<&str> {
        [
            ("a1 first", &a1_first),
            ("a2", &a2_job),
            ("a3", &a3_job),
            ("b1", &b1_job),
        ]
        .into_iter()
        .filter(|(_, job)| holder(job))
        .map(|(name, _)| name)
        .collect()
    };
    let slots = |n: u64| {
        apply_config(
            node,
            &json!([{"path": "runner.max_concurrent_jobs", "value": n}]),
        );
    };
    let per_member = |n: u64| {
        apply_config(
            node,
            &json!([{"path": "runner.max_concurrent_jobs_per_tenant", "value": n}]),
        );
    };

    // One slot: the oldest job of all.
    slots(1);
    work.runner.set_node(node.did);
    wait_for("the first claim", ACT, || !current_leases(node).is_empty());
    std::thread::sleep(QUIET);
    assert_eq!(held(), ["a1 first"], "one slot: the oldest job");

    // SJ20. A second slot: A holds one lease and B none, so B's job is
    // claimed although every waiting job of A is older.
    slots(2);
    wait_for("the second claim", ACT, || current_leases(node).len() == 2);
    std::thread::sleep(QUIET);
    assert_eq!(
        held(),
        ["a1 first", "b1"],
        "the member with fewer current leases is claimed for first"
    );

    // SJ19. Room for all: A takes a second lease and no third.
    slots(8);
    wait_for("the third claim", ACT, || current_leases(node).len() == 3);
    std::thread::sleep(QUIET);
    assert_eq!(
        held(),
        ["a1 first", "a2", "b1"],
        "a member holds at most two current leases by default"
    );
    assert_eq!(
        node.store()
            .current_lease_count_of(a.public())
            .expect("count"),
        2,
        "two of member A"
    );

    // SJ28. The per-member limit is raised with no restart: A's third
    // installation is claimed.
    per_member(8);
    wait_for("the fourth claim", ACT, || current_leases(node).len() == 4);
    std::thread::sleep(QUIET);

    // SJ18. With room on the node and for the member, each installation
    // holds one current lease.
    assert_eq!(
        held(),
        ["a1 first", "a2", "a3", "b1"],
        "never two current leases of one installation"
    );
    let mut by_installation: Vec<String> = current_leases(node)
        .iter()
        .map(|l| l.installation_id().to_owned())
        .collect();
    by_installation.sort();
    by_installation.dedup();
    assert_eq!(by_installation.len(), 4, "four leases, four installations");
    assert!(
        current_leases(node)
            .iter()
            .all(|l| l.state() == LeaseState::Claimed),
        "no proxy holds them, so none has started"
    );
}

/// SJ21: while the owner is suspended no occurrence is considered; after
/// resume the missed-run rule applies once with the reason `suspended`.
#[test]
fn sj21_a_suspended_owners_schedule_is_caught_up_once_after_resume() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let latest = calendar_installation(node, &a, &application, FIVE, None);
    let skip = calendar_installation(node, &a, &application, QUARTER, Some("skip"));
    work.runner.set_node(tenant_b().public());

    let r = member_action(node, &a, "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    // Four five-minute occurrences and one quarter-hour occurrence pass;
    // the quarter-hour one is 310 s old when the member is resumed.
    node.clock.set(mark(m0, 4) + 10);
    std::thread::sleep(QUIET);
    assert!(
        stored_jobs(node, &latest).is_empty(),
        "no job while suspended"
    );
    assert!(stored_jobs(node, &skip).is_empty(), "nor for the other");
    assert!(
        audit(node, "schedule.missed").is_empty(),
        "and nothing recorded yet"
    );
    assert_eq!(
        cursor(node, &latest),
        Some(m0 + 100),
        "the cursor waits at consent"
    );

    let r = member_action(node, &a, "resume");
    assert_eq!(r.status, 200, "resume: {}", r.text());
    wait_for("the catch-up job", ACT, || {
        stored_jobs(node, &latest).len() == 1
    });
    std::thread::sleep(QUIET);
    let made = jobs(node, &a, &latest);
    assert_eq!(made.len(), 1, "one catch-up job");
    assert_eq!(
        made[0]["scheduled_for"],
        mark(m0, 4),
        "for the latest occurrence"
    );
    let record = missed(node, &latest);
    assert_eq!(record.len(), 1, "one record, once");
    assert_eq!(record[0]["reason"], "suspended", "reason");
    assert_eq!(record[0]["first"], secs(mark(m0, 1)), "first");
    assert_eq!(record[0]["last"], secs(mark(m0, 3)), "last");
    assert_eq!(record[0]["count"], "3", "count");

    assert!(
        jobs(node, &a, &skip).is_empty(),
        "skip: the stale occurrence does not run"
    );
    let record = missed(node, &skip);
    assert_eq!(record.len(), 1, "one record, once");
    assert_eq!(record[0]["reason"], "suspended", "reason");
    assert_eq!(record[0]["count"], "1", "the one occurrence");
    assert_eq!(
        cursor(node, &skip),
        Some(mark(m0, 3)),
        "its cursor moved past it"
    );
}

/// SJ22: while the installation's key is disabled no calendar job is made
/// (reason `key_disabled`); the owner's `resume` after a restore sets the
/// cursor to that moment and nothing earlier runs.
#[test]
fn sj22_a_key_disabled_by_a_restore_makes_no_job_and_resume_starts_the_schedule_from_now() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, FIVE, None);
    work.runner.set_node(tenant_b().public());

    // Stand in for the restore's step that marks every key `restore`.
    node.store()
        .mark_all_app_keys_restored_with_operation(UnixTime::from_secs(node.now()), "restore-test")
        .expect("mark restored");
    node.clock.set(mark(m0, 3) + 10);
    std::thread::sleep(QUIET);
    assert!(
        jobs(node, &a, &id).is_empty(),
        "no calendar job while the key is disabled"
    );
    assert_eq!(cursor(node, &id), Some(m0 + 100), "the cursor waits");
    assert!(missed(node, &id).is_empty(), "nothing recorded yet");

    let r = tenant_post(
        node,
        &a,
        &installation_path(&id, "resume"),
        &json!({"operation_id": op("resume")}),
    );
    assert_eq!(r.status, 200, "resume: {}", r.text());
    assert_eq!(
        cursor(node, &id),
        Some(node.now()),
        "the cursor is the moment of the resume"
    );
    let record = missed(node, &id);
    assert_eq!(record.len(), 1, "one record");
    assert_eq!(record[0]["reason"], "key_disabled", "reason");
    assert_eq!(record[0]["first"], secs(mark(m0, 1)), "first");
    assert_eq!(record[0]["last"], secs(mark(m0, 3)), "last");
    assert_eq!(record[0]["count"], "3", "count");
    std::thread::sleep(QUIET);
    assert!(
        jobs(node, &a, &id).is_empty(),
        "nothing earlier runs, although the policy is run_latest"
    );

    node.clock.set(mark(m0, 4));
    wait_for("the next occurrence's job", ACT, || {
        jobs(node, &a, &id).len() == 1
    });
    assert_eq!(
        jobs(node, &a, &id)[0]["scheduled_for"],
        mark(m0, 4),
        "the next occurrence"
    );
    assert_eq!(missed(node, &id).len(), 1, "and no further record");
}

/// SJ23: a withdrawn or removed installation, and one whose application is
/// disabled, has no further occurrence; one whose application is merely
/// withdrawn continues.
#[test]
fn sj23_ended_installations_stop_and_a_withdrawn_applications_installation_continues() {
    let work = work_node();
    let node = &work.node;
    let (a, b) = (tenant_a(), tenant_b());
    active(node, &b);
    let m0 = mark0(node);
    let kept_app = approved(&work, 0xa1, None);
    let disabled_app = approved(&work, 0xa2, None);
    let withdrawn_app = approved(&work, 0xa3, None);
    let withdrawn = calendar_installation(node, &a, &kept_app, FIVE, None);
    let disabled = calendar_installation(node, &a, &disabled_app, FIVE, None);
    let continues = calendar_installation(node, &a, &withdrawn_app, FIVE, None);
    let removed = calendar_installation(node, &b, &kept_app, FIVE, None);
    work.runner.set_node(b.public());

    let r = tenant_post(
        node,
        &a,
        &installation_path(&withdrawn, "withdraw"),
        &json!({"operation_id": op("withdraw")}),
    );
    assert_eq!(r.status, 200, "withdraw: {}", r.text());
    let r = application_action(node, &disabled_app, "disable");
    assert_eq!(r.status, 200, "disable: {}", r.text());
    let r = application_action(node, &withdrawn_app, "withdraw");
    assert_eq!(r.status, 200, "withdraw the application: {}", r.text());
    let r = member_action(node, &b, "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": op("remove"),
        "require_archive": false,
    });
    let path = format!("/api/v1/members/{}/remove", b.public().to_hex());
    let r = node.admin_post(&admin(), &path, body.to_string().as_bytes());
    assert_eq!(r.status, 200, "remove: {}", r.text());

    node.clock.set(mark(m0, 1));
    wait_for("the continuing installation's job", ACT, || {
        stored_jobs(node, &continues).len() == 1
    });
    std::thread::sleep(QUIET);
    assert_eq!(
        stored_jobs(node, &continues)[0].scheduled_for(),
        Some(UnixTime::from_secs(mark(m0, 1))),
        "an installation of a withdrawn application keeps its schedule"
    );
    for (what, id) in [
        ("withdrawn", &withdrawn),
        ("of a disabled application", &disabled),
        ("removed with its member", &removed),
    ] {
        assert!(
            stored_jobs(node, id).is_empty(),
            "an installation {what} has no further occurrence"
        );
        assert!(
            missed(node, id).is_empty(),
            "{what}: and nothing is recorded as missed"
        );
    }
}

/// SJ24: a paused schedule makes no job; `run` still works; resuming runs
/// nothing that fell during the pause.
#[test]
fn sj24_a_paused_schedule_makes_no_job_run_still_works_and_resuming_runs_nothing_from_the_pause() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, FIVE, None);
    let ran = calendar_installation(node, &a, &application, FIVE, None);
    work.runner.set_node(tenant_b().public());
    for target in [&id, &ran] {
        let r = schedule_action(node, &a, target, "pause", &json!({}));
        assert_eq!(r.status, 200, "pause: {}", r.text());
    }

    // Two occurrences pass.
    node.clock.set(mark(m0, 2) + 20);
    std::thread::sleep(QUIET);
    assert!(
        jobs(node, &a, &id).is_empty(),
        "a paused schedule makes no job"
    );
    assert!(jobs(node, &a, &ran).is_empty(), "nor the other");

    // `run` still works while paused.
    let r = run(node, &a, &ran, &json!({}));
    assert_eq!(r.status, 200, "run while paused: {}", r.text());
    assert_eq!(jobs(node, &a, &ran).len(), 1, "the manual job");

    // Resumed: nothing that fell during the pause runs.
    let r = schedule_action(node, &a, &id, "resume", &json!({}));
    assert_eq!(r.status, 200, "resume: {}", r.text());
    assert_eq!(
        cursor(node, &id),
        Some(node.now()),
        "the cursor is the resume"
    );
    std::thread::sleep(QUIET);
    assert!(
        jobs(node, &a, &id).is_empty(),
        "nothing from the pause runs"
    );
    assert!(
        missed(node, &id).is_empty(),
        "and a pause is not a missed run"
    );

    node.clock.set(mark(m0, 3));
    wait_for("the next occurrence's job", ACT, || {
        jobs(node, &a, &id).len() == 1
    });
    assert_eq!(
        jobs(node, &a, &id)[0]["scheduled_for"],
        mark(m0, 3),
        "the next occurrence"
    );
}

/// SJ30: a backup and restore keeps each schedule, policy and pause flag.
///
/// The harness is the one of `e3b_18_a_restored_store_has_no_live_lease`:
/// a node with pods, a backup taken through the route under a drained
/// gate, and the offline restore into fresh directories.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "a backup, an offline restore and the comparison, in order"
)]
fn sj30_a_backup_and_restore_keeps_each_schedule_policy_and_pause_flag() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_drain_timeout(Duration::from_secs(30)))
        .run();
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    let a = tenant_a();
    active(&node, &a);
    // This node has no runner to ask about an image, so the application is
    // approved through the store; everything else goes through the routes.
    let application = "000000000000000000000000000000a1";
    node.store()
        .approve_application(
            &stratum_store::Mutation::new(
                stratum_node_core::EventId::from_bytes([0xe1; 32]),
                admin().public(),
                UnixTime::from_secs(node.now()),
            )
            .with_operation_id("seed-approve".parse().expect("operation id"))
            .with_request_sha256(Sha256Digest::of(b"seed-approve")),
            &stratum_store::NewApplication {
                id: application.to_owned(),
                name: "report".to_owned(),
                version: "1.0.0".to_owned(),
                image_id: crate::helpers::image(0xa1).as_str().to_owned(),
                manifest_json: crate::helpers::manifest(&crate::helpers::image(0xa1), None)
                    .to_string(),
                egress: stratum_node_core::EgressApproval::default(),
            },
            |_| stratum_store::StoredResponse::new(200, b"{}".to_vec()),
        )
        .expect("approve");
    let weekdays = calendar_installation(&node, &a, application, "30 6 * * 1-5", Some("skip"));
    let paused = calendar_installation(&node, &a, application, FIVE, None);
    let interval = plain_installation(&node, &a, application, 300);
    let r = schedule_action(&node, &a, &paused, "pause", &json!({}));
    assert_eq!(r.status, 200, "pause: {}", r.text());
    let before: Vec<_> = [&weekdays, &paused, &interval]
        .iter()
        .map(|id| node.store().installation(id).expect("read").expect("row"))
        .collect();

    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let body = json!({"node": node.did.to_string(), "operation_id": op("backup")});
    let created = node.admin_post(&admin(), "/api/v1/backup", body.to_string().as_bytes());
    assert_eq!(created.status, 200, "backup: {}", created.text());
    drop(gate);
    let backup = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;
    node.stop();

    let scratch = volume.dir.path().join("scratch");
    std::fs::create_dir(&scratch).expect("scratch");
    let identity_file = scratch.join("identity");
    write_0600(&identity_file, &identity);
    let pods = scratch.join("pods");
    std::fs::create_dir(&pods).expect("pod destination");
    let state = scratch.join("state");
    restore_with_pods(
        &backup,
        &state,
        &scratch.join("keys"),
        Some(&pods),
        &identity_file,
        &identity_file,
        &node_did,
        UnixTime::from_secs(T0 + 100),
    )
    .expect("restore");

    let restored = Store::open(state.join("stratum.db")).expect("open the restored store");
    for was in &before {
        let now = restored
            .installation(was.id())
            .expect("read")
            .expect("the installation is in the restored store");
        assert_eq!(now.calendar(), was.calendar(), "{}: schedule", was.id());
        assert_eq!(now.missed(), was.missed(), "{}: policy", was.id());
        assert_eq!(
            now.schedule_paused(),
            was.schedule_paused(),
            "{}: pause flag",
            was.id()
        );
        assert_eq!(
            now.schedule_rev(),
            was.schedule_rev(),
            "{}: revision",
            was.id()
        );
        assert_eq!(
            now.schedule_cursor(),
            was.schedule_cursor(),
            "{}: cursor",
            was.id()
        );
        assert_eq!(
            now.schedule_secs(),
            was.schedule_secs(),
            "{}: interval",
            was.id()
        );
    }
    let kept = restored
        .installation(&weekdays)
        .expect("read")
        .expect("row");
    assert_eq!(kept.calendar(), Some("30 6 * * 1-5"), "the text");
    assert_eq!(kept.missed(), MissedPolicy::Skip, "the policy");
    let still_paused = restored.installation(&paused).expect("read").expect("row");
    assert!(still_paused.schedule_paused(), "the pause flag");
    assert_eq!(still_paused.schedule_rev(), 2, "and its revision");
    // Every key carries `restore`, so no calendar job is made until its
    // owner resumes the installation (SJ22).
    assert!(
        restored
            .calendar_installations()
            .expect("calendar")
            .is_empty(),
        "nothing is scheduled from a restored store until each installation is resumed"
    );
}

// ------------------------------------------------ review fixes (slice 1)

/// A `created` result for `lease`, naming a resource in `owner`'s pod.
fn created_result(
    lease: &stratum_store::Lease,
    owner: &stratum_node_core::NostrSecretKey,
) -> ResultReport {
    ResultReport {
        length: Some(12),
        lease: lease.id().parse().expect("lease id"),
        outcome: Outcome::Created,
        resource: Some(format!(
            "/pods/{}/reports/x-{}.json",
            owner.public().to_hex(),
            lease.id()
        )),
        sha256: Some(Sha256Digest::of(b"listing body")),
    }
}

/// `POST …/run` for `period`, which must make a job; returns its id.
fn run_job(node: &Node, key: &stratum_node_core::NostrSecretKey, id: &str, period: u64) -> String {
    let r = run(node, key, id, &json!({"period": period}));
    assert_eq!(r.status, 200, "run: {}", r.text());
    r.json()["job"].as_str().expect("job").to_owned()
}

/// Whether the scripted runner lists a container of `lease` that may run.
fn container_runs(work: &crate::support::WorkNode, lease: &stratum_store::Lease) -> bool {
    let id: LeaseId = lease.id().parse().expect("lease id");
    work.runner
        .containers()
        .iter()
        .any(|entry| entry.lease == id && entry.state.may_run())
}

/// SJ18, review B0a: the next job of an installation is not claimed while
/// the container of its previous lease is still running, though that
/// lease is no longer current. Here the first job reports its result and
/// its container lingers because the stop does not take effect; the
/// second job, a different job with no lease of its own, waits until the
/// container is shown stopped.
#[test]
fn sj18_the_next_job_of_an_installation_waits_until_the_last_container_has_stopped() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);
    let id = plain_installation(node, &a, &application, 0);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");

    let first = run_job(node, &a, &id, 1);
    let lease = until_started(node, &mut proxy, &first);
    work.runner.fail_stops();
    proxy
        .report(&created_result(&lease, &a))
        .expect("the result is recorded");
    assert_eq!(
        node.store()
            .lease(lease.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Ended,
        "the first lease is no longer current"
    );
    assert!(container_runs(&work, &lease), "its container still runs");

    // The second job is eligible at once and the claim's own guards would
    // let it through: no lease of the installation is current.
    let second = run_job(node, &a, &id, 2);
    std::thread::sleep(QUIET * 2);
    assert!(
        container_runs(&work, &lease),
        "the first container still runs"
    );
    assert!(
        node.store()
            .leases_of_job(&second)
            .expect("leases")
            .is_empty(),
        "no lease for the second job while the first container runs"
    );
    assert_eq!(creates(&work.runner).len(), 1, "and no second container");

    // The stop takes effect: the second job is claimed and started. (A
    // list proves a container stopped only from 30 s after the controller
    // started, so the wait allows for that.)
    work.runner.allow_stops();
    wait_for("the second claim", Duration::from_secs(60), || {
        let _ = proxy.poll(0);
        !node
            .store()
            .leases_of_job(&second)
            .expect("leases")
            .is_empty()
    });
    assert!(
        !container_runs(&work, &lease),
        "claimed only once the first container had stopped"
    );
    until_started(node, &mut proxy, &second);
    assert_eq!(
        creates(&work.runner).len(),
        2,
        "one container after the other"
    );
}

/// Review B5: jobs that cannot be claimed yet do not keep the members
/// after them out of a pass. With one free slot the pass used to read two
/// jobs; here the two oldest wait on containers that will not stop, and
/// the third member's job is claimed all the same.
#[test]
fn sj20_jobs_that_cannot_be_claimed_yet_do_not_keep_other_members_out_of_the_pass() {
    let work = work_node();
    let node = &work.node;
    let (a, b, c) = (tenant_a(), tenant_b(), crate::common::key(0x44));
    active(node, &b);
    active(node, &c);
    let application = approved(&work, 0xa1, None);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");

    // Members A and C each have a finished job whose container lingers.
    work.runner.fail_stops();
    let mut stuck = Vec::new();
    for key in [&a, &c] {
        let id = plain_installation(node, key, &application, 0);
        let job = run_job(node, key, &id, 1);
        let lease = until_started(node, &mut proxy, &job);
        proxy
            .report(&created_result(&lease, key))
            .expect("the result is recorded");
        stuck.push((id, lease));
    }
    let b_installation = plain_installation(node, &b, &application, 0);
    apply_config(
        node,
        &json!([{"path": "runner.max_concurrent_jobs", "value": 1}]),
    );

    // Their next jobs are older than member B's first.
    let mut waiting = Vec::new();
    for (key, (id, _)) in [&a, &c].into_iter().zip(&stuck) {
        waiting.push(run_job(node, key, id, 2));
        node.clock.advance(1);
    }
    let b_job = run_job(node, &b, &b_installation, 1);
    wait_for("member B's claim", ACT, || {
        !node
            .store()
            .leases_of_job(&b_job)
            .expect("leases")
            .is_empty()
    });
    for job in &waiting {
        assert!(
            node.store().leases_of_job(job).expect("leases").is_empty(),
            "the jobs behind a running container still wait"
        );
    }
    for (_, lease) in &stuck {
        assert!(
            container_runs(&work, lease),
            "and those containers still run"
        );
    }
}

/// SJ42, review B0b: a clock stepped six hours forward and back does not
/// stall a schedule. The calendar cursor left six hours ahead is set back
/// with one `schedule.cursor_reset` record and the next occurrence runs;
/// the interval installation's job for a period six hours ahead is not
/// taken as where its schedule has got to, and its next ended period
/// runs. (Six hours, not more: the signer reads the real time and opens
/// no window that ends more than a day ahead of it.)
#[test]
fn sj42_a_clock_stepped_forward_and_back_does_not_stall_a_schedule() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    let calendar = calendar_installation(node, &a, &application, FIVE, None);
    let interval = plain_installation(node, &a, &application, 300);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");

    // The clock jumps six hours ahead: each schedule runs its latest there.
    let ahead = mark(m0, 1) + 21_600;
    node.clock.set(ahead);
    for id in [&calendar, &interval] {
        wait_for("the job under the stepped clock", ACT, || {
            stored_jobs(node, id).len() == 1
        });
        let job = stored_jobs(node, id)[0].id().to_owned();
        let lease = until_started(node, &mut proxy, &job);
        proxy
            .report(&created_result(&lease, &a))
            .expect("the result is recorded");
    }
    assert_eq!(cursor(node, &calendar), Some(ahead), "the cursor is ahead");
    assert_eq!(
        stored_jobs(node, &interval)[0].period(),
        72,
        "and the interval ran a period six hours ahead"
    );

    // The clock is corrected.
    node.clock.set(mark(m0, 2));
    wait_for("the cursor reset", ACT, || {
        !audit(node, "schedule.cursor_reset").is_empty()
    });
    let reset = audit(node, "schedule.cursor_reset");
    assert_eq!(reset.len(), 1, "one record");
    assert_eq!(reset[0]["target"], calendar, "the calendar installation");
    assert_eq!(reset[0]["from"], secs(ahead), "from");
    assert_eq!(reset[0]["to"], secs(mark(m0, 2)), "to");
    assert_eq!(
        cursor(node, &calendar),
        Some(mark(m0, 2)),
        "the cursor is now"
    );
    wait_for("the interval's next period", ACT, || {
        stored_jobs(node, &interval).len() == 2
    });
    assert_eq!(
        stored_jobs(node, &interval)[0].period(),
        1,
        "the period that really ended runs"
    );

    // And the calendar's next occurrence runs when it comes.
    node.clock.set(mark(m0, 3));
    wait_for("the next occurrence", ACT, || {
        stored_jobs(node, &calendar).len() == 2
    });
    let next = jobs(node, &a, &calendar)
        .into_iter()
        .find(|job| job["scheduled_for"] == mark(m0, 3));
    assert!(next.is_some(), "a job for the occurrence after the reset");
}

#[test]
fn sj42_the_first_pass_of_a_clock_hold_warns_with_the_installation_and_end_time() {
    let work = work_node();
    let node = &work.node;
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &tenant_a(), &application, FIVE, None);
    let floor = cursor(node, &id).expect("initial cursor");
    node.clock.set(floor - 301);
    wait_for("hold warning", ACT, || {
        String::from_utf8_lossy(&crate::common::captured())
            .lines()
            .any(|line| {
                line.contains("WARN")
                    && line.contains("a calendar schedule is held")
                    && line.contains(&id)
                    && line.contains(&(floor - 300).to_string())
            })
    });
    assert_eq!(audit(node, "schedule.cursor_held").len(), 1);
    assert_eq!(cursor(node, &id), Some(floor));
    assert_eq!(stored_jobs(node, &id).len(), 0);
}
