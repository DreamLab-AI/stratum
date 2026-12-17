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
//! Scenarios that need to advance time (scheduled periods, retry backoff)
//! drive `stratumd`'s debug-only `--test-clock-file`.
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
//! - E3b.19: a job that exits non-zero ends its attempt and backs off;
//!   one that exits before the runner reads its limits is counted
//!   `limits_not_applied`.
//! - E3b.6: the administrator sees every installation and its jobs, never
//!   a result body, and cannot act on a member's installation.
//! - E3b.30: no lease secret or signing key anywhere after a scenario.

mod private_hub;

use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::support::work::{
    gated_exit_script, image_id, probe_manifest, report_manifest, JobImage, Point, WorkStack,
};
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
/// away; the controller's tests drive them on a manual clock.) The job
/// is held until its lease is recorded started, so it is always the exit
/// that ends the attempt (see the fast-exit test below for the other order).
#[test]
fn e3b_19_a_job_that_exits_non_zero_ends_its_attempt_and_backs_off() {
    let scripts = tempfile::tempdir().expect("script dir");
    let script = gated_exit_script(scripts.path(), 3);
    let stack = WorkStack::fresh_with(vec![JobImage::stand_in("exit3", &script)], &[]);
    let app = stack.approve(&probe_manifest("exit3", &image_id("exit3")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    stack.release_gated_attempt(&job_id, 1, JOB);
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

/// E3b.19, the runner's view of a fast exit: a job that has exited before
/// the runner reads its limits (its start held at the engine until the
/// probe is shown exited, so its cgroup scope is gone) has its attempt
/// counted and its lease expired `limits_not_applied`, not ended: the
/// runner cannot verify limits it can no longer read, and the contract
/// fails that closed. The backoff tests hold their job until its lease is
/// started, so they never meet this order; this test makes it happen.
#[test]
fn e3b_19_a_job_that_exits_before_its_limits_are_read_is_counted_limits_not_applied() {
    let stack = WorkStack::fresh_with(vec![JobImage::probe("exit3", &["exit-with", "3"])], &[]);
    let app = stack.approve(&probe_manifest("exit3", &image_id("exit3")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    stack.hold_starts();
    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    stack.wait_for(Point::Held("start_after"), JOB);
    eventually("the probe exits while its start is held", JOB, || {
        stack
            .fake
            .containers()
            .iter()
            .any(|c| c["state"] == "exited" && c["exit_code"] == 3)
            .then_some(())
    });
    stack.fake.behaviour(&serde_json::json!({}));
    assert_eq!(stack.fake.release(Some("start_after")), 1, "released");

    let job = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Pending && job.attempts() == 1
    });
    let expired: Vec<_> = stack
        .audit()
        .into_iter()
        .filter(|(action, detail)| {
            action == "lease.expired" && detail.values().any(|v| v.contains(&job_id))
        })
        .collect();
    assert_eq!(expired.len(), 1, "one expiry: {expired:?}");
    let detail = &expired[0].1;
    assert_eq!(
        detail.get("cause").map(String::as_str),
        Some("limits_not_applied"),
        "{expired:?}"
    );
    assert_eq!(detail.get("counted").map(String::as_str), Some("true"));
    assert_eq!(
        detail.get("exit_code"),
        None,
        "no code is kept: {expired:?}"
    );
    assert_eq!(
        job.outcome(),
        Some(stratum_store::ResultKind::LimitsNotApplied),
        "{job:?}"
    );
    assert_eq!(job.exit_code(), None, "no code is kept: {job:?}");
    assert!(job.next_eligible_at().is_some(), "it backs off: {job:?}");
    assert_eq!(stack.audited("lease.ended", &job_id), 0);
    assert_eq!(stack.audited("job.failed", &job_id), 0, "not final yet");
}

/// Issue 129, the counterpart of the E3b.19 test above, with the start gate
/// on: a job that reports and exits at once is held until its limits are
/// read and its signing window is open, so it succeeds on its first attempt
/// and the controller sees it started, not exited. Nothing has run on a
/// host: the engine is the fake and its gate is the real shim's logic run
/// by the fake's hold mode.
#[test]
fn g129_a_gated_job_that_reports_and_exits_at_once_succeeds_on_its_first_attempt() {
    let stack = WorkStack::fresh_gated(vec![JobImage::report()]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    let job = stack.wait_job(&a, &installation, 0, JOB, |job| job["state"] == "succeeded");
    assert_eq!(job["outcome"], "created", "{job}");
    assert_eq!(job["attempts"], 1, "the first attempt: {job}");
    assert_eq!(stack.audited("lease.claimed", &job_id), 1, "one claim");
    assert_eq!(stack.audited("lease.started", &job_id), 1, "started once");
    assert_eq!(stack.audited("lease.expired", &job_id), 0, "never expired");
    assert_eq!(stack.audited("job.succeeded", &job_id), 1, "once");
    assert_gated(&stack);
}

/// Issue 129: with the start gate on and limits the engine does not apply,
/// the runner kills the held container and the payload never runs: the
/// attempt is counted `limits_not_applied`, no result is written and the
/// lease never starts.
#[test]
fn g129_a_gated_job_whose_limits_do_not_apply_never_runs_its_payload() {
    let stack = WorkStack::fresh_gated(vec![JobImage::report()]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    stack
        .fake
        .behaviour(&serde_json::json!({ "limits": "withheld" }));
    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();
    let job = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Pending && job.attempts() == 1
    });
    assert_eq!(
        job.outcome(),
        Some(stratum_store::ResultKind::LimitsNotApplied),
        "{job:?}"
    );
    let requests = stack.fake.requests();
    assert!(
        requests
            .iter()
            .any(|r| r["method"] == "POST"
                && r["route"].as_str().is_some_and(|p| p.ends_with("/kill"))),
        "the held container was killed: {requests:?}"
    );
    assert!(
        stack
            .node
            .get(&a, &report_path(&a, &installation, 0))
            .is_err(),
        "the payload wrote no result"
    );
    assert_eq!(stack.audited("lease.started", &job_id), 0, "never started");
    assert_eq!(stack.audited("job.succeeded", &job_id), 0, "no success");
    assert_gated(&stack);
    // A weak corroboration only: the report job writes to its standard
    // output or error when it fails, so a payload that ran with no lease
    // would normally leave something here. The proof that the gate was on is
    // `assert_gated`, and that a kill while held runs nothing is the fake
    // engine's `g129_a_kill_while_held_ends_in_137_and_nothing_is_spawned`.
    let output: String = stack
        .fake
        .job_output()
        .lines()
        .filter(|line| !line.starts_with("--- "))
        .collect();
    assert!(output.trim().is_empty(), "output of a held job: {output}");
}

/// Every create the runner sent made the container held: the start gate as
/// its entrypoint and the image's own command after it. Without this the
/// two gated tests would pass with the gate silently off.
fn assert_gated(stack: &WorkStack) {
    let creates = stack.fake.creates();
    assert!(!creates.is_empty(), "the runner created a container");
    for create in creates {
        assert_eq!(
            create["Entrypoint"],
            serde_json::json!(["/.stratum/gate"]),
            "{create}"
        );
        assert!(
            create["Cmd"].as_array().is_some_and(|cmd| !cmd.is_empty()),
            "the image's own command follows the gate: {create}"
        );
    }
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

/// E3b.20 on the debug test clock: an installation on a 300 s schedule gets a
/// job for period 0 only when that period ends (its anchor is the activation
/// time rounded down to 300 s), and the job runs, with the period's bounds
/// in its result. Only one job exists for the period, and a manual run of
/// it returns that job.
#[test]
fn e3b_20_a_scheduled_period_gets_one_job_when_it_ends_and_it_runs() {
    let t0 = crate::support::now_secs();
    let stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], &t0.to_string());
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &["--schedule", "300"]));
    let activated = stack.show_installation(&a, &installation)["activated_at"]
        .as_u64()
        .expect("activated");
    let anchor = activated - activated % 300;
    assert!(
        stack.jobs(&a, &installation).is_empty(),
        "no job before period 0 ends"
    );

    // Advance the controller's clock just past period 0's end.
    let after = anchor + 301;
    stack.set_clock(&after.to_string());
    let job = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Succeeded
    });
    let bytes = stack
        .node
        .get(&a, &report_path(&a, &installation, 0))
        .expect("result");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON");
    assert_eq!(body["period_start"], anchor, "{body}");
    assert_eq!(body["period_end"], anchor + 300, "{body}");
    assert_eq!(
        stack.audited("job.succeeded", job.id()),
        1,
        "one job.succeeded"
    );
    // Manual run of period 0 signed at the advanced clock returns the same job.
    let run_body = serde_json::json!({
        "operation_id": format!("run-sched-{}", crate::support::random_hex16()),
        "period": 0,
    })
    .to_string();
    let (status, again) = stack.tenant_signed_at(
        &a,
        "POST",
        &format!("/api/v1/installations/{installation}/run"),
        Some(run_body.as_bytes()),
        after,
    );
    assert_eq!(status, 200, "manual run of period 0: {again}");
    assert_eq!(again["job"], job.id(), "the manual run returns it: {again}");
    assert_eq!(again["state"], "succeeded", "{again}");
}

/// E3b.19 across all three attempts on the debug test clock: a job that exits
/// non-zero backs off 30 s after attempt 1, 120 s after attempt 2, and is
/// marked `failed` after attempt 3 with three claimed leases and one
/// `job.failed` audit record.
#[test]
fn e3b_19_all_three_attempts_back_off_and_fail_on_the_test_clock() {
    let t0 = crate::support::now_secs();
    let scripts = tempfile::tempdir().expect("script dir");
    let script = gated_exit_script(scripts.path(), 3);
    let stack = WorkStack::fresh_with_clock(
        vec![JobImage::stand_in("exit3", &script)],
        &[],
        &t0.to_string(),
    );
    // The harness may have moved the pinned clock past `t0` while the
    // stack started; the backoff is measured from the clock the node ran on.
    let base = stack.pinned_clock();
    let app = stack.approve(&probe_manifest("exit3", &image_id("exit3")));
    let a = stack.member("a", b"a's input");
    let installation = installation_of(&stack.install(&a, &app, &[]));

    let created = stack.run_period(&a, &installation, 0);
    let job_id = created["job"].as_str().expect("job").to_owned();

    // Each attempt's job runs until its lease is recorded started, then
    // exits 3: the exit is always what ends the attempt.
    // Attempt 1 -> pending with 30 s backoff.
    stack.release_gated_attempt(&job_id, 1, JOB);
    let first = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Pending && job.attempts() == 1
    });
    assert_eq!(first.exit_code(), Some(3));
    let next1 = first.next_eligible_at().expect("backoff 1").as_secs();
    assert!(
        next1 >= base + 30,
        "attempt 1 backs off at least 30 s: {next1} vs {base}"
    );

    // Advance past first backoff -> attempt 2 -> pending with 120 s backoff.
    let t1 = next1 + 1;
    stack.set_clock(&t1.to_string());
    stack.release_gated_attempt(&job_id, 2, JOB);
    let second = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Pending && job.attempts() == 2
    });
    assert_eq!(second.exit_code(), Some(3));
    let next2 = second.next_eligible_at().expect("backoff 2").as_secs();
    assert!(
        next2 >= t1 + 120,
        "attempt 2 backs off at least 120 s: {next2} vs {t1}"
    );

    // Advance past second backoff -> attempt 3 -> failed.
    let t2 = next2 + 1;
    stack.set_clock(&t2.to_string());
    stack.release_gated_attempt(&job_id, 3, JOB);
    let third = stack.wait_store_job(&installation, 0, JOB, |job| {
        job.state() == stratum_store::JobState::Failed && job.attempts() == 3
    });
    assert_eq!(third.exit_code(), Some(3));
    let trail = || {
        stack
            .audit()
            .into_iter()
            .filter(|(_, detail)| detail.values().any(|v| v.contains(&job_id)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        stack.audited("lease.claimed", &job_id),
        3,
        "three attempts: {:?}",
        trail()
    );
    assert_eq!(
        stack.audited("lease.ended", &job_id),
        3,
        "three ended: {:?}",
        trail()
    );
    assert_eq!(
        stack.audited("job.failed", &job_id),
        1,
        "one final failure: {:?}",
        trail()
    );
}

/// Cross-owner isolation in the runner: holding member A's container start at
/// the engine (while exit polls run every 2 s) must not delay member B's
/// create from reaching the engine.
#[test]
fn e3b_23_a_slow_start_for_one_member_does_not_block_another_member() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let ib = installation_of(&stack.install(&b, &app, &[]));

    stack.hold_starts();
    stack.run_period(&a, &ia, 0);
    stack.wait_for(Point::Held("start_after"), JOB);
    // Let at least one 2 s exit poll fire while A's start is held.
    std::thread::sleep(Duration::from_millis(2_500));

    stack.run_period(&b, &ib, 0);
    // B's container must reach the engine's start_after hold while A is still held.
    eventually(
        "B's create/start to reach the engine while A is held",
        JOB,
        || (stack.fake.held().len() >= 2).then_some(()),
    );

    stack.fake.behaviour(&serde_json::json!({}));
    stack.fake.release(None);
    stack.wait_job(&a, &ia, 0, JOB, |job| job["state"] == "succeeded");
    stack.wait_job(&b, &ib, 0, JOB, |job| job["state"] == "succeeded");
}

/// Real signed discovery, stdio bridge and SDK, with only Docker simulated.
#[test]
fn sidecar_mcp_round_trip_through_the_gate_and_lease_proxy() {
    let manifest = serde_json::from_str(include_str!(
        "../../../stratum-node-sdk/examples/echo.manifest.json"
    ))
    .expect("manifest");
    let probe = Probe {
        steps: vec![],
        peer_steps: vec![],
        pair: None,
        tool: "echo".into(),
        arguments: serde_json::json!({"message":"private-echo-test"}),
        expected: serde_json::json!({"message":"private-echo-test"}),
    };
    exercise_sidecar(&crate::support::binaries::echo_sidecar(), manifest, &probe);
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    #[serde(default)]
    steps: Vec<ProbeStep>,
    #[serde(default)]
    peer_steps: Vec<ProbeStep>,
    #[serde(skip)]
    pair: Option<[ProbeStep; 3]>,
    tool: String,
    arguments: Value,
    expected: Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeStep {
    operation_id: Option<String>,
    tool: String,
    arguments: Value,
    pointer: String,
    expected: Value,
}

/// Only for a trusted local build. The fake engine launches a real host process.
/// The probe is executed twice, so choose a deterministic, read-only call.
#[test]
#[ignore = "explicit local sidecar binary and probe required"]
fn external_sidecar_contract() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("STRATUM_TEST_SIDECAR_DIR").expect("STRATUM_TEST_SIDECAR_DIR"),
    )
    .canonicalize()
    .expect("sidecar directory");
    let manifest = std::fs::read(directory.join("manifest.json")).expect("manifest.json");
    let probe = std::fs::read(directory.join("probe.json")).expect("probe.json");
    let mut probe: Probe = serde_json::from_slice(&probe).expect("probe JSON");
    if let Ok(pair) = std::env::var("STRATUM_TEST_PEER_PAIR") {
        assert!(!probe.peer_steps.is_empty());
        assert!(std::env::var_os("STRATUM_TEST_PROVIDER_FIXTURE").is_some());
        probe.pair = Some(serde_json::from_str(&pair).expect("setup and two trusted peer steps"));
    }
    exercise_sidecar(
        &directory.join("worker"),
        serde_json::from_slice(&manifest).expect("manifest JSON"),
        &probe,
    );
}

fn exercise_sidecar(worker: &std::path::Path, mut manifest: Value, probe: &Probe) {
    assert_eq!(
        manifest["profile"], "sidecar",
        "requires a supervised application"
    );
    assert!(probe.arguments.is_object(), "expected an argument object");
    let image = JobImage::stand_in("extension", worker);
    let tmp = tempfile::tempdir_in("/tmp").expect("private provider directory");
    let path = tmp.path().join("provider.sock");
    let shared =
        probe.tool.starts_with("shared_") && probe.arguments.get("stratum_provider").is_some();
    let mut stack = WorkStack::with_provider(vec![image], shared.then_some(path.as_path()));
    stack.node.claim_fresh(&[]);
    manifest["image_id"] = Value::String(image_id("extension"));
    let application = stack.approve(&manifest);
    let owner = stack.member("extension-user", b"hello");
    let folder = manifest["containers"][0]["path"]
        .as_str()
        .expect("input folder");
    stack
        .node
        .put(&owner, &format!("{folder}test.txt"), b"example")
        .ok();
    let receipt = stack.install(&owner, &application, &[]);
    let id = receipt["installation"].as_str().expect("installation");
    let discover = || {
        stack
            .as_member(&owner, &["--json", "app", "capabilities"])
            .ok()
            .json()["services"][0]
            .clone()
    };
    eventually("sidecar ready", JOB, || {
        let service = discover();
        std::thread::sleep(Duration::from_millis(250));
        (service["state"] == "ready").then_some(())
    });
    let member_input =
        |args: &[&str], input: &[u8]| member_request(&owner.key, stack.node.gate(), args, input);
    let hub = private_hub::PrivateHub::start(&owner.key, stack.node.gate(), id, worker);
    hub.assert_available(private_hub::State::Ready);
    let listener = shared.then(|| {
        let socket = std::os::unix::net::UnixListener::bind(path).expect("provider");
        socket.set_nonblocking(true).expect("nonblocking");
        socket
    });
    std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::channel();
        if let Some(socket) = &listener {
            let pk = &owner.pk;
            let application = &application;
            scope.spawn(move || {
                check_provider(socket, pk, application, id, ProbeCalls::Owner(probe), &send);
            });
        }
        exercise_calls(probe, id, member_input, &hub, shared.then_some(&receive));
    });
    // Even a hub pointed at a known installation cannot sign for another owner.
    let other = stack.member("other-extension-user", b"separate");
    let foreign = private_hub::PrivateHub::start(&other.key, stack.node.gate(), id, worker);
    assert_bridge_denied(probe, &foreign);
    let mut check = open_session_check(&hub, id, probe);
    check(2, true);
    stack.as_member(&owner, &["app", "stop", id, "--yes"]).ok();
    assert_eq!(
        discover()["state"],
        "stopped",
        "paused service still available"
    );
    check(3, false);
    assert_bridge_denied(probe, &hub);
    stack.as_member(&owner, &["app", "start", id, "--yes"]).ok();
    eventually("restarted sidecar", Duration::from_secs(55), || {
        std::thread::sleep(Duration::from_millis(250));
        (discover()["state"] == "ready").then_some(())
    });
    check(5, true);
    stack
        .as_member(&owner, &["app", "withdraw", id, "--yes"])
        .ok();
    check(6, false);
    assert_bridge_denied(probe, &hub);
    if !probe.peer_steps.is_empty() {
        let socket = listener
            .as_ref()
            .expect("peer steps require a shared provider");
        exercise_peer(&stack, &other, &application, id, folder, socket, probe);
    }
    assert_sidecar_audit(&stack, probe);
}

#[expect(
    clippy::print_stdout,
    reason = "release verifier requires positive peer evidence"
)]
fn exercise_peer(
    stack: &WorkStack,
    other: &Tenant,
    application: &str,
    id: &str,
    folder: &str,
    socket: &std::os::unix::net::UnixListener,
    probe: &Probe,
) {
    let installation = install_peer(stack, other, application, folder);
    let peer_id = installation.as_str();
    assert_ne!(peer_id, id, "separate member installations");
    std::thread::scope(|scope| {
        let (send, receive) = std::sync::mpsc::channel();
        let pk = &other.pk;

        scope.spawn(move || {
            check_provider(
                socket,
                pk,
                application,
                peer_id,
                ProbeCalls::Peer(probe),
                &send,
            );
        });
        exercise_steps(
            &probe.peer_steps,
            peer_id,
            |args, input| member_request(&other.key, stack.node.gate(), args, input),
            Some(&receive),
        );
    });
    if let Some(pair) = &probe.pair {
        let third = stack.member("extension-reader", b"reader");
        let third_id = install_peer(stack, &third, application, folder);
        assert_ne!(third_id, peer_id, "independent reader installations");
        assert_ne!(third_id, id, "withdrawn installation reused");
        assert_ne!(third.pk, other.pk, "distinct reader keys");
        let readers = [(other, peer_id), (&third, third_id.as_str())];
        exercise_pair(socket, application, stack.node.gate(), probe, pair, readers);
        stack
            .as_member(&third, &["app", "withdraw", &third_id, "--yes"])
            .ok();
    }
    stack
        .as_member(other, &["app", "withdraw", peer_id, "--yes"])
        .ok();
    println!("verified {} signed peer steps", probe.peer_steps.len());
}

fn install_peer(stack: &WorkStack, other: &Tenant, application: &str, folder: &str) -> String {
    stack
        .node
        .put(other, &format!("{folder}test.txt"), b"peer")
        .ok();
    let second = stack.install(other, application, &[]);
    let peer_id = second["installation"].as_str().expect("peer installation");

    eventually("peer ready", JOB, || {
        let reply = stack
            .as_member(other, &["--json", "app", "capabilities"])
            .ok()
            .json();
        std::thread::sleep(Duration::from_millis(250));
        (reply["services"][0]["state"] == "ready").then_some(())
    });
    peer_id.to_owned()
}

fn member_request(
    key: &std::path::Path,
    gate: std::net::SocketAddr,
    args: &[&str],
    input: &[u8],
) -> std::process::Output {
    use crate::support::{binaries::binaries, ORIGIN};
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut client = Command::new(&binaries().stratum)
        .arg("--key-file")
        .arg(key)
        .args(args)
        .args(["--origin", ORIGIN, "--connect", &gate.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("client");
    client
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("requests");
    let out = client.wait_with_output().expect("client output");
    assert!(out.status.success(), "{out:?}");
    out
}

// Keep one client connected across every change of installation state.
fn open_session_check<'a>(
    hub: &private_hub::PrivateHub,
    id: &'a str,
    probe: &'a Probe,
) -> impl FnMut(u64, bool) + 'a {
    let mut peer = hub.session();
    let mut request = move |frame: Value| {
        use std::io::{BufRead, Write};
        writeln!(peer.get_mut(), "{frame}").expect("session request");
        if frame.get("id").is_none() {
            return Value::Null;
        }
        let mut line = String::new();
        peer.read_line(&mut line).expect("session response");
        let answer: Value = serde_json::from_str(&line).expect("session JSON");
        assert_eq!(answer["id"], frame["id"], "response ID mismatch");
        answer
    };
    let init = request(
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
    );
    assert_eq!(
        init["result"]["serverInfo"]["name"], "stratum-app",
        "unexpected MCP server"
    );
    request(serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    move |seq: u64, ready: bool| {
        let list = request(serde_json::json!({"jsonrpc":"2.0","id":seq,"method":"tools/list"}));
        if ready {
            assert_eq!(
                list["result"]["_meta"]["installation"], id,
                "unexpected installation"
            );
            assert!(
                list["result"]["tools"]
                    .as_array()
                    .expect("live tools")
                    .iter()
                    .any(|tool| tool["name"] == probe.tool),
                "live tool missing"
            );
        } else {
            assert_eq!(list["error"]["code"], -32002, "list should be denied");
            assert!(
                list.get("result").is_none(),
                "denied list returned a result"
            );
            let denied = request(
                serde_json::json!({"jsonrpc":"2.0","id":seq+1,"method":"tools/call","params":{"name":probe.tool,"arguments":probe.arguments}}),
            );
            assert_eq!(denied["error"]["code"], -32003, "call should be denied");
            assert!(
                denied.get("result").is_none(),
                "denied call returned a result"
            );
        }
    }
}

fn assert_sidecar_audit(stack: &WorkStack, probe: &Probe) {
    let audit = stack.audit();
    assert_eq!(
        audit
            .iter()
            .filter(|(action, _)| action == "sidecar.called")
            .count(),
        2 + probe.steps.len() + probe.peer_steps.len() + usize::from(probe.pair.is_some()) * 3,
        "each invocation must be audited exactly once"
    );
    assert!(
        !format!("{audit:?}").contains("private-echo-test"),
        "audit leaked arguments"
    );
}

#[derive(Clone, Copy)]
enum ProbeCalls<'a> {
    Owner(&'a Probe),
    Peer(&'a Probe),
}

fn receive_dispatch(
    listener: &std::os::unix::net::UnixListener,
    application: &str,
    seen: &mut std::collections::BTreeSet<String>,
) -> (std::os::unix::net::UnixStream, Value) {
    let peer = eventually(
        "broker dispatch",
        std::time::Duration::from_secs(20),
        || listener.accept().ok().map(|(socket, _)| socket),
    );
    peer.set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .expect("timeout");
    let call: Value = serde_json::from_reader(&peer).expect("broker frame");
    assert_eq!(call["application"], application, "approved release");
    let dispatch = call["dispatch"].as_str().expect("dispatch id");
    assert_eq!(dispatch.len(), 32, "dispatch id length");
    assert!(seen.insert(dispatch.to_owned()), "fresh dispatch");
    assert_eq!(call["lease"].as_str().map(str::len), Some(32), "lease id");
    assert!(call["generation"].is_u64(), "member generation");

    (peer, call)
}

fn exercise_pair(
    listener: &std::os::unix::net::UnixListener,
    application: &str,
    gate: std::net::SocketAddr,
    probe: &Probe,
    steps: &[ProbeStep; 3],
    readers: [(&Tenant, &str); 2],
) {
    let mut seen = std::collections::BTreeSet::new();
    let invoke = |member: &Tenant, id: &str, step: &ProbeStep| {
        exercise_steps(
            std::slice::from_ref(step),
            id,
            |args, input| member_request(&member.key, gate, args, input),
            None,
        );
    };
    // Bind the third member before both clients use the same policy revision.
    let (third, third_id) = readers[1];
    std::thread::scope(|scope| {
        scope.spawn(|| invoke(third, third_id, &steps[0]));
        let (mut peer, call) = receive_dispatch(listener, application, &mut seen);
        assert_eq!(call["owner"], third.pk, "setup identity");
        assert_eq!(call["installation"], third_id, "setup installation");
        assert_eq!(call["tool"], steps[0].tool, "setup tool");
        assert_eq!(call["request"], steps[0].arguments, "setup arguments");
        serde_json::to_writer(&mut peer, &provider_answer(&call, probe)).expect("setup response");
    });
    std::thread::scope(|scope| {
        let mut pending: Vec<_> = readers.into_iter().zip(&steps[1..]).collect();
        for &((member, id), step) in &pending {
            scope.spawn(move || invoke(member, id, step));
        }
        // Hold both dispatches before replying to prove overlap even on a fast provider.
        let requests = [0, 1].map(|_| {
            let (peer, call) = receive_dispatch(listener, application, &mut seen);
            let index = pending
                .iter()
                .position(|((member, _), _)| call["owner"] == member.pk)
                .expect("unexpected or duplicate owner");
            let ((_, id), step) = pending.remove(index);
            assert_eq!(call["installation"], id, "reader installation");
            assert_eq!(call["tool"], step.tool, "reader tool");
            assert_eq!(call["request"], step.arguments, "reader arguments");
            (peer, call)
        });
        for (mut peer, call) in requests {
            scope.spawn(move || {
                serde_json::to_writer(&mut peer, &provider_answer(&call, probe))
                    .expect("pair response");
            });
        }
    });
}

fn check_provider(
    listener: &std::os::unix::net::UnixListener,
    pk: &str,
    application: &str,
    id: &str,
    calls: ProbeCalls<'_>,
    send: &std::sync::mpsc::Sender<Value>,
) {
    let mut seen = std::collections::BTreeSet::new();
    let (probe, repeat, steps) = match calls {
        ProbeCalls::Owner(p) => (p, 2, &p.steps),
        ProbeCalls::Peer(p) => (p, 0, &p.peer_steps),
    };
    let requests = std::iter::repeat_n((probe.tool.as_str(), &probe.arguments), repeat).chain(
        steps
            .iter()
            .map(|step| (step.tool.as_str(), &step.arguments)),
    );
    for (index, (tool, arguments)) in requests.enumerate() {
        let (mut peer, call) = receive_dispatch(listener, application, &mut seen);
        assert_eq!(call["owner"], pk, "authenticated owner");
        assert_eq!(call["installation"], id, "installation binding");
        assert_eq!(call["tool"], tool, "signed tool");
        assert_eq!(&call["request"], arguments, "unaltered signed arguments");
        if index >= repeat {
            assert!(
                std::env::var_os("STRATUM_TEST_PROVIDER_FIXTURE").is_some(),
                "shared steps require a provider fixture"
            );
            send.send(call["dispatch"].clone()).expect("step dispatch");
        }
        serde_json::to_writer(&mut peer, &provider_answer(&call, probe)).expect("broker response");
    }
}

// A trusted fixture may exercise the publisher's actual broker on a synthetic
// frame. The test never connects an application to production infrastructure.
fn provider_answer(call: &Value, probe: &Probe) -> Value {
    use std::process::{Command, Stdio};
    let Some(program) = std::env::var_os("STRATUM_TEST_PROVIDER_FIXTURE") else {
        return serde_json::json!({"dispatch":call["dispatch"],"output":probe.expected});
    };
    let mut fixture = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("provider fixture");
    serde_json::to_writer(fixture.stdin.take().expect("fixture input"), call)
        .expect("synthetic request");
    let answer = fixture.wait_with_output().expect("provider fixture output");
    assert!(answer.status.success(), "provider fixture failed");
    serde_json::from_slice(&answer.stdout).expect("provider response")
}

fn exercise_calls(
    probe: &Probe,
    id: &str,
    member_input: impl Fn(&[&str], &[u8]) -> std::process::Output,
    hub: &private_hub::PrivateHub,
    dispatches: Option<&std::sync::mpsc::Receiver<Value>>,
) {
    let direct = member_input(
        &["--json", "app", "invoke", id, &probe.tool, "--yes"],
        &serde_json::to_vec(&probe.arguments).expect("arguments"),
    );
    let value: Value = serde_json::from_slice(&direct.stdout).expect("CLI reply");
    assert_eq!(
        value.get("output"),
        Some(&probe.expected),
        "CLI reply: {value}"
    );
    exercise_bridge(probe, id, |frames| hub.invoke(frames));
    exercise_steps(&probe.steps, id, member_input, dispatches);
}

fn exercise_steps(
    steps: &[ProbeStep],
    id: &str,
    member_input: impl Fn(&[&str], &[u8]) -> std::process::Output,
    dispatches: Option<&std::sync::mpsc::Receiver<Value>>,
) {
    for step in steps {
        let mut args = vec!["--json", "app", "invoke", id, &step.tool, "--yes"];
        if let Some(op) = step.operation_id.as_deref() {
            args.extend(["--operation-id", op]);
        }
        let call = member_input(
            &args,
            &serde_json::to_vec(&step.arguments).expect("arguments"),
        );
        let reply: Value = serde_json::from_slice(&call.stdout).expect("step reply");
        let dispatch = dispatches.map(|rx| {
            rx.recv_timeout(Duration::from_secs(3))
                .expect("signed step never reached provider")
        });
        let expected = match dispatch.as_ref() {
            Some(id) if step.expected == serde_json::json!({"$dispatch":true}) => id,
            _ => &step.expected,
        };
        assert_eq!(
            reply["output"].pointer(&step.pointer),
            Some(expected),
            "unexpected reply for {}: {reply}",
            step.tool
        );
    }
}

fn bridge_requests(probe: &Probe) -> Vec<u8> {
    use std::io::Write;
    let mut frames = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
"#.to_vec();
    let call = serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":probe.tool,"arguments":probe.arguments}});
    writeln!(frames, "{call}").expect("MCP call");
    frames
}

fn assert_bridge_denied(probe: &Probe, hub: &private_hub::PrivateHub) {
    hub.assert_available(private_hub::State::Unavailable);
    let out = hub.invoke(&bridge_requests(probe));
    let replies = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("MCP denial"))
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 3, "{replies:?}");
    for (reply, id, code) in [(&replies[1], 2, -32002), (&replies[2], 3, -32003)] {
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
        assert!(reply.get("result").is_none(), "unexpected result: {reply}");
    }
}

fn exercise_bridge(probe: &Probe, id: &str, invoke: impl FnOnce(&[u8]) -> std::process::Output) {
    let out = invoke(&bridge_requests(probe));
    let responses = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("MCP frame"))
        .collect::<Vec<_>>();
    assert_eq!(responses.len(), 3, "{responses:?}");
    let tools = responses[1]["result"]["tools"]
        .as_array()
        .expect("tool list");
    assert!(
        tools.iter().any(|t| t["name"] == probe.tool),
        "{responses:?}"
    );
    assert_eq!(
        responses[1]["result"]["_meta"]["installation"], id,
        "bridge crossed installations"
    );
    let result = &responses[2]["result"];
    assert_ne!(result["isError"], true, "{result}");
    if probe.tool.starts_with("shared_")
        && probe.arguments["stratum_provider"]["response_type"] == "audio/wav"
    {
        let mut audio = probe.expected.clone();
        audio["type"] = serde_json::json!("audio");
        assert_eq!(
            result["content"],
            serde_json::json!([audio]),
            "MCP should return only the approved audio item"
        );
        return;
    }
    let text = result["content"][0]["text"].as_str().expect("MCP reply");
    assert_eq!(
        serde_json::from_str::<Value>(text).expect("JSON result"),
        probe.expected,
        "unexpected MCP tool result"
    );
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CalendarProbe {
    weekday: Option<u64>,
    hour: u64,
    minute: u64,
    input: Value,
    next_input: Option<Value>,
    first: std::collections::BTreeMap<String, Value>,
    next: std::collections::BTreeMap<String, Value>,
}

fn expand_calendar_values(value: &mut Value, first: u64, next: u64, id: &str) {
    match value {
        Value::String(s) if s == "$installation" => *value = Value::from(id),
        Value::String(s) if s == "$first" => *value = Value::from(first),
        Value::String(s) if s == "$next" => *value = Value::from(next),
        Value::Array(v) => v
            .iter_mut()
            .for_each(|v| expand_calendar_values(v, first, next, id)),
        Value::Object(v) => v
            .values_mut()
            .for_each(|v| expand_calendar_values(v, first, next, id)),
        _ => {}
    }
}

/// Explicit trusted host binary only. Exercise two scheduled writes to the same
/// installation resource, with two missed occurrences between them.
#[test]
#[ignore = "explicit local calendar worker and fixture required"]
fn external_calendar_contract() {
    check_external_calendar(&Cadence::Recurring);
}

/// The same approved worker must receive a bounded period and a stable job
/// identity even though there is no preceding scheduled occurrence.
#[test]
#[ignore = "explicit local calendar worker and fixture required"]
fn external_calendar_contract_once() {
    check_external_calendar(&Cadence::Once);
}

enum Cadence {
    Once,
    Recurring,
}

fn probe_schedule(kind: &Cadence, probe: &CalendarProbe, now: u64) -> (String, u64, u64) {
    let today = now / 1440 * 1440 + 60 * probe.hour + probe.minute;
    let mut first = if today > now { today } else { today + 1440 };
    // Unix day zero was Thursday. A weekly probe must use a real matching
    // occurrence and miss exactly two intervening weeks.
    if let Some(day) = probe.weekday {
        assert!(day <= 6, "invalid UTC weekday");
        first += ((day + 7 - (first / 1440 + 4) % 7) % 7) * 1440;
        if matches!(kind, Cadence::Recurring) {
            return (
                format!("{} {} * * {day}", probe.minute, probe.hour),
                first,
                first + 21 * 1440,
            );
        }
    }
    let next = first + 3 * 1440;
    let calendar = if matches!(kind, Cadence::Once) {
        let text = stratum_node_core::calendar_time_text(stratum_node_core::UnixTime::from_secs(
            first * 60,
        ));
        format!("once {}Z", text.trim_end_matches(" UTC").replace(' ', "T"))
    } else {
        format!("{} {} * * *", probe.minute, probe.hour)
    };
    (calendar, first, next)
}

fn send_calendar_input(stack: &WorkStack, member: &Tenant, path: &str, input: &Value) {
    let bytes = serde_json::to_vec(input).expect("input");
    stack.node.put(member, path, &bytes).ok();
}

fn bind_previous_result(value: &mut Value, hash: &str) {
    match value {
        Value::String(s) if s == "$result_sha256" => hash.clone_into(s),
        Value::Array(items) => items.iter_mut().for_each(|v| bind_previous_result(v, hash)),
        Value::Object(items) => items
            .values_mut()
            .for_each(|v| bind_previous_result(v, hash)),
        _ => {}
    }
}

fn check_external_calendar(kind: &Cadence) {
    let (image, mut manifest, mut probe) = calendar_fixture();
    let mut stack =
        WorkStack::fresh_with_clock(vec![image], &[], &crate::support::now_secs().to_string());
    manifest["image_id"] = Value::String(image_id("calendar"));
    let app = stack.approve(&manifest);
    let member = stack.member("calendar-user", b"example");
    let other = stack.member("calendar-other", b"private");
    let input = manifest["containers"][0]["path"]
        .as_str()
        .expect("input folder");
    let output = manifest["containers"][1]["path"]
        .as_str()
        .expect("output folder");
    stack
        .node
        .put(&member, &format!("{input}seed.txt"), b"seed")
        .ok();
    let (calendar, first, next) = probe_schedule(kind, &probe, stack.pinned_clock() / 60);
    let id = installation_of(&stack.install(
        &member,
        &app,
        &[
            "--calendar",
            &calendar,
            "--tz",
            "UTC",
            "--missed",
            "run-latest",
        ],
    ));
    expand_calendar_values(&mut probe.input, first, next, &id);
    let target = format!("{input}{id}.json");
    send_calendar_input(&stack, &member, &target, &probe.input);
    assert_eq!(
        stack.jobs(&member, &id),
        Vec::<Value>::new(),
        "no jobs at installation"
    );
    let count = match kind {
        Cadence::Once => 1,
        Cadence::Recurring => 2,
    };
    for (period, checks) in [(first, probe.first), (next, probe.next)]
        .into_iter()
        .take(count)
    {
        let job = run_calendar_occurrence(&mut stack, &id, period);
        let resource = member.pod(&format!("{output}{id}.json"));
        let data = stack.node.get(&member, &resource).expect("read job result");
        assert_eq!(
            job.scheduled_for().expect("calendar").as_secs(),
            period * 60,
            "calendar time"
        );
        assert_eq!(
            job.result_resource(),
            Some(resource.as_str()),
            "reported path"
        );
        assert_eq!(
            job.result_length(),
            Some(u64::try_from(data.len()).expect("result length")),
            "reported length"
        );
        assert_eq!(
            job.result_sha256(),
            Some(Sha256::digest(&data).into()),
            "reported hash"
        );
        assert!(
            stack.node.get(&other, &resource).is_err(),
            "other member read the private allocation"
        );
        let result: Value = serde_json::from_slice(&data).expect("result JSON");
        assert!(!checks.is_empty(), "missing result expectations");
        for (pointer, mut expected) in checks {
            expand_calendar_values(&mut expected, first, next, &id);
            assert_eq!(
                result.pointer(&pointer),
                Some(&expected),
                "{pointer}: {result}"
            );
        }
        check_calendar_replay(&stack, &member, &id, period, &job);
        if count == 2 && period == first {
            if let Some(mut renewal) = probe.next_input.take() {
                expand_calendar_values(&mut renewal, first, next, &id);
                bind_previous_result(&mut renewal, &hex::encode(Sha256::digest(&data)));
                send_calendar_input(&stack, &member, &target, &renewal);
            }
        }
    }
    let store = stratum_store::Store::open_read_only(stack.node.dirs.state.join("stratum.db"))
        .expect("read store");
    assert_eq!(
        store.jobs_of(&id).expect("jobs").len(),
        count,
        "only the expected occurrences should have run"
    );
}

fn run_calendar_occurrence(stack: &mut WorkStack, id: &str, period: u64) -> stratum_store::Job {
    use crate::support::work::Part;
    let after = period * 60 + 1;
    // Queue while the runner is offline. The signer uses real time and
    // accepts windows at most one day ahead. Advance only the scheduler
    // and return to wall time before allowing a claim.
    stack.stop(Part::Runner);
    stack.set_clock(&after.to_string());
    stack.wait_store_job(id, period, JOB, |job| {
        job.state() == stratum_store::JobState::Pending
    });
    let wall = crate::support::now_secs();
    stack.set_clock(&wall.to_string());
    stack.start(Part::Runner);
    let job = stack.wait_store_job(id, period, JOB, |job| {
        job.state() == stratum_store::JobState::Succeeded
    });
    assert_eq!(
        stack.audited("job.succeeded", job.id()),
        1,
        "one success per job"
    );
    job
}

fn check_calendar_replay(
    stack: &WorkStack,
    member: &Tenant,
    id: &str,
    period: u64,
    job: &stratum_store::Job,
) {
    let request = serde_json::json!({"operation_id":format!("repeat-{}",crate::support::random_hex16()),"period":period}).to_string();
    let (status, again) = stack.tenant_signed_at(
        member,
        "POST",
        &format!("/api/v1/installations/{id}/run"),
        Some(request.as_bytes()),
        stack.pinned_clock(),
    );
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["job"], job.id(), "{again}");
    assert_eq!(again["state"], "succeeded", "{again}");
}

fn calendar_fixture() -> (JobImage, Value, CalendarProbe) {
    let directory = std::path::PathBuf::from(
        std::env::var_os("STRATUM_TEST_JOB_DIR").expect("STRATUM_TEST_JOB_DIR"),
    )
    .canonicalize()
    .expect("job directory");
    let manifest: Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("job manifest"),
    )
    .expect("manifest JSON");
    let probe: CalendarProbe = serde_json::from_slice(
        &std::fs::read(std::env::var_os("STRATUM_TEST_JOB_PROBE").expect("STRATUM_TEST_JOB_PROBE"))
            .expect("fixture"),
    )
    .expect("calendar probe JSON");
    assert!(probe.hour < 24 && probe.minute < 60, "invalid UTC time");
    assert_eq!(manifest["profile"], "job", "finite job required");
    assert_eq!(
        manifest["workspace"], "none",
        "workspace access unsupported"
    );
    let image = JobImage::stand_in("calendar", &directory.join("worker"));
    (image, manifest, probe)
}
