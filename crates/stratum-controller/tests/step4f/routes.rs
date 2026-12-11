//! Installing and changing a calendar schedule through the tenant routes
//! (SJ6 to SJ10, SJ25), and the fair limits taking effect without a
//! restart (SJ28).

use serde_json::{json, Value};

use crate::common::{active, admin, op, tenant_a, tenant_b};
use crate::helpers::{
    apply_config, approved, audit, calendar_installation, consented, create_body, image,
    install_calendar, install_interval, installation_path, jobs, mark, mark0, member_action,
    plain_installation, run, schedule, schedule_action, tenant_get, tenant_post, view, wait_for,
    work_node, ACT, FIVE, QUIET,
};

/// The installations the member's list shows.
fn listed(node: &crate::common::Node, key: &stratum_node_core::NostrSecretKey) -> Vec<Value> {
    let r = tenant_get(node, key, "/api/v1/installations");
    assert_eq!(r.status, 200, "list: {}", r.text());
    r.json()["installations"]
        .as_array()
        .expect("installations")
        .clone()
}

/// SJ6: an install with `schedule` stores the text, `schedule_secs` 0 and
/// the policy, and the view shows them; `schedule_secs` above 0 together
/// with `schedule` is 400 and writes nothing.
#[test]
fn sj6_an_install_with_a_schedule_stores_and_shows_it_and_an_interval_beside_it_is_400() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);

    let before = node.audit_len();
    for (what, body) in [
        (
            "an interval beside a schedule",
            create_body(&application, 300, &json!({"schedule": schedule(FIVE)})),
        ),
        (
            "a policy without a schedule",
            create_body(&application, 0, &json!({"missed": "skip"})),
        ),
        (
            "a policy with an interval",
            create_body(&application, 300, &json!({"missed": "run_latest"})),
        ),
        (
            "a schedule the parser refuses",
            create_body(
                &application,
                0,
                &json!({"schedule": schedule("0 0 30 2 *")}),
            ),
        ),
        (
            "a weekday name",
            create_body(
                &application,
                0,
                &json!({"schedule": schedule("0 6 * * mon")}),
            ),
        ),
        (
            "a time zone the database does not list",
            create_body(
                &application,
                0,
                &json!({"schedule": {"cron": FIVE, "tz": "Europe/Londn"}}),
            ),
        ),
        (
            "an unknown policy",
            create_body(
                &application,
                0,
                &json!({"schedule": schedule(FIVE), "missed": "always"}),
            ),
        ),
    ] {
        let r = tenant_post(node, &a, "/api/v1/installations", &body);
        assert_eq!(r.status, 400, "{what}: {}", r.text());
    }
    assert_eq!(node.audit_len(), before, "a refused install writes nothing");
    assert!(listed(node, &a).is_empty(), "and makes no installation");

    let id = calendar_installation(node, &a, &application, "30  6 * * 1-5", Some("skip"));
    let shown = view(node, &a, &id);
    assert_eq!(shown["schedule_secs"], 0, "no interval: {shown}");
    assert_eq!(
        shown["schedule"],
        json!({"cron": "30 6 * * 1-5", "tz": "UTC", "missed": "skip", "paused": false, "rev": 1}),
        "the schedule as stored: {shown}"
    );
    assert_eq!(
        listed(node, &a)[0]["schedule"],
        shown["schedule"],
        "in the list too"
    );
    let stored = node.store().installation(&id).expect("read").expect("row");
    assert_eq!(stored.calendar(), Some("30 6 * * 1-5"), "stored text");
    assert_eq!(stored.schedule_secs(), 0, "stored interval");
    assert_eq!(
        stored
            .schedule_cursor()
            .map(stratum_node_core::UnixTime::as_secs),
        Some(node.now()),
        "the cursor starts at consent"
    );
    let created = audit(node, "installation.created");
    assert_eq!(created.len(), 1, "one installation was created");
    assert_eq!(created[0]["schedule_cron"], "30 6 * * 1-5", "audited text");
    assert_eq!(created[0]["schedule_missed"], "skip", "audited policy");

    // Without a policy the default is run_latest; an interval installation
    // shows no schedule member at all, as before Step 4f.
    let default = calendar_installation(node, &a, &application, FIVE, None);
    assert_eq!(
        view(node, &a, &default)["schedule"]["missed"],
        "run_latest",
        "default policy"
    );
    let interval = plain_installation(node, &a, &application, 300);
    let shown = view(node, &a, &interval);
    assert_eq!(shown["schedule_secs"], 300, "interval shown");
    assert!(
        shown.get("schedule").is_none(),
        "no schedule member: {shown}"
    );
}

/// SJ7: a schedule whose smallest gap is below the largest of 300 s,
/// `limits.job_min_interval_secs` and the manifest's floor is 409
/// `schedule_too_frequent`. Raising the node's floor later changes no
/// existing installation. SJ28: the floor takes effect without a restart.
#[test]
fn sj7_a_schedule_below_the_floor_is_409_and_a_raised_floor_changes_no_installation() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let plain = approved(&work, 0xa1, None);
    let hourly = approved(&work, 0xa2, Some(&json!({"min_interval_secs": 3600})));

    let before = node.audit_len();
    for (what, application, cron) in [
        ("every minute, under the fixed 300 s", &plain, "* * * * *"),
        ("23:59 then 00:00", &plain, "59,0 23,0 * * *"),
        ("five minutes, under the manifest's hour", &hourly, FIVE),
        (
            "half-hourly, under the manifest's hour",
            &hourly,
            "0,30 * * * *",
        ),
    ] {
        let r = install_calendar(node, &a, application, cron, None);
        assert_eq!(r.status, 409, "{what}: {}", r.text());
        assert_eq!(r.code(), "schedule_too_frequent", "{what}");
    }
    assert_eq!(node.audit_len(), before, "a refused install writes nothing");

    // At the floor: accepted.
    let on_the_hour = calendar_installation(node, &a, &hourly, "0 * * * *", None);
    let five = calendar_installation(node, &a, &plain, FIVE, None);

    // The node's floor is raised to an hour, with no restart.
    apply_config(
        node,
        &json!([{"path": "limits.job_min_interval_secs", "value": 3600}]),
    );
    let before = node.audit_len();
    let r = install_calendar(node, &a, &plain, FIVE, None);
    assert_eq!(
        r.status,
        409,
        "the raised floor applies at once: {}",
        r.text()
    );
    assert_eq!(r.code(), "schedule_too_frequent", "code");
    let r = install_interval(node, &a, &plain, 300);
    assert_eq!(r.status, 409, "an interval is a schedule too: {}", r.text());
    assert_eq!(r.code(), "schedule_too_frequent", "code");
    let r = schedule_action(
        node,
        &a,
        &five,
        "set",
        &json!({"schedule": schedule("*/10 * * * *")}),
    );
    assert_eq!(
        r.status,
        409,
        "a change is checked against the floor: {}",
        r.text()
    );
    assert_eq!(r.code(), "schedule_too_frequent", "code");
    assert_eq!(node.audit_len(), before, "none of them wrote anything");

    // The five-minute installation made before the floor was raised is as
    // it was, and still runs every five minutes.
    let shown = view(node, &a, &five);
    assert_eq!(shown["schedule"]["cron"], FIVE, "unchanged: {shown}");
    assert_eq!(shown["schedule"]["rev"], 1, "never touched");
    assert_eq!(
        view(node, &a, &on_the_hour)["schedule"]["cron"],
        "0 * * * *",
        "nor this one"
    );
    node.clock.set(mark(m0, 1));
    wait_for("the five-minute installation's job", ACT, || {
        jobs(node, &a, &five).len() == 1
    });
    assert_eq!(
        jobs(node, &a, &five)[0]["scheduled_for"],
        mark(m0, 1),
        "at its next five-minute mark"
    );
}

/// SJ8: `skip` is always accepted; `run_latest` is 409 `schedule_fixed`
/// where the manifest says `skip`.
#[test]
fn sj8_skip_is_always_accepted_and_run_latest_is_409_where_the_manifest_says_skip() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let plain = approved(&work, 0xa1, None);
    let strict = approved(&work, 0xa2, Some(&json!({"missed": "skip"})));

    let before = node.audit_len();
    let r = install_calendar(node, &a, &strict, FIVE, Some("run_latest"));
    assert_eq!(r.status, 409, "run_latest: {}", r.text());
    assert_eq!(r.code(), "schedule_fixed", "code");
    let r = install_interval(node, &a, &strict, 300);
    assert_eq!(r.status, 409, "an interval always runs late: {}", r.text());
    assert_eq!(r.code(), "schedule_fixed", "code");
    assert_eq!(node.audit_len(), before, "a refused install writes nothing");

    let skip = calendar_installation(node, &a, &strict, FIVE, Some("skip"));
    assert_eq!(
        view(node, &a, &skip)["schedule"]["missed"],
        "skip",
        "skip accepted"
    );
    let unsaid = calendar_installation(node, &a, &strict, FIVE, None);
    assert_eq!(
        view(node, &a, &unsaid)["schedule"]["missed"],
        "skip",
        "a policy left out is the only one the manifest allows"
    );
    let manual = plain_installation(node, &a, &strict, 0);
    assert_eq!(
        view(node, &a, &manual)["schedule_secs"],
        0,
        "a manual installation is fine"
    );
    let free = calendar_installation(node, &a, &plain, FIVE, Some("skip"));
    assert_eq!(
        view(node, &a, &free)["schedule"]["missed"],
        "skip",
        "skip is accepted where the manifest says nothing"
    );

    // A change may not move to run_latest; the text may change.
    let before = node.audit_len();
    let r = schedule_action(
        node,
        &a,
        &skip,
        "set",
        &json!({"schedule": schedule(FIVE), "missed": "run_latest"}),
    );
    assert_eq!(r.status, 409, "a change to run_latest: {}", r.text());
    assert_eq!(r.code(), "schedule_fixed", "code");
    assert_eq!(node.audit_len(), before, "nothing written");
    let r = schedule_action(
        node,
        &a,
        &skip,
        "set",
        &json!({"schedule": schedule("0 * * * *")}),
    );
    assert_eq!(r.status, 200, "the text may change: {}", r.text());
    assert_eq!(
        r.json()["schedule"]["missed"],
        "skip",
        "and the policy stays"
    );
}

/// SJ9: `POST …/<id>/schedule` by the owner sets, pauses or resumes; each
/// raises `schedule_rev`, sets the cursor to the node's time and writes one
/// `installation.schedule_changed` with the old and new text. Another
/// member is 404, a suspended owner 403, a resend returns the stored
/// answer, and an interval installation is 409 `schedule_fixed`.
#[test]
#[expect(clippy::too_many_lines, reason = "walks every answer of one route")]
fn sj9_the_owner_sets_pauses_and_resumes_and_everyone_else_is_refused() {
    let work = work_node();
    let node = &work.node;
    let (a, b) = (tenant_a(), tenant_b());
    active(node, &b);
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, FIVE, None);
    let interval = plain_installation(node, &a, &application, 300);
    let manual = plain_installation(node, &a, &application, 0);
    let cursor = |id: &str| {
        node.store()
            .installation(id)
            .expect("read")
            .expect("row")
            .schedule_cursor()
            .map(stratum_node_core::UnixTime::as_secs)
    };

    // Refusals first: none writes anything.
    let before = node.audit_len();
    let r = schedule_action(node, &b, &id, "pause", &json!({}));
    assert_eq!(r.status, 404, "another member: {}", r.text());
    let unknown = "f".repeat(32);
    let r = schedule_action(node, &a, &unknown, "pause", &json!({}));
    assert_eq!(r.status, 404, "no such installation: {}", r.text());
    for (what, target) in [("an interval", &interval), ("a manual", &manual)] {
        for (action, extra) in [
            ("set", json!({"schedule": schedule("0 * * * *")})),
            ("pause", json!({})),
            ("resume", json!({})),
        ] {
            let r = schedule_action(node, &a, target, action, &extra);
            assert_eq!(r.status, 409, "{what} installation, {action}: {}", r.text());
            assert_eq!(r.code(), "schedule_fixed", "{what} installation, {action}");
        }
    }
    for (what, action, extra) in [
        ("set without a schedule", "set", json!({})),
        (
            "pause with a schedule",
            "pause",
            json!({"schedule": schedule(FIVE)}),
        ),
        ("resume with a policy", "resume", json!({"missed": "skip"})),
        ("an unknown action", "delete", json!({})),
        (
            "a schedule the parser refuses",
            "set",
            json!({"schedule": schedule("0 0 * * 7")}),
        ),
    ] {
        let r = schedule_action(node, &a, &id, action, &extra);
        assert_eq!(r.status, 400, "{what}: {}", r.text());
    }
    let elsewhere = json!({
        "node": b.public().to_string(),
        "operation_id": op("schedule"),
        "action": "pause",
    });
    let r = tenant_post(node, &a, &installation_path(&id, "schedule"), &elsewhere);
    assert_eq!(r.status, 403, "a request for another node: {}", r.text());
    assert_eq!(node.audit_len(), before, "a refused request writes nothing");
    assert_eq!(
        view(node, &a, &id)["schedule"]["rev"],
        1,
        "and changes nothing"
    );

    // Set.
    node.clock.advance(7);
    let set = json!({
        "node": node.did.to_string(),
        "operation_id": op("schedule"),
        "action": "set",
        "schedule": schedule("0 6 * * *"),
        "missed": "skip",
    });
    let first = tenant_post(node, &a, &installation_path(&id, "schedule"), &set);
    assert_eq!(first.status, 200, "set: {}", first.text());
    assert_eq!(
        first.json(),
        json!({"schedule": {"cron": "0 6 * * *", "tz": "UTC", "missed": "skip", "paused": false, "rev": 2}}),
        "the schedule after the change"
    );
    assert_eq!(
        cursor(&id),
        Some(node.now()),
        "the cursor is the node's time"
    );

    // A resend, later, returns the stored answer and changes nothing.
    node.clock.advance(5);
    let resent = tenant_post(node, &a, &installation_path(&id, "schedule"), &set);
    assert_eq!(resent.status, 200, "resend: {}", resent.text());
    assert_eq!(resent.body, first.body, "the stored answer, byte for byte");
    assert_eq!(
        view(node, &a, &id)["schedule"]["rev"],
        2,
        "no second change"
    );
    assert_eq!(
        cursor(&id),
        Some(node.now() - 5),
        "and the cursor did not move"
    );

    // Pause, then resume.
    node.clock.advance(3);
    let r = schedule_action(node, &a, &id, "pause", &json!({}));
    assert_eq!(r.status, 200, "pause: {}", r.text());
    assert_eq!(r.json()["schedule"]["paused"], true, "paused");
    assert_eq!(r.json()["schedule"]["rev"], 3, "revision 3");
    assert_eq!(cursor(&id), Some(node.now()), "cursor at the pause");
    node.clock.advance(3);
    let r = schedule_action(node, &a, &id, "resume", &json!({}));
    assert_eq!(r.status, 200, "resume: {}", r.text());
    assert_eq!(r.json()["schedule"]["paused"], false, "resumed");
    assert_eq!(r.json()["schedule"]["rev"], 4, "revision 4");
    assert_eq!(r.json()["schedule"]["cron"], "0 6 * * *", "text kept");
    assert_eq!(r.json()["schedule"]["missed"], "skip", "policy kept");
    assert_eq!(cursor(&id), Some(node.now()), "cursor at the resume");

    let changes = audit(node, "installation.schedule_changed");
    let shown: Vec<_> = changes
        .iter()
        .map(|d| {
            (
                d["change"].as_str(),
                d["old_cron"].as_str(),
                d["new_cron"].as_str(),
                d["missed"].as_str(),
                d["paused"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("set", FIVE, "0 6 * * *", "skip", "false"),
            ("pause", "0 6 * * *", "0 6 * * *", "skip", "true"),
            ("resume", "0 6 * * *", "0 6 * * *", "skip", "false"),
        ],
        "one record per change, with the old and new text"
    );
    assert!(
        changes.iter().all(|d| d["target"] == id),
        "each names the installation"
    );

    // A suspended owner is refused, as on every tenant route.
    let r = member_action(node, &a, "suspend");
    assert_eq!(r.status, 200, "suspend: {}", r.text());
    let before = node.audit_len();
    let r = schedule_action(node, &a, &id, "pause", &json!({}));
    assert_eq!(r.status, 403, "a suspended owner: {}", r.text());
    assert_eq!(r.code(), "suspended", "code");
    assert_eq!(node.audit_len(), before, "nothing written");
}

/// SJ10: the installation past `limits.installations_per_tenant` (counting
/// `pending_consent` and `active`) is 409 `member_limit` and writes
/// nothing; withdrawn ones do not count; a member already above a lowered
/// limit keeps theirs. SJ28: the limit takes effect without a restart.
///
/// The default of 16 is met at the store (`schedules::sj10`); here the
/// limit is set to 2 so that the route, its code and the live setting are
/// what is checked.
#[test]
fn sj10_the_installation_past_the_limit_is_409_member_limit() {
    let work = work_node();
    let node = &work.node;
    let (a, b) = (tenant_a(), tenant_b());
    active(node, &b);
    let application = approved(&work, 0xa1, None);

    // Under the default of 16, three fit.
    let first = plain_installation(node, &a, &application, 0);
    let second = install_interval(node, &a, &application, 0);
    assert_eq!(second.status, 200, "pending_consent: {}", second.text());
    let third = plain_installation(node, &a, &application, 0);

    // Lowered to 2 with no restart: the member is above it, keeps all
    // three and cannot add.
    apply_config(
        node,
        &json!([{"path": "limits.installations_per_tenant", "value": 2}]),
    );
    let before = node.audit_len();
    let r = install_calendar(node, &a, &application, FIVE, None);
    assert_eq!(r.status, 409, "above the lowered limit: {}", r.text());
    assert_eq!(r.code(), "member_limit", "code");
    assert_eq!(node.audit_len(), before, "a refused install writes nothing");
    assert_eq!(listed(node, &a).len(), 3, "and keeps what they have");

    // Another member has their own count.
    let theirs = plain_installation(node, &b, &application, 0);
    assert_eq!(
        view(node, &b, &theirs)["state"],
        "active",
        "another member installs"
    );

    // Withdrawing one leaves two that count: still at the limit.
    let r = tenant_post(
        node,
        &a,
        &installation_path(&first, "withdraw"),
        &json!({"operation_id": op("withdraw")}),
    );
    assert_eq!(r.status, 200, "withdraw: {}", r.text());
    let r = install_interval(node, &a, &application, 0);
    assert_eq!(
        r.status,
        409,
        "two still count, one of them pending consent: {}",
        r.text()
    );
    assert_eq!(r.code(), "member_limit", "code");
    // Withdrawing another frees a place: withdrawn ones do not count.
    let r = tenant_post(
        node,
        &a,
        &installation_path(&third, "withdraw"),
        &json!({"operation_id": op("withdraw")}),
    );
    assert_eq!(r.status, 200, "withdraw: {}", r.text());
    let r = install_interval(node, &a, &application, 0);
    assert_eq!(r.status, 200, "a place is free again: {}", r.text());
    let r = install_interval(node, &a, &application, 0);
    assert_eq!(r.status, 409, "and full again: {}", r.text());
    assert_eq!(r.code(), "member_limit", "code");
}

/// SJ25: `run` on a calendar installation without `period` uses the
/// current minute; in the minute of a scheduled occurrence it returns that
/// job; while a job is `pending` or `running` it is 409.
#[test]
fn sj25_run_without_a_period_is_the_current_minute_of_a_calendar_installation() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let m0 = mark0(node);
    let application = approved(&work, 0xa1, None);
    // Nothing is claimed in this test: the runner answers for another
    // node, so every job stays `pending`.
    work.runner.set_node(tenant_b().public());

    // An interval or manual installation must name its period.
    let manual = plain_installation(node, &a, &application, 0);
    let before = node.audit_len();
    let r = run(node, &a, &manual, &json!({}));
    assert_eq!(
        r.status,
        400,
        "a manual installation needs a period: {}",
        r.text()
    );
    assert_eq!(node.audit_len(), before, "nothing written");
    let r = run(node, &a, &manual, &json!({"period": 7}));
    assert_eq!(r.status, 200, "with a period, as before: {}", r.text());

    // In the minute of a scheduled occurrence, `run` returns that job.
    let scheduled = calendar_installation(node, &a, &application, FIVE, None);
    node.clock.set(mark(m0, 1) + 20);
    wait_for("the scheduled job", ACT, || {
        jobs(node, &a, &scheduled).len() == 1
    });
    let made = jobs(node, &a, &scheduled)[0].clone();
    assert_eq!(made["period"], mark(m0, 1) / 60, "the occurrence's minute");
    let r = run(node, &a, &scheduled, &json!({}));
    assert_eq!(
        r.status,
        200,
        "run in the occurrence's minute: {}",
        r.text()
    );
    assert_eq!(
        r.json()["job"],
        made["job"],
        "answers with the scheduled job"
    );
    assert_eq!(
        jobs(node, &a, &scheduled).len(),
        1,
        "and makes no second job"
    );

    // A minute later, while that job is pending: 409, nothing written.
    node.clock.advance(60);
    let before = node.audit_len();
    let r = run(node, &a, &scheduled, &json!({}));
    assert_eq!(r.status, 409, "while a job is pending: {}", r.text());
    assert_eq!(r.code(), "conflict", "code");
    assert_eq!(node.audit_len(), before, "nothing written");

    // On an installation with no job in progress: a job for the current
    // minute, with no scheduled_for, and the same minute again answers it.
    let idle = calendar_installation(node, &a, &application, "0 6 * * *", None);
    let r = run(node, &a, &idle, &json!({}));
    assert_eq!(r.status, 200, "run now: {}", r.text());
    let job = r.json()["job"].clone();
    let listed = jobs(node, &a, &idle);
    assert_eq!(listed.len(), 1, "one job");
    assert_eq!(listed[0]["period"], node.now() / 60, "the current minute");
    assert!(
        listed[0].get("scheduled_for").is_none(),
        "a manual run: {}",
        listed[0]
    );
    node.clock.advance(10);
    let r = run(node, &a, &idle, &json!({}));
    assert_eq!(r.status, 200, "the same minute again: {}", r.text());
    assert_eq!(r.json()["job"], job, "answers with the minute's job");
    std::thread::sleep(QUIET);
    assert_eq!(jobs(node, &a, &idle).len(), 1, "still one job");
}

/// SJ41, review A1: `run` on a manual or an interval installation is 409
/// `conflict` while a job of it is pending or running, and writes
/// nothing; the period that has a job still answers with it.
#[test]
fn sj41_run_on_a_manual_or_interval_installation_is_409_while_a_job_is_in_progress() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);
    // Nothing is claimed: the runner answers for another node.
    work.runner.set_node(tenant_b().public());
    for schedule_secs in [0, 300] {
        let id = plain_installation(node, &a, &application, schedule_secs);
        let first = run(node, &a, &id, &json!({"period": 7}));
        assert_eq!(first.status, 200, "the first run: {}", first.text());
        let job = first.json()["job"].as_str().expect("job").to_owned();

        let before = node.audit_len();
        let second = run(node, &a, &id, &json!({"period": 8}));
        assert_eq!(
            second.status,
            409,
            "schedule_secs {schedule_secs}: a second run while the first waits: {}",
            second.text()
        );
        assert_eq!(second.code(), "conflict", "code");
        assert_eq!(node.audit_len(), before, "nothing written");
        assert_eq!(jobs(node, &a, &id).len(), 1, "one job");

        let same = run(node, &a, &id, &json!({"period": 7}));
        assert_eq!(
            same.status,
            200,
            "the period that has a job: {}",
            same.text()
        );
        assert_eq!(same.json()["job"], job.as_str(), "answers with that job");
    }
}

/// SJ44, review B2: an installation's schedule takes ten changes within
/// an hour; the next is 429 `rate_limited` and writes nothing.
#[test]
fn sj44_the_eleventh_schedule_change_within_an_hour_is_429_rate_limited() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);
    let id = calendar_installation(node, &a, &application, FIVE, None);
    for n in 0..10 {
        let action = if n % 2 == 0 { "pause" } else { "resume" };
        let r = schedule_action(node, &a, &id, action, &json!({}));
        assert_eq!(r.status, 200, "change {n}: {}", r.text());
        node.clock.advance(1);
    }
    let before = node.audit_len();
    let refused = schedule_action(node, &a, &id, "pause", &json!({}));
    assert_eq!(refused.status, 429, "the eleventh: {}", refused.text());
    assert_eq!(refused.code(), "rate_limited", "code");
    assert_eq!(node.audit_len(), before, "nothing written");
    assert_eq!(
        view(node, &a, &id)["schedule"]["rev"],
        11,
        "ten changes took effect"
    );

    // The hour after the first change, a change is accepted again.
    node.clock.advance(3_600);
    let r = schedule_action(node, &a, &id, "pause", &json!({}));
    assert_eq!(r.status, 200, "the next hour: {}", r.text());
}

/// SJ162: the administrator's approval of an application, and of the three
/// egress classes, through the routes. A class the manifest does not
/// declare cannot be approved with the application (400, nothing written);
/// each class is approved on its own at `…/egress`, with `lan` and
/// `actuation` off if a client that knows only `external` leaves them out;
/// and the listing shows all three.
#[test]
fn sj162_the_approval_of_each_egress_class_is_the_administrators_and_refused_unless_declared() {
    let work = work_node();
    let node = &work.node;
    let mut declared = crate::helpers::manifest(&image(0xb1), Some(&json!({"missed": "skip"})));
    declared["egress"] = json!({
        "external": [{"host": "api.example.org", "port": 443}],
        "lan": [{"host": "192.168.10.7", "port": 8080}],
        "actuates": true
    });
    work.runner.add_image(image(0xb1), Vec::new());
    let add = |manifest: &Value, approval: &Value, operation: &str| {
        let body = json!({
            "node": node.did.to_string(),
            "operation_id": op(operation),
            "manifest": manifest,
            "egress_approval": approval,
        })
        .to_string();
        node.admin_post(&admin(), "/api/v1/applications", body.as_bytes())
    };
    // The manifest of the other kind: external only.
    work.runner.add_image(image(0xb2), Vec::new());
    let mut plain = crate::helpers::manifest(&image(0xb2), None);
    plain["egress"] = json!({"external": [{"host": "api.example.org", "port": 443}]});
    let before = node.audit_len();
    for (approval, why) in [
        (json!({"lan": true}), "LAN approved, none declared"),
        (
            json!({"actuation": true}),
            "actuation approved, none declared",
        ),
        (
            json!({"external": true, "lan": true}),
            "one of two declared",
        ),
    ] {
        let r = add(&plain, &approval, "refused");
        assert_eq!(r.status, 400, "{why}: {}", r.text());
    }
    assert_eq!(
        node.audit_len(),
        before,
        "a refused approval writes nothing"
    );

    let r = add(&declared, &json!({"lan": true, "actuation": true}), "ok");
    assert_eq!(r.status, 200, "{}", r.text());
    let app = r.json()["application"].as_str().expect("id").to_owned();
    let listing = |node: &crate::common::Node| {
        let r = node.admin_get(&admin(), "/api/v1/applications");
        assert_eq!(r.status, 200, "{}", r.text());
        r.json()["applications"]
            .as_array()
            .expect("applications")
            .iter()
            .find(|a| a["application"] == app)
            .expect("listed")["egress_approval"]
            .clone()
    };
    assert_eq!(
        listing(node),
        json!({"external": false, "lan": true, "actuation": true})
    );
    let approvals = audit(node, "application.approved");
    assert_eq!(approvals[0]["egress_lan"], "true");
    assert_eq!(approvals[0]["egress_actuation"], "true");
    assert!(!approvals[0].contains_key("egress_external"));

    // A client that sends only `external` turns the others off.
    let set = |body: Value, operation: &str| {
        let mut body = body;
        body["node"] = json!(node.did.to_string());
        body["operation_id"] = json!(op(operation));
        node.admin_post(
            &admin(),
            &format!("/api/v1/applications/{app}/egress"),
            body.to_string().as_bytes(),
        )
    };
    let r = set(json!({"external": true}), "set-1");
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["egress_approval"], json!({"external": true}));
    assert_eq!(listing(node), json!({"external": true}));
    let r = set(
        json!({"external": true, "lan": true, "actuation": true}),
        "set-2",
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(
        listing(node),
        json!({"external": true, "lan": true, "actuation": true})
    );
    let changed = audit(node, "application.egress_changed");
    assert_eq!(changed.len(), 2, "{changed:?}");
    assert_eq!(changed[0]["from_lan"], "true");
    assert_eq!(changed[0]["to_lan"], "false");
    assert_eq!(changed[1]["to_lan"], "true");
    // An unknown member is refused whole.
    let r = set(json!({"external": true, "wan": true}), "set-3");
    assert_eq!(r.status, 400, "{}", r.text());
}

/// SJ210: a schedule in an IANA zone is stored with its zone, shown with it
/// in the view and the list, and changed by the schedule route like any
/// other; a zone the database does not list is 400 on the route too.
#[test]
fn sj210_a_schedule_in_a_zone_is_stored_shown_and_changed_by_the_route() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);

    let body = create_body(
        &application,
        0,
        &json!({"schedule": {"cron": "30 6 * * 1-5", "tz": "Europe/London"}}),
    );
    let id = consented(
        node,
        &a,
        &tenant_post(node, &a, "/api/v1/installations", &body),
    );
    let shown = view(node, &a, &id);
    assert_eq!(
        shown["schedule"],
        json!({"cron": "30 6 * * 1-5", "tz": "Europe/London", "missed": "run_latest", "paused": false, "rev": 1}),
        "{shown}"
    );
    assert_eq!(listed(node, &a)[0]["schedule"], shown["schedule"]);
    let stored = node.store().installation(&id).expect("read").expect("row");
    assert_eq!(stored.tz(), "Europe/London");
    assert_eq!(
        audit(node, "installation.created")[0]["schedule_tz"],
        "Europe/London"
    );

    let r = schedule_action(
        node,
        &a,
        &id,
        "set",
        &json!({"schedule": {"cron": "30 6 * * 1-5", "tz": "Asia/Kolkata"}}),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(view(node, &a, &id)["schedule"]["tz"], "Asia/Kolkata");
    let before = node.audit_len();
    let r = schedule_action(
        node,
        &a,
        &id,
        "set",
        &json!({"schedule": {"cron": "30 6 * * 1-5", "tz": "Mars/Olympus"}}),
    );
    assert_eq!(r.status, 400, "{}", r.text());
    assert_eq!(node.audit_len(), before, "a refused change writes nothing");
    assert_eq!(view(node, &a, &id)["schedule"]["tz"], "Asia/Kolkata");
}

/// SJ215 (controller): a schedule that is too frequent only on the night
/// the clocks change is refused with the zone named, and the same fields in
/// a zone that never changes are accepted.
#[test]
fn sj215_a_refusal_for_a_clock_change_says_so() {
    let work = work_node();
    let node = &work.node;
    let a = tenant_a();
    let application = approved(&work, 0xa1, None);
    let before = node.audit_len();
    let body = create_body(
        &application,
        0,
        &json!({"schedule": {"cron": "0,58 1,3 * * *", "tz": "America/New_York"}}),
    );
    let r = tenant_post(node, &a, "/api/v1/installations", &body);
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(r.code(), "schedule_too_frequent");
    let text = r.text();
    assert!(
        text.contains("America/New_York") && text.contains("clocks change"),
        "{text}"
    );
    assert_eq!(node.audit_len(), before, "a refused install writes nothing");
    let body = create_body(
        &application,
        0,
        &json!({"schedule": {"cron": "0,58 1,3 * * *", "tz": "Asia/Kolkata"}}),
    );
    let r = tenant_post(node, &a, "/api/v1/installations", &body);
    assert_eq!(r.status, 200, "{}", r.text());
}
