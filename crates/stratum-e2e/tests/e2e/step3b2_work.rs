//! Step 3b-2 end to end: work scenarios, with the real binaries and the
//! fake engine ([`crate::support::work::WorkStack`]).
//!
//! Every process is the real one: `stratumd`, `stratum-gate`,
//! `stratum-signer`, the pod server, `stratum-pod-proxy` and
//! `stratum-runner` on `stratum-fake-docker`, which runs `stratum-report`
//! and `stratum-probe` as host processes. Members act through the real
//! client (`stratum app …`), the administrator through
//! `stratum application …` and `stratum installations`.
//!
//! `stratumd` has no test clock, so jobs here are created by a manual run
//! for a named period (contract "Schedule": "it is how the crash tests get
//! a fixed period"); the one scheduled test waits for a real period
//! boundary and is ignored by default (see the wave-2 report).
//!
//! - E3b.35a: a node with the work flags is `unconfigured` until claimed.
//! - E3b.7: install against the real pod server keeps another member's
//!   inherited access exactly and never gives the application `Control`.
//! - E3b.8b, E3b.18 (no crash): a job reads its input and writes its
//!   result into the member's pod, once; the job record shows it.
//! - E3b.8b: a job the pod server refuses reports `not_granted` and fails.
//! - E3b.17 (routing): two members, one application, each result in its
//!   own pod and nowhere else.
//! - E3b.20: a period runs once; a manual run of it returns the same job.
//! - E3b.19: a job that exits non-zero ends its attempt and backs off.
//! - E3b.6: the administrator sees every installation and its jobs, never
//!   a result body, and cannot act on a member's installation.
//! - E3b.30: no lease secret or signing key anywhere after a scenario.

use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::support::work::{image_id, probe_manifest, report_manifest, JobImage, Point, WorkStack};
use crate::support::{eventually, exit, put_acl, root_acl, Tenant};

/// The report's pause file (`stratum_report::report::PAUSE_FILE`), relative
/// to the pod: while it exists the report waits between its read and its
/// write.
const PAUSE: &str = "reports-input/stratum-report.pause";

/// How long a job may take from its run to its result.
const JOB: Duration = Duration::from_secs(20);

/// The SHA-256 of `bytes` as lower-case hex.
fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The installation ID in a client install report.
fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

/// The pod path of `tenant`'s report for `installation` and `period`.
fn report_path(tenant: &Tenant, installation: &str, period: u64) -> String {
    tenant.pod(&format!("reports/{installation}-{period}.json"))
}

/// E3b.35a, at first boot: a node started with the work flags is claimable.
/// Before the claim the controller refuses the proxy's poll (there is no
/// canonical origin to sign for), so the proxy cannot look reachable; that
/// must not turn `unconfigured` into `degraded`, or `stratum setup` refuses
/// a freshly deployed node for ever. After the claim the proxy's polls are
/// answered and the node is `ready` with both parts reachable.
#[test]
fn e3b_35a_a_node_with_work_flags_is_unconfigured_until_claimed_then_ready() {
    let mut stack = WorkStack::unclaimed_with(vec![JobImage::report()]);
    let before = stack.node.admin(&["--json", "status"]).json();
    assert_eq!(before["status"], "unconfigured", "{before}");
    assert_eq!(before["runner"]["reachable"], true, "{before}");
    assert_eq!(before["runner"]["node_matches"], true, "{before}");
    assert_eq!(before["proxy"]["reachable"], false, "{before}");

    stack.node.claim_fresh(&[]);
    let after = eventually("the claimed node to report ready", JOB, || {
        let run = stack.node.admin(&["--json", "status"]);
        (run.code == 0).then(|| run.json())
    });
    assert_eq!(after["status"], "ready", "{after}");
    assert_eq!(after["proxy"]["reachable"], true, "{after}");
    assert_eq!(after["runner"]["reachable"], true, "{after}");
}

/// E3b.7 against the real pod server: A's pod root carries an
/// `acl:default` Read grant to B. Installing the report application
/// materialises that grant on each granted container, so B keeps exactly
/// its access (reads, never writes), and no ACL the client wrote names the
/// application key with `Control`.
#[test]
fn e3b_7_install_keeps_another_members_inherited_access_and_never_grants_control() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let b = stack.node.new_tenant("b");
    stack.node.admit(&b);
    put_acl(
        &stack.node,
        &a,
        &a.pod(""),
        &root_acl(&a, &[(&b, "acl:Read")]),
    );
    stack
        .node
        .put(&a, "reports/before.txt", b"a's earlier report")
        .ok();
    assert_eq!(
        stack
            .node
            .get(&b, &a.pod("reports-input/in.txt"))
            .expect("B reads by the root's acl:default"),
        b"a's input"
    );

    let report = stack.install(&a, &app, &[]);
    let app_did = report["app_did"].as_str().expect("app DID").to_owned();
    for container in ["reports-input/", "reports/"] {
        let acl = stack
            .as_member(&a, &["pod", "acl", "get", &a.pod(container)])
            .ok()
            .text();
        assert!(
            acl.contains(&app_did),
            "{container}'s ACL names the key: {acl}"
        );
        assert!(acl.contains(&b.did), "{container}'s ACL keeps B: {acl}");
        for authorisation in acl.split(" .") {
            if authorisation.contains(&app_did) {
                assert!(
                    !authorisation.contains("Control"),
                    "the application is never given Control: {authorisation}"
                );
            }
        }
    }
    assert_eq!(
        stack
            .node
            .get(&b, &a.pod("reports-input/in.txt"))
            .expect("B still reads A's input"),
        b"a's input"
    );
    assert_eq!(
        stack
            .node
            .get(&b, &a.pod("reports/before.txt"))
            .expect("B still reads A's reports"),
        b"a's earlier report"
    );
    let write = stack.node.put(&b, &a.pod("reports/b.txt"), b"B writes");
    assert_ne!(write.code, 0, "B gained no write: {write}");
}

/// E3b.8b and E3b.18 without a crash: a member installs the report
/// application and runs period 0; the job reads `reports-input/` through
/// its lease socket and the proxy, writes `reports/<installation>-0.json`
/// into the member's pod with `If-None-Match: *`, and reports it. The
/// member reads the result, which names the installation and period and
/// hashes the listing it read; the job record shows the resource, its hash
/// and length, one attempt, and exactly one `job.succeeded`. Nothing
/// anywhere holds the lease secret or a signing key (E3b.30).
#[test]
fn e3b_8b_a_job_writes_its_result_into_the_members_pod_once_and_the_record_shows_it() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    stack.hold_starts();
    let created = stack.run_period(&a, &installation, 0);
    assert_eq!(created["state"], "pending", "{created}");
    let job_id = created["job"].as_str().expect("a job ID").to_owned();
    let secret = stack.held_secret();
    let job = stack.wait_job(&a, &installation, 0, JOB, |job| job["state"] == "succeeded");

    let resource = report_path(&a, &installation, 0);
    assert_eq!(job["job"], job_id.as_str(), "{job}");
    assert_eq!(job["outcome"], "created", "{job}");
    assert_eq!(job["resource"], resource.as_str(), "{job}");
    assert_eq!(job["attempts"], 1, "{job}");

    let bytes = stack
        .node
        .get(&a, &resource)
        .expect("the member reads the result");
    assert_eq!(
        job["sha256"],
        sha256_hex(&bytes).as_str(),
        "the record hashes the resource"
    );
    assert_eq!(job["length"], bytes.len(), "{job}");
    let body: Value = serde_json::from_slice(&bytes).expect("the result is JSON");
    assert_eq!(body["installation"], installation.as_str(), "{body}");
    assert_eq!(body["period"], 0, "{body}");
    assert!(
        body["period_start"].is_null() && body["period_end"].is_null(),
        "a manual-only installation has no period bounds: {body}"
    );
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("the member reads the listing");
    assert_eq!(
        body["listing_sha256"],
        sha256_hex(&listing).as_str(),
        "the job hashed the listing the member sees"
    );

    assert_eq!(
        stack.audited("job.succeeded", &job_id),
        1,
        "one job.succeeded"
    );
    assert_eq!(
        stack.audited("lease.claimed", &job_id),
        1,
        "one lease claimed"
    );
    assert!(
        stack.fake.job_output().contains("\"outcome\":\"created\""),
        "the job saw its result acknowledged:\n{}",
        stack.fake.job_output()
    );
    stack.assert_no_secret_anywhere(&[&secret]);
    stack.assert_no_report_body_outside_pods(&[&bytes]);
}

/// E3b.17 (routing): two members install the same application (one image
/// ID) and run period 0 at once with distinct inputs: each pod holds the
/// report's pause file, so both jobs read their input and then wait,
/// running together, until the files go. Each result lands
/// in its own pod, hashing its own input, and nowhere else (the pod data
/// directory holds exactly the two result files, one under each pod);
/// neither member can read, show or list the other's installation or
/// result. Neither lease secret, nor either body outside the pods, is
/// anywhere (E3b.30).
#[test]
fn e3b_17_two_members_running_one_application_at_once_each_get_only_their_own_result() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input, short");
    let b = stack.member("b", b"b's input, which is longer than a's");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let ib = installation_of(&stack.install(&b, &app, &[]));
    assert_ne!(ia, ib, "one installation each");

    for owner in [&a, &b] {
        stack.node.put(owner, PAUSE, b"pause").ok();
    }
    stack.run_period(&a, &ia, 0);
    stack.run_period(&b, &ib, 0);
    let secrets = stack.running_secrets(2, "paused");
    assert_ne!(secrets[0], secrets[1], "one secret per lease");
    // The listings as the paused jobs read them, pause file included.
    let listings: Vec<Vec<u8>> = [&a, &b]
        .iter()
        .map(|owner| {
            stack
                .node
                .get(owner, &owner.pod("reports-input/"))
                .expect("listing")
        })
        .collect();
    for owner in [&a, &b] {
        stack.as_member(owner, &["pod", "rm", PAUSE, "--yes"]).ok();
    }
    let ja = stack.wait_job(&a, &ia, 0, JOB, |job| job["state"] == "succeeded");
    let jb = stack.wait_job(&b, &ib, 0, JOB, |job| job["state"] == "succeeded");
    assert_eq!(ja["resource"], report_path(&a, &ia, 0).as_str(), "{ja}");
    assert_eq!(jb["resource"], report_path(&b, &ib, 0).as_str(), "{jb}");

    let results: Vec<String> = crate::support::tree(&stack.node.dirs.pods)
        .into_iter()
        .filter(|(path, size)| {
            size.is_some() && path.contains("/reports/") && path.ends_with("-0.json")
        })
        .map(|(path, _)| path)
        .collect();
    let mut expected = vec![
        format!("pods/{}/reports/{ia}-0.json", a.pk),
        format!("pods/{}/reports/{ib}-0.json", b.pk),
    ];
    expected.sort();
    assert_eq!(
        results, expected,
        "exactly one result in each pod, named after its own installation"
    );

    let mut bodies = Vec::new();
    for (owner, other, mine, theirs, listing) in [
        (&a, &b, &ia, &ib, &listings[0]),
        (&b, &a, &ib, &ia, &listings[1]),
    ] {
        let bytes = stack
            .node
            .get(owner, &report_path(owner, mine, 0))
            .expect("each reads its own result");
        let body: Value = serde_json::from_slice(&bytes).expect("JSON");
        assert_eq!(body["installation"], mine.as_str(), "{body}");
        assert_eq!(
            body["listing_sha256"],
            sha256_hex(listing).as_str(),
            "own input"
        );
        assert!(
            stack
                .node
                .get(owner, &report_path(other, theirs, 0))
                .is_err(),
            "the other's result is not readable in the other's pod"
        );
        let shown = stack.as_member(owner, &["--json", "app", "show", theirs]);
        assert_eq!(shown.code, exit::FORBIDDEN, "{shown}");
        assert_eq!(
            shown.error_code(),
            "forbidden",
            "the controller refuses a key that is not the owner's (E3b.6): {shown}"
        );
        let listed = stack
            .as_member(owner, &["--json", "app", "list"])
            .ok()
            .json();
        let ids: Vec<&str> = listed["installations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["installation"].as_str())
            .collect();
        assert_eq!(
            ids,
            vec![mine.as_str()],
            "only its own installation: {listed}"
        );
        bodies.push(bytes);
    }
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    stack.assert_no_secret_anywhere(&refs);
    let bodies: Vec<&[u8]> = bodies.iter().map(Vec::as_slice).collect();
    stack.assert_no_report_body_outside_pods(&bodies);
}

/// E3b.20 with manual runs: period 0 runs once; a second run of period 0
/// returns the same job, which keeps its result; period 1 is a new job with
/// its own resource; each period has exactly one `job.succeeded`.
#[test]
fn e3b_20_a_period_runs_once_and_a_second_run_of_it_returns_the_same_job() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    let first = stack.run_period(&a, &installation, 0);
    let done = stack.wait_job(&a, &installation, 0, JOB, |job| job["state"] == "succeeded");
    let again = stack.run_period(&a, &installation, 0);
    assert_eq!(again["job"], first["job"], "the same job: {again}");
    assert_eq!(again["state"], "succeeded", "already done: {again}");

    let next = stack.run_period(&a, &installation, 1);
    assert_ne!(next["job"], first["job"], "a new job for a new period");
    let one = stack.wait_job(&a, &installation, 1, JOB, |job| job["state"] == "succeeded");
    assert_ne!(one["resource"], done["resource"], "its own resource");
    assert_eq!(
        stack.jobs(&a, &installation).len(),
        2,
        "two periods, two jobs"
    );
    for job in [&done, &one] {
        let id = job["job"].as_str().expect("job ID");
        assert_eq!(stack.audited("job.succeeded", id), 1, "once each: {job}");
        assert_eq!(stack.audited("job.created", id), 1, "created once: {job}");
    }
}

/// E3b.19's first attempt: a job whose container exits non-zero without a
/// result ends its attempt with the exit code recorded and goes back to
/// `pending`, not eligible again for 30 s; no second lease is claimed in
/// the meantime. (The real clock makes the later attempts 30 s and 120 s
/// away; the controller's tests drive them on a manual clock.)
#[test]
fn e3b_19_a_job_that_exits_non_zero_ends_its_attempt_and_backs_off() {
    let stack = WorkStack::fresh_with(vec![JobImage::probe("exit3", &["exit-with", "3"])], &[]);
    let app = stack.approve(&probe_manifest("exit3", &image_id("exit3")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    let job = stack.wait_job(&a, &installation, 0, JOB, |job| {
        job["state"] == "pending" && job["attempts"] == 1
    });
    assert_eq!(job["exit_code"], 3, "{job}");
    let next = job["next_eligible_at"].as_u64().expect("a backoff");
    assert!(
        next >= crate::support::now_secs() + 20,
        "not eligible again for 30 s: {job}"
    );
    assert!(
        job["outcome"].is_null() && job["resource"].is_null(),
        "{job}"
    );
    assert_eq!(
        stack.audited("lease.ended", &job_id),
        1,
        "{:?}",
        stack.audit()
    );
    assert_eq!(
        stack.audited("lease.claimed", &job_id),
        1,
        "one claim so far"
    );
    assert_eq!(stack.audited("job.failed", &job_id), 0, "not final yet");
}

/// E3b.8b: the member narrows the grant after consent (the application's
/// authorisation removed from `reports/.acl`). The job reads its input,
/// its result `PUT` is refused 403 by the pod server, and it reports
/// `not_granted`: the job is `failed` at once, after one attempt, with no
/// resource, and the member sees why.
#[test]
fn e3b_8b_a_job_the_pod_server_refuses_reports_not_granted_and_fails_at_once() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));
    put_acl(
        &stack.node,
        &a,
        &a.pod("reports/"),
        &owner_only_acl(&a, "reports/"),
    );

    stack.hold_starts();
    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    let secret = stack.held_secret();
    let job = stack.wait_job(&a, &installation, 0, JOB, |job| job["state"] == "failed");
    assert_eq!(job["outcome"], "not_granted", "{job}");
    assert_eq!(job["attempts"], 1, "{job}");
    assert!(job["resource"].is_null(), "{job}");
    assert!(
        stack
            .node
            .get(&a, &report_path(&a, &installation, 0))
            .is_err(),
        "nothing was written"
    );
    assert_eq!(
        stack.audited("job.failed", &job_id),
        1,
        "{:?}",
        stack.audit()
    );
    assert_eq!(stack.audited("job.succeeded", &job_id), 0);
    let shown = stack
        .as_member(&a, &["app", "jobs", &installation])
        .ok()
        .text();
    assert!(
        shown.contains("not_granted"),
        "the member sees why: {shown}"
    );
    stack.assert_no_secret_anywhere(&[&secret]);
}

/// An ACL for `container` in `owner`'s pod granting only the owner.
fn owner_only_acl(owner: &Tenant, container: &str) -> Vec<u8> {
    let target = owner.pod(container);
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         <#owner> a acl:Authorization ;\n\
         acl:agent <{}> ;\n\
         acl:accessTo <{target}> ;\n\
         acl:default <{target}> ;\n\
         acl:mode acl:Read, acl:Write, acl:Control .\n",
        owner.did
    )
    .into_bytes()
}

/// E3b.6 and the administrator's view: while a job holds a lease (its start
/// held at the engine), `stratum installations` lists the member's
/// installation with its owner, application, state and a running job, and
/// `member show` gives the member's enforcement parts; after the job, the
/// list counts it succeeded and shows no result body. The administrator's
/// key cannot run the member's installation.
#[test]
fn e3b_6_the_administrator_sees_installations_and_jobs_but_no_result_and_cannot_run_one() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    stack.hold_starts();
    stack.run_period(&a, &installation, 0);
    stack.wait_for(Point::Held("start_after"), JOB);
    let during = stack.as_admin(&["--json", "installations"]).ok().json();
    let entry = find_installation(&during, &installation);
    assert_eq!(entry["owner"], a.did.as_str(), "{entry}");
    assert_eq!(entry["application"], app.as_str(), "{entry}");
    assert_eq!(entry["state"], "active", "{entry}");
    assert_eq!(entry["jobs"]["running"], 1, "a job holds a lease: {entry}");
    assert_eq!(
        entry["key_reasons"],
        serde_json::json!([]),
        "key enabled: {entry}"
    );
    assert_eq!(entry["grant"], "consented", "{entry}");
    assert!(
        entry["enforcement"].is_null(),
        "nothing to enforce: {entry}"
    );
    let member = stack.node.show(&a.did);
    for part in ["authorisation", "keys", "work"] {
        assert!(
            member.get(part).is_some(),
            "member show gives {part}: {member}"
        );
    }
    let secret = stack.held_secret();

    stack.wait_job(&a, &installation, 0, JOB, |job| job["state"] == "succeeded");
    let after = stack.as_admin(&["--json", "installations"]).ok();
    let entry = find_installation(&after.json(), &installation);
    assert_eq!(entry["jobs"]["succeeded"], 1, "{entry}");
    let bytes = stack
        .node
        .get(&a, &report_path(&a, &installation, 0))
        .expect("result");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON");
    let listing_hash = body["listing_sha256"].as_str().expect("hash");
    assert!(
        !after.text().contains(listing_hash),
        "no result body in the administrator's view: {after}"
    );

    let refused = stack.as_admin_member(&[
        "--json",
        "app",
        "run",
        &installation,
        "--period",
        "1",
        "--yes",
    ]);
    assert_eq!(refused.code, exit::FORBIDDEN, "{refused}");
    assert_eq!(
        stack.jobs(&a, &installation).len(),
        1,
        "the administrator's run created nothing"
    );
    stack.assert_no_secret_anywhere(&[&secret]);
}

/// The entry for `installation` in `stratum installations --json`.
fn find_installation(list: &Value, installation: &str) -> Value {
    list["installations"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["installation"] == installation)
        .cloned()
        .unwrap_or_else(|| panic!("{installation} is listed: {list}"))
}

/// E3b.20 on the real clock: an installation on a 300 s schedule gets a
/// job for period 0 when that period ends (its anchor is the activation
/// time rounded down to 300 s), and the job runs, with the period's bounds
/// in its result. Only one job exists for the period, and a manual run of
/// it returns that job. `stratumd` has no test clock, so this waits for a
/// real period boundary (up to five minutes) and is ignored by default
/// ("Needs the lead" in the wave-2 report).
#[test]
#[ignore = "waits up to 300 s of wall clock for a period boundary: stratumd has no test clock"]
fn e3b_20_a_scheduled_period_gets_one_job_when_it_ends_and_it_runs() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &["--schedule", "300"]));
    let activated = stack.show_installation(&a, &installation)["activated_at"]
        .as_u64()
        .expect("activated");
    let anchor = activated - activated % 300;

    let job = stack.wait_job(&a, &installation, 0, Duration::from_secs(300 + 30), |job| {
        job["state"] == "succeeded"
    });
    assert!(
        crate::support::now_secs() >= anchor + 300,
        "the job came only after period 0 ended"
    );
    let bytes = stack
        .node
        .get(&a, &report_path(&a, &installation, 0))
        .expect("result");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON");
    assert_eq!(body["period_start"], anchor, "{body}");
    assert_eq!(body["period_end"], anchor + 300, "{body}");
    assert_eq!(
        stack.jobs(&a, &installation).len(),
        1,
        "one job for the period"
    );
    let again = stack.run_period(&a, &installation, 0);
    assert_eq!(again["job"], job["job"], "the manual run returns it");
}
