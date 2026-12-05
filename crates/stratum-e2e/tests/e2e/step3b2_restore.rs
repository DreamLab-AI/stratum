//! Step 3b-2 end to end: restore (E3b.4a) and crash-recovery kill points
//! (E3b.18) against the real binaries and fake engine
//! ([`crate::support::work::WorkStack`]).
//!
//! - E3b.4a: backup and restore with two installations (one withdrawn); keys
//!   come back disabled with reason `restore`; only the owner's `resume` on
//!   the active installation re-enables it; the withdrawn installation and
//!   the administrator are refused.
//! - E3b.18: crash at each named kill point (controller after lease socket,
//!   controller after runner start, runner with a container running, tenant
//!   daemon restart, proxy restart, signer restart, controller after result
//!   PUT before report) recovers to one durable result resource and one
//!   `job.succeeded` audit record, with no secret leaked (E3b.30).

use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::support::offline::{only_backup, pq_identity, restore};
use crate::support::work::{image_id, report_manifest, JobImage, Part, Point, WorkStack};
use crate::support::{eventually, exit, now_secs, Tenant};

const PAUSE: &str = "reports-input/stratum-report.pause";
const JOB: Duration = Duration::from_secs(30);

fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

fn report_path(tenant: &Tenant, installation: &str, period: u64) -> String {
    tenant.pod(&format!("reports/{installation}-{period}.json"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Asserts E3b.18's post-recovery invariant: exactly one durable result
/// resource for `(installation, period)` with matching hash, length and
/// listing hash, and exactly one `job.succeeded` audit record.
fn assert_one_durable_result(
    stack: &WorkStack,
    owner: &Tenant,
    installation: &str,
    period: u64,
    job_id: &str,
    listing: &[u8],
) -> Vec<u8> {
    let resource = report_path(owner, installation, period);
    let bytes = stack
        .node
        .get(owner, &resource)
        .expect("member reads recovered result");
    let body: Value = serde_json::from_slice(&bytes).expect("result JSON");
    assert_eq!(body["installation"], installation, "{body}");
    assert_eq!(body["period"], period, "{body}");
    assert_eq!(
        body["listing_sha256"],
        sha256_hex(listing).as_str(),
        "listing hash matches: {body}"
    );
    assert_eq!(
        stack.audited("job.succeeded", job_id),
        1,
        "exactly one job.succeeded for {job_id}"
    );
    let files: Vec<String> = crate::support::tree(&stack.node.dirs.pods)
        .into_iter()
        .filter(|(path, size)| {
            size.is_some() && path.ends_with(&format!("/reports/{installation}-{period}.json"))
        })
        .map(|(path, _)| path)
        .collect();
    assert_eq!(files.len(), 1, "one result file on disk: {files:?}");
    bytes
}

/// E3b.4a: backup and restore with two installations (one active, one
/// withdrawn). `verify-restore` prints both installations with disabled
/// keys; after restore neither key is enabled until the owner resumes the
/// active one; resuming the withdrawn one and resuming as the administrator
/// are refused; after the owner resumes the active one, a job runs and
/// succeeds.
#[test]
fn e3b_4a_restore_keeps_keys_disabled_until_owner_resumes_active_only() {
    let (identity, recipient) = pq_identity();
    let recipients = format!("backup.age_recipients={recipient}");
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[&recipients]);
    stack.node.set_signer_recipients(&[&recipient]);

    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's restored input");
    let active_inst = installation_of(&stack.install(&a, &app, &[]));
    let withdrawn_inst = installation_of(&stack.install(&a, &app, &[]));
    stack
        .as_member(&a, &["--json", "app", "withdraw", &withdrawn_inst, "--yes"])
        .ok();

    stack.node.wait_gate_untainted();
    stack.as_admin(&["--json", "backup"]).ok();
    let backup = only_backup(&stack.node.dirs.backups);
    let node_did = stack.node.node_did.clone();
    let old_admin_key = stack.node.admin_key.clone();
    stack.stop_all();

    let restored = restore(&backup, &identity, &node_did);
    assert!(
        restored.verify.stdout.contains(&active_inst),
        "verify-restore prints active installation:\n{}",
        restored.verify
    );
    assert!(
        restored.verify.stdout.contains("reasons restore"),
        "verify-restore reports restore disable reason:\n{}",
        restored.verify
    );

    let new_admin_key = restored.dirs.work.join("admin.nsec");
    std::fs::copy(&old_admin_key, &new_admin_key).expect("copy admin key");
    let restored_stack =
        WorkStack::on_restored(restored.dirs, new_admin_key, vec![JobImage::report()], None);

    // Active installation comes back with key disabled for `restore`.
    let before = restored_stack.show_installation(&a, &active_inst);
    assert_eq!(before["state"], "active", "{before}");
    assert_eq!(
        before["key_reasons"],
        serde_json::json!(["restore"]),
        "{before}"
    );

    // Withdrawn installation cannot be resumed.
    let bad_withdrawn =
        restored_stack.as_member(&a, &["--json", "app", "resume", &withdrawn_inst, "--yes"]);
    assert_ne!(
        bad_withdrawn.code, 0,
        "withdrawn cannot resume: {bad_withdrawn}"
    );
    assert_eq!(bad_withdrawn.error_code(), "conflict", "{bad_withdrawn}");

    // Administrator cannot resume a member's installation.
    let bad_admin =
        restored_stack.as_admin_member(&["--json", "app", "resume", &active_inst, "--yes"]);
    assert_eq!(
        bad_admin.code,
        exit::FORBIDDEN,
        "admin refused: {bad_admin}"
    );

    // Owner resumes the active installation -> key re-enabled -> job succeeds.
    restored_stack
        .as_member(&a, &["--json", "app", "resume", &active_inst, "--yes"])
        .ok();
    let after = restored_stack.show_installation(&a, &active_inst);
    assert_eq!(after["key_reasons"], serde_json::json!([]), "{after}");

    let created = restored_stack.run_period(&a, &active_inst, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let job = restored_stack.wait_job(&a, &active_inst, 0, JOB, |j| j["state"] == "succeeded");
    assert_eq!(job["attempts"], 1, "{job}");
    let listing = restored_stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");
    let body = assert_one_durable_result(&restored_stack, &a, &active_inst, 0, &job_id, &listing);
    restored_stack.assert_no_secret_anywhere(&[]);
    restored_stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: controller killed as soon as the proxy holds the lease socket
/// recovers on restart to one durable result.
#[test]
fn e3b_18_controller_killed_after_lease_socket_recovers_to_one_result() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"kill-after-lease-socket");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    stack.kill_at(Part::Controller, Point::LeaseSocket(None), JOB);
    stack.start(Part::Controller);

    // After restart, reconcile expires the claimed lease (after the 30 s
    // post-start margin if no container started, or tracks the started one).
    stack.wait_job(&a, &ia, 0, Duration::from_secs(75), |j| {
        j["state"] == "succeeded"
    });
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: controller killed after runner start (held at `start_after`,
/// before `started` is recorded in the store) recovers on restart and
/// finishes to one durable result.
#[test]
fn e3b_18_controller_killed_after_runner_start_recovers_to_one_result() {
    let t0 = now_secs();
    let mut stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], &t0.to_string());
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"kill-after-start");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    stack.hold_starts();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    stack.wait_for(Point::Held("start_after"), JOB);
    let secret = stack.held_secret();
    stack.kill(Part::Controller);
    stack.start(Part::Controller);

    // Wait for either immediate completion or backoff-triggered retry on test clock.
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    let mut advanced = false;
    loop {
        let store = stratum_store::Store::open_read_only(stack.node.dirs.state.join("stratum.db"))
            .expect("store");
        let jobs = store.jobs_of(&ia).expect("jobs");
        if let Some(job) = jobs.into_iter().find(|j| j.period() == 0) {
            if job.state() == stratum_store::JobState::Succeeded {
                break;
            }
            if !advanced && job.state() == stratum_store::JobState::Pending {
                if let Some(next) = job.next_eligible_at() {
                    stack.set_clock(&(next.as_secs() + 1).to_string());
                    advanced = true;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job did not succeed after controller kill at start_after:\n{}",
            stack.all_logs()
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[&secret]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: runner killed and restarted while a job container is running
/// still lets the job finish cleanly to one durable result.
#[test]
fn e3b_18_runner_killed_with_container_running_finishes_to_one_result() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"kill-runner");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let secrets = stack.running_secrets(1, "paused");
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    stack.restart(Part::Runner);
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();
    stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "succeeded");
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: tenant daemon restart mid-job kills the container (exit 137);
/// after backoff on the test clock, attempt 2 runs and finishes to one
/// durable result.
#[test]
fn e3b_18_daemon_restart_mid_job_retries_to_one_result() {
    let t0 = now_secs();
    let stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], &t0.to_string());
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"daemon-restart");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let secrets = stack.running_secrets(1, "paused");

    let ended = stack.fake.daemon_restart();
    assert_eq!(ended.len(), 1, "one container killed by daemon restart");
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    let pending = stack.wait_store_job(&ia, 0, JOB, |j| {
        j.state() == stratum_store::JobState::Pending && j.attempts() == 1
    });
    assert_eq!(pending.exit_code(), Some(137), "killed with 137");
    let next = pending.next_eligible_at().expect("backoff").as_secs();
    stack.set_clock(&(next + 1).to_string());

    let done = stack.wait_store_job(&ia, 0, JOB, |j| {
        j.state() == stratum_store::JobState::Succeeded
    });
    assert_eq!(done.attempts(), 2);
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: proxy restarted while a job is paused rebinds the same lease
/// socket path; the job reconnects, writes its result and succeeds on
/// attempt 1.
#[test]
fn e3b_18_proxy_restarted_mid_job_reconnects_and_writes_one_result() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"proxy-restart");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let secrets = stack.running_secrets(1, "paused");
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    stack.restart(Part::Proxy);
    stack.wait_for(Point::LeaseSocket(None), JOB);
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();

    let job = stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "succeeded");
    assert_eq!(job["attempts"], 1, "{job}");
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: signer restarted while a job is paused drops its in-memory
/// window; the controller reopens the window on the new signer boot, the
/// job retries any transient `lease_starting`, and succeeds on attempt 1.
#[test]
fn e3b_18_signer_restarted_mid_job_reopens_window_and_writes_one_result() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"signer-restart");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let secrets = stack.running_secrets(1, "paused");
    let listing = stack
        .node
        .get(&a, &a.pod("reports-input/"))
        .expect("listing");

    stack.restart(Part::Signer);
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();

    let job = stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "succeeded");
    assert_eq!(job["attempts"], 1, "{job}");
    let body = assert_one_durable_result(&stack, &a, &ia, 0, &job_id, &listing);
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
    stack.assert_no_report_body_outside_pods(&[&body]);
}

/// E3b.18: controller killed after the job is paused; pause is removed so
/// attempt 1 writes its result into the pod (proxy's 300 s view lease is
/// still live) and then fails to report the result to the stopped
/// controller. After controller restart and backoff on the test clock,
/// attempt 2 hits 412 on PUT, runs the idempotency path, reports `existing`
/// without overwriting the resource, and settles with one `job.succeeded`.
#[test]
fn e3b_18_controller_killed_after_result_put_recovers_idempotently_to_one_result() {
    let t0 = now_secs();
    let mut stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], &t0.to_string());
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"crash-after-put");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    let created = stack.run_period(&a, &ia, 0);
    let job_id = created["job"].as_str().expect("job id").to_owned();
    let secrets = stack.running_secrets(1, "paused");

    // Kill controller while proxy still holds the live view, then unpause.
    stack.kill(Part::Controller);
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();

    // Wait for attempt 1 to write the result into the pod, then end the
    // container before it can deliver its retried result report.
    let result_file = stack
        .node
        .dirs
        .pods
        .join("pods")
        .join(&a.pk)
        .join("reports")
        .join(format!("{ia}-0.json"));
    eventually("attempt 1 writes result into pod", JOB, || {
        result_file.is_file().then_some(())
    });
    let first_bytes = std::fs::read(&result_file).expect("first result bytes");
    let first_body: Value = serde_json::from_slice(&first_bytes).expect("json");
    let _ = stack.fake.daemon_restart();

    // Restart controller: attempt 1 exited without a recorded result.
    stack.start(Part::Controller);
    let pending = stack.wait_store_job(&ia, 0, JOB, |j| {
        j.state() == stratum_store::JobState::Pending && j.attempts() == 1
    });
    let next = pending.next_eligible_at().expect("backoff").as_secs();
    stack.set_clock(&(next + 1).to_string());

    // Attempt 2 sees 412, verifies the existing resource and reports `existing`.
    let done = stack.wait_store_job(&ia, 0, JOB, |j| {
        j.state() == stratum_store::JobState::Succeeded
    });
    assert_eq!(done.attempts(), 2);
    assert_eq!(done.outcome(), Some(stratum_store::ResultKind::Existing));
    let after_bytes = std::fs::read(&result_file).expect("result after retry");
    assert_eq!(
        after_bytes, first_bytes,
        "retry never overwrote the durable resource"
    );
    assert_eq!(first_body["installation"], ia.as_str());
    assert_eq!(stack.audited("job.succeeded", &job_id), 1);
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
    stack.assert_no_report_body_outside_pods(&[&first_bytes]);
}
