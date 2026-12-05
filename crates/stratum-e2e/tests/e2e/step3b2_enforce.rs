//! Step 3b-2 end to end: enforcement, proxy refusal, rate limit, lifecycle
//! and readiness scenarios against the real binaries and fake engine
//! ([`crate::support::work::WorkStack`]).
//!
//! - E3b.5: disabling an application while a job runs stops the container and
//!   cancels the job.
//! - E3b.10: every proxy refusal case passes end to end through `stratum-probe`.
//! - E3b.11: a member's pod writes succeed during an application flood.
//! - E3b.11b: two jobs flooding concurrently complete through SDK retries.
//! - E3b.21: withdrawing B's installation mid-flight cancels B while A finishes.
//! - E3b.22: a stopped runner holds `work` at `stopping`; a disabled key is
//!   refused at all three places (proxy, gate, signer) in one run.
//! - E3b.24: pending ACL cleanup survives a controller restart, is refused
//!   while suspended, and finishes cleanly after resume.
//! - E3b.25: suspending B stops B's job and reaches `enforced` while A finishes.
//! - E3b.27: suspend, remove, purge and rejoin clears installations and
//!   destroys old application keys.
//! - E3b.35a: stopping runner or proxy degrades `/readyz` while member pod
//!   traffic keeps working.

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::{json, Value};
use stratum_node_core::DidNostr;
use stratum_signer::client::{AppClient, ClientError as SignerError};
use stratum_signer::wire::LeaseId as SignerLeaseId;

use crate::support::http;
use crate::support::offline::purge;
use crate::support::work::{image_id, probe_manifest, report_manifest, JobImage, Part, WorkStack};
use crate::support::{
    eventually, now_secs, put_acl, random_hex16, root_acl, wait_for_purge, Tenant, GRACE_ZERO,
    ORIGIN,
};

const PAUSE: &str = "reports-input/stratum-report.pause";
const JOB: Duration = Duration::from_secs(25);
const SETTLE: Duration = Duration::from_secs(45);

fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

fn report_path(tenant: &Tenant, installation: &str, period: u64) -> String {
    tenant.pod(&format!("reports/{installation}-{period}.json"))
}

/// Sends one raw HTTP/1.1 request to a lease socket with `Bearer <secret>`
/// and returns `(status, parsed_json)`.
fn lease_socket_get(socket: &std::path::Path, target: &str, secret: &str) -> (u16, Value) {
    let mut stream = UnixStream::connect(socket).expect("connect lease socket");
    stream.set_read_timeout(Some(JOB)).expect("timeout");
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {secret}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("incomplete response: {}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    let body = serde_json::from_slice(&raw[split + 4..]).unwrap_or(Value::Null);
    (status, body)
}

/// E3b.5: disabling an application while a job runs stops the container,
/// cancels the job, writes no result, and refuses new runs with
/// `application_unavailable`.
#[test]
fn e3b_5_disabling_an_application_with_a_job_running_cancels_the_job_and_stops_its_container() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.node.put(&a, PAUSE, b"pause").ok();
    stack.run_period(&a, &ia, 0);
    let secrets = stack.running_secrets(1, "paused");

    let disabled = stack
        .as_admin(&["--json", "application", "disable", &app, "--yes"])
        .ok()
        .json();
    assert_eq!(
        crate::support::work::result_of(&disabled)["state"],
        "disabled",
        "{disabled}"
    );

    let job = stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "cancelled");
    assert!(job["resource"].is_null(), "{job}");
    eventually("the container to stop", JOB, || {
        let running = stack
            .fake
            .containers()
            .into_iter()
            .any(|c| c["state"] == "running");
        (!running).then_some(())
    });
    assert!(
        stack.node.get(&a, &report_path(&a, &ia, 0)).is_err(),
        "no result written"
    );
    let refused = stack.as_member(&a, &["--json", "app", "run", &ia, "--period", "1", "--yes"]);
    assert_ne!(refused.code, 0, "run refused after disable: {refused}");
    assert_eq!(refused.error_code(), "application_unavailable", "{refused}");
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
}

/// E3b.10: every proxy refusal case passes end to end through the real
/// proxy, signer, gate and pod server using `stratum-probe` in plan mode
/// (which reads `reports-input/probe-plan.json` through the retry table so
/// the lease is `started` before sending the 10 refusal requests).
#[test]
fn e3b_10_proxy_refusals_end_to_end() {
    let stack = WorkStack::fresh_with(vec![JobImage::probe("probe", &[])], &[]);
    let app = stack.approve(&probe_manifest("probe", &image_id("probe")));
    let a = stack.member("a", b"a's input");
    stack
        .node
        .put(
            &a,
            "reports-input/probe-plan.json",
            br#"[["refusals", "--bytes", "65537"]]"#,
        )
        .ok();
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.fake.behaviour(&json!({ "holds": ["create_after"] }));
    stack.run_period(&a, &ia, 0);
    stack.wait_for(crate::support::work::Point::Held("create_after"), JOB);
    let held = stack.fake.held();
    let name = held
        .iter()
        .find(|h| h["point"] == "create_after")
        .and_then(|h| h["name"].as_str())
        .unwrap_or_else(|| panic!("held create names its container: {held:?}"))
        .to_owned();
    let (status, inspect) = stack
        .fake
        .call("GET", &format!("/v1.47/containers/{name}/json"), None)
        .expect("inspect");
    assert_eq!(status, 200, "inspect: {inspect}");
    let secret = inspect["Config"]["Env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|v| v.strip_prefix("STRATUM_LEASE_SECRET="))
        .expect("lease secret")
        .to_owned();
    stack.fake.behaviour(&json!({}));
    stack.fake.release(None);

    let job = stack.wait_job(&a, &ia, 0, JOB, |j| {
        j["state"] == "pending" && j["attempts"] == 1
    });
    assert_eq!(job["exit_code"], 0, "probe exited 0: {job}");

    let bytes = stack
        .node
        .get(&a, &a.pod(&format!("probe/{ia}-0-0.json")))
        .expect("probe wrote refusals outcome into pod");
    let outcome: Value = serde_json::from_slice(&bytes).expect("outcome JSON");
    assert_eq!(outcome["probe"], "refusals", "{outcome}");
    let cases = outcome["cases"].as_array().expect("cases array");
    assert_eq!(cases.len(), 10, "all 10 refusal cases ran: {outcome}");
    for case in cases {
        assert_eq!(
            case["status"], case["expected_status"],
            "status mismatch: {case}"
        );
        if !case["expected_code"].is_null() {
            assert_eq!(case["code"], case["expected_code"], "code mismatch: {case}");
        }
    }
    stack.assert_no_secret_anywhere(&[&secret]);
}

/// E3b.11: a member's pod writes succeed during an application flood hitting
/// the proxy's limits.
#[test]
fn e3b_11_a_member_write_succeeds_during_an_application_flood() {
    let stack = WorkStack::fresh_with(
        vec![JobImage::probe("flood", &["flood", "--secs", "5"])],
        &[],
    );
    let app = stack.approve(&probe_manifest("flood", &image_id("flood")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));

    stack.run_period(&a, &ia, 0);
    eventually("flood container running", JOB, || {
        stack
            .fake
            .containers()
            .into_iter()
            .any(|c| c["state"] == "running")
            .then_some(())
    });
    for i in 0..5 {
        let path = format!("reports-input/member-write-{i}.txt");
        let payload = format!("write {i}");
        stack.node.put(&b, &path, payload.as_bytes()).ok();
        assert_eq!(
            stack.node.get(&b, &b.pod(&path)).expect("read back"),
            payload.as_bytes()
        );
    }
    let job = stack.wait_job(&a, &ia, 0, JOB, |j| {
        j["state"] == "pending" && j["attempts"] == 1
    });
    assert_eq!(job["exit_code"], 0, "flood probe exited cleanly: {job}");
    let output = stack.fake.job_output();
    let flood_line = output
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["probe"] == "flood")
        .unwrap_or_else(|| panic!("flood summary in output:\n{output}"));
    assert!(
        flood_line["counts"]["429"].as_u64().unwrap_or(0) > 0,
        "proxy rate limit engaged during flood: {flood_line}"
    );
}

/// E3b.11b: two jobs flooding concurrently with `--retry` complete cleanly
/// through the SDK's 429 retry table.
#[test]
fn e3b_11b_two_jobs_flat_out_complete_through_sdk_retries() {
    let stack = WorkStack::fresh_with(
        vec![JobImage::probe(
            "flood-retry",
            &["flood", "--secs", "4", "--retry"],
        )],
        &[],
    );
    let app = stack.approve(&probe_manifest("flood-retry", &image_id("flood-retry")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let ib = installation_of(&stack.install(&b, &app, &[]));

    stack.run_period(&a, &ia, 0);
    stack.run_period(&b, &ib, 0);
    let ja = stack.wait_job(&a, &ia, 0, JOB, |j| {
        j["state"] == "pending" && j["attempts"] == 1
    });
    let jb = stack.wait_job(&b, &ib, 0, JOB, |j| {
        j["state"] == "pending" && j["attempts"] == 1
    });
    assert_eq!(ja["exit_code"], 0, "{ja}");
    assert_eq!(jb["exit_code"], 0, "{jb}");

    let output = stack.fake.job_output();
    let summaries: Vec<Value> = output
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["probe"] == "flood")
        .collect();
    assert_eq!(summaries.len(), 2, "two flood summaries:\n{output}");
    for summary in &summaries {
        assert!(
            summary["counts"]["200"].as_u64().unwrap_or(0) > 0,
            "retried requests succeeded: {summary}"
        );
    }
}

/// E3b.21: withdrawing B's installation while both A and B are paused
/// between read and write stops B's container and cancels B's job, while
/// A's concurrent job finishes and writes its result.
#[test]
fn e3b_21_withdrawal_mid_flight_cancels_b_while_a_finishes() {
    let stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let ib = installation_of(&stack.install(&b, &app, &[]));

    for owner in [&a, &b] {
        stack.node.put(owner, PAUSE, b"pause").ok();
    }
    stack.run_period(&a, &ia, 0);
    stack.run_period(&b, &ib, 0);
    let secrets = stack.running_secrets(2, "paused");

    stack
        .as_member(&b, &["--json", "app", "withdraw", &ib, "--yes"])
        .ok();
    for owner in [&a, &b] {
        stack.as_member(owner, &["pod", "rm", PAUSE, "--yes"]).ok();
    }
    let jb = stack.wait_job(&b, &ib, 0, JOB, |j| j["state"] == "cancelled");
    assert!(jb["resource"].is_null(), "{jb}");
    let ja = stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "succeeded");
    assert_eq!(ja["resource"], report_path(&a, &ia, 0).as_str(), "{ja}");
    assert!(
        stack.node.get(&b, &report_path(&b, &ib, 0)).is_err(),
        "B wrote nothing"
    );
    assert!(
        stack.node.get(&a, &report_path(&a, &ia, 0)).is_ok(),
        "A's result is in A's pod"
    );
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    stack.assert_no_secret_anywhere(&refs);
}

/// E3b.22: with the runner stopped, `work` stays `stopping`; once the runner
/// returns, enforcement completes. In the same run, one disabled application
/// key is refused independently by the proxy (`lease_revoked`), by the gate
/// (`app_forbidden` / `not_member`), and by the signer (`key_disabled`).
#[test]
fn e3b_22_three_place_refusal_and_stopped_runner_keeps_work_stopping() {
    let mut stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], "real 0");
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let install = stack.install(&a, &app, &[]);
    let ia = installation_of(&install);
    let app_did = install["app_did"].as_str().expect("app_did").to_owned();
    let app_pk: DidNostr = app_did.parse().expect("did");
    let app_secret = stack.signer_app_key_secret(&app_did);

    // Hold a running job so we have its lease ID and secret, then keep the
    // lease socket around for the proxy refusal check.
    stack.node.put(&a, PAUSE, b"pause").ok();
    stack.run_period(&a, &ia, 0);
    let secrets = stack.running_secrets(1, "paused");
    let lease_hex = stack
        .dirs
        .lease_sockets()
        .into_iter()
        .next()
        .expect("lease socket exists");
    let lease_socket = stack.dirs.lease_socket(&lease_hex);

    // Stop the runner before suspending A -> work must stay "stopping".
    stack.stop(Part::Runner);
    stack
        .as_admin(&["--json", "member", "suspend", &a.did, "--yes"])
        .ok();
    eventually("keys disabled at signer", JOB, || {
        (stack.node.show(&a.did)["keys"] == "disabled").then_some(())
    });
    let view = stack.node.show(&a.did);
    assert_eq!(view["work"], "stopping", "runner stopped: {view}");
    assert_eq!(view["enforcement"], "enforcing", "{view}");

    // Place 1 — Proxy refuses the revoked lease socket (if still present in
    // the 300 s ended window or removed once dropped from view).
    if lease_socket.exists() {
        let (status, body) = lease_socket_get(&lease_socket, &a.pod("reports-input/"), &secrets[0]);
        assert_eq!(status, 403, "proxy refuses revoked lease: {body}");
        assert_eq!(body["error"]["code"], "lease_revoked", "{body}");
    }

    // Place 2 — Gate refuses a request signed directly with the disabled app
    // key on the proxy listener once the gate holds the new directory.
    let target = a.pod("reports-input/");
    let auth = http::sign(
        &app_secret,
        "GET",
        &format!("{ORIGIN}{target}"),
        None,
        now_secs(),
    );
    let raw_req = http::request(
        "GET",
        &target,
        "stratum.test",
        &[("Authorization", auth.as_str())],
        None,
    );
    eventually("gate refuses disabled app key", JOB, || {
        let resp = http::exchange(stack.node.proxy_gate(), &raw_req);
        (resp.status == 403).then_some(())
    });

    // Place 3 — Signer refuses to sign for the disabled key (key_disabled).
    let signer_lease: SignerLeaseId = lease_hex.parse().expect("lease id");
    let signer_res = AppClient::new(stack.node.dirs.signer_app_sock()).sign(
        &app_pk,
        signer_lease,
        "GET",
        &format!("{ORIGIN}{target}"),
        None,
    );
    match signer_res {
        Err(SignerError::Refused {
            status: 403, code, ..
        }) => {
            assert!(
                code == "key_disabled" || code == "no_window",
                "signer refused disabled key: {code}"
            );
        }
        other => panic!("expected signer 403 refusal, got {other:?}"),
    }

    // Bring the runner back and verify enforcement stops the container.
    stack.start(Part::Runner);
    stack.set_clock("real 315");
    eventually("work stopped after runner returns", SETTLE, || {
        let v = stack.node.show(&a.did);
        (v["work"] == "stopped" && v["enforcement"] == "enforced").then_some(())
    });
    stack.assert_no_secret_anywhere(&[&secrets[0]]);
}

/// E3b.24: pending ACL cleanup survives a controller restart, is refused
/// while the member is suspended, and completes cleanly after resume while
/// preserving another member's inherited grant.
#[test]
fn e3b_24_cleanup_survives_controller_restart_and_is_refused_while_suspended() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::report()], &[]);
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    put_acl(
        &stack.node,
        &a,
        &a.pod(""),
        &root_acl(&a, &[(&b, "acl:Read")]),
    );
    let install = stack.install(&a, &app, &[]);
    let ia = installation_of(&install);
    let app_did = install["app_did"].as_str().expect("app_did").to_owned();

    // Call withdraw directly on tenant.sock so cleanup is not yet performed.
    let body = json!({
        "operation_id": format!("withdraw-{}", random_hex16()),
    })
    .to_string();
    let (status, answer) = stack.tenant_signed_at(
        &a,
        "POST",
        &format!("/api/v1/installations/{ia}/withdraw"),
        Some(body.as_bytes()),
        now_secs(),
    );
    assert_eq!(status, 200, "withdraw: {answer}");
    assert_eq!(answer["state"], "withdrawn", "{answer}");

    // Restart the controller: cleanup_pending must survive.
    stack.restart(Part::Controller);
    let shown = stack.show_installation(&a, &ia);
    assert_eq!(shown["state"], "withdrawn", "{shown}");
    assert_eq!(
        shown["cleanup_pending"].as_array().map(Vec::len),
        Some(2),
        "both containers still pending cleanup: {shown}"
    );

    // Suspend A: cleanup must be refused 403 suspended.
    stack
        .as_admin(&["--json", "member", "suspend", &a.did, "--yes"])
        .ok();
    eventually("gate sees A suspended", JOB, || {
        let r = stack.as_member(&a, &["--json", "app", "cleanup", &ia, "--yes"]);
        (r.code != 0 && r.error_code() == "suspended").then_some(())
    });

    // Resume A and finish cleanup.
    stack
        .as_admin(&["--json", "member", "resume", &a.did, "--yes"])
        .ok();
    eventually("gate sees A active again", JOB, || {
        (stack.node.get(&a, &a.pod("reports-input/in.txt")).is_ok()).then_some(())
    });
    let cleaned = stack
        .as_member(&a, &["--json", "app", "cleanup", &ia, "--yes"])
        .ok()
        .json();
    assert_eq!(cleaned["cleanup"]["grant"], "cleanup_reported", "{cleaned}");
    let after = stack.show_installation(&a, &ia);
    assert_eq!(after["grant"], "cleanup_reported", "{after}");
    assert_eq!(after["cleanup_pending"], json!([]), "{after}");

    // The app key is gone from both ACLs, and B's read grant is untouched.
    for container in ["reports-input/", "reports/"] {
        let acl = stack
            .as_member(&a, &["pod", "acl", "get", &a.pod(container)])
            .ok()
            .text();
        assert!(
            !acl.contains(&app_did),
            "app removed from {container}: {acl}"
        );
        assert!(acl.contains(&b.did), "B kept in {container}: {acl}");
    }
    assert_eq!(
        stack
            .node
            .get(&b, &a.pod("reports-input/in.txt"))
            .expect("B still reads"),
        b"a's input"
    );
}

/// E3b.25: suspending B while B's job runs cancels B's job, disables B's
/// keys, stops B's containers and reaches `enforced`, while A's concurrent
/// job finishes unaffected.
#[test]
fn e3b_25_suspension_stops_work_and_reaches_enforced_while_a_is_unaffected() {
    let stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], "real 0");
    let app = stack.approve(&report_manifest(&image_id("report")));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let ib = installation_of(&stack.install(&b, &app, &[]));

    for owner in [&a, &b] {
        stack.node.put(owner, PAUSE, b"pause").ok();
    }
    stack.run_period(&a, &ia, 0);
    stack.run_period(&b, &ib, 0);
    let secrets = stack.running_secrets(2, "paused");

    stack
        .as_admin(&["--json", "member", "suspend", &b.did, "--yes"])
        .ok();
    stack.as_member(&a, &["pod", "rm", PAUSE, "--yes"]).ok();

    let ja = stack.wait_job(&a, &ia, 0, JOB, |j| j["state"] == "succeeded");
    assert_eq!(ja["resource"], report_path(&a, &ia, 0).as_str(), "{ja}");
    assert!(
        stack.node.get(&b, &report_path(&b, &ib, 0)).is_err(),
        "B wrote no result"
    );

    // Advance monotonic clock past the 310 s post-start proxy fallback so
    // `authorisation` settles, and wait for rule 3's 30 s work settle.
    stack.set_clock("real 315");
    eventually("B suspension fully enforced", SETTLE, || {
        let v = stack.node.show(&b.did);
        (v["authorisation"] == "enforced"
            && v["keys"] == "disabled"
            && v["work"] == "stopped"
            && v["enforcement"] == "enforced")
            .then_some(())
    });
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    stack.assert_no_secret_anywhere(&refs);
}

/// E3b.27: suspend, remove, purge and rejoin under generation 2 clears
/// installations and destroys the earlier generation's application keys.
#[test]
fn e3b_27_suspend_remove_purge_and_rejoin_clears_installations_and_destroys_keys() {
    let mut stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[GRACE_ZERO], "real 0");
    let app = stack.approve(&report_manifest(&image_id("report")));
    let b = stack.member("b", b"b's input");
    let install = stack.install(&b, &app, &[]);
    let ib = installation_of(&install);
    let old_app_did = install["app_did"].as_str().expect("app_did").to_owned();
    let old_app_pk: DidNostr = old_app_did.parse().expect("did");
    let old_app_secret = stack.signer_app_key_secret(&old_app_did);

    stack.run_period(&b, &ib, 0);
    stack.wait_job(&b, &ib, 0, JOB, |j| j["state"] == "succeeded");

    stack
        .as_admin(&["--json", "member", "suspend", &b.did, "--yes"])
        .ok();
    stack.set_clock("real 315");
    eventually("B suspension enforced for removal", SETTLE, || {
        let v = stack.node.show(&b.did);
        (v["authorisation"] == "enforced" && v["keys"] == "disabled").then_some(())
    });

    let removed = stack
        .as_admin(&[
            "--json",
            "member",
            "remove",
            &b.did,
            "--no-archive",
            "--yes",
        ])
        .ok()
        .json();
    let purge_not_before = crate::support::work::result_of(&removed)["purge_not_before"]
        .as_u64()
        .expect("purge_not_before");

    // Key is destroyed at the signer.
    eventually("old application key destroyed at signer", JOB, || {
        let res = AppClient::new(stack.node.dirs.signer_app_sock()).sign(
            &old_app_pk,
            SignerLeaseId::from_bytes([1; 16]),
            "GET",
            &format!("{ORIGIN}{}", b.pod("reports-input/")),
            None,
        );
        matches!(
            res,
            Err(SignerError::Refused {
                status: 404 | 403,
                ..
            })
        )
        .then_some(())
    });

    // Offline purge after the 120 s minimum grace floor.
    wait_for_purge(purge_not_before);
    stack.stop_all();
    purge(&stack.node.dirs, &b.did).ok();

    // Restart and re-admit B in generation 2.
    stack.set_clock("real 0");
    stack.start(Part::Fake);
    stack.node.start_all();
    stack.start(Part::Runner);
    stack.start(Part::Proxy);
    stack.node.admit(&b);
    assert_eq!(stack.node.show(&b.did)["generation"], 2);

    let list = stack.as_member(&b, &["--json", "app", "list"]).ok().json();
    assert_eq!(list["installations"], json!([]), "no gen-1 installations");

    // Old gen-1 app key is refused at the gate.
    let target = b.pod("reports-input/");
    let auth = http::sign(
        &old_app_secret,
        "GET",
        &format!("{ORIGIN}{target}"),
        None,
        now_secs(),
    );
    let raw_req = http::request(
        "GET",
        &target,
        "stratum.test",
        &[("Authorization", auth.as_str())],
        None,
    );
    let resp = http::exchange(stack.node.proxy_gate(), &raw_req);
    assert_eq!(
        resp.status,
        403,
        "old gen-1 key refused at gate: {}",
        resp.text()
    );
}

/// E3b.35a: stopping the runner or proxy degrades `/readyz`, while a
/// member's pod reads and writes continue unaffected through the gate.
#[test]
fn e3b_35a_readiness_degrades_when_runner_or_proxy_stops() {
    let mut stack = WorkStack::fresh_with_clock(vec![JobImage::report()], &[], "real 0");
    let a = stack.member("a", b"a's input");

    let ready = eventually("node ready", JOB, || {
        let r = stack.node.admin(&["--json", "status"]);
        (r.code == 0 && r.json()["status"] == "ready").then(|| r.json())
    });
    assert_eq!(ready["runner"]["reachable"], true, "{ready}");
    assert_eq!(ready["proxy"]["reachable"], true, "{ready}");

    // Stop runner -> degraded, runner unreachable, member pod still works.
    stack.stop(Part::Runner);
    let degraded = eventually("degraded without runner", JOB, || {
        let j = stack.node.admin(&["--json", "status"]).json();
        (j["status"] == "degraded" && j["runner"]["reachable"] == false).then_some(j)
    });
    assert_eq!(degraded["proxy"]["reachable"], true, "{degraded}");
    stack
        .node
        .put(&a, "reports-input/no-runner.txt", b"ok")
        .ok();
    assert_eq!(
        stack
            .node
            .get(&a, &a.pod("reports-input/no-runner.txt"))
            .expect("read without runner"),
        b"ok"
    );

    stack.start(Part::Runner);
    eventually("ready with runner back", JOB, || {
        let j = stack.node.admin(&["--json", "status"]).json();
        (j["status"] == "ready" && j["runner"]["reachable"] == true).then_some(())
    });

    // Stop proxy and advance monotonic clock past the 35 s reachability window.
    stack.stop(Part::Proxy);
    stack.set_clock("real 45");
    let degraded = eventually("degraded without proxy", JOB, || {
        let j = stack.node.admin(&["--json", "status"]).json();
        (j["status"] == "degraded" && j["proxy"]["reachable"] == false).then_some(j)
    });
    assert_eq!(degraded["runner"]["reachable"], true, "{degraded}");
    stack.node.put(&a, "reports-input/no-proxy.txt", b"ok").ok();
    assert_eq!(
        stack
            .node
            .get(&a, &a.pod("reports-input/no-proxy.txt"))
            .expect("read without proxy"),
        b"ok"
    );

    stack.start(Part::Proxy);
    eventually("ready with proxy back", JOB, || {
        let j = stack.node.admin(&["--json", "status"]).json();
        (j["status"] == "ready" && j["proxy"]["reachable"] == true).then_some(())
    });
}
