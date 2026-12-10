//! Step 4f, slice 2, end to end: secrets held by the signer and released
//! per lease, with the real binaries (`stratumd`, `stratum-gate`,
//! `stratum-signer`, the pod server, `stratum-pod-proxy`, `stratum-runner`
//! on the fake engine) and the real client (`stratum app secret …`).
//!
//! The job is `stratum-probe` in plan mode with its `secret` step: it asks
//! the lease socket for a secret and prints the status, the length and the
//! SHA-256 of what came back, never the value.
//!
//! - SJ47, SJ51, SJ52, SJ56 to SJ59, SJ61 to SJ63: one installation, one
//!   job through three attempts on the test clock: unset (the job fails
//!   `secret_missing`, no lease, no container), set and released once,
//!   rotated and released again to the next lease, deleted.
//! - SJ48, SJ50, SJ68: undeclared names, another member's installation,
//!   stale requests, the routes that do not exist.
//! - SJ65: the signer's volume lost: the rows go `missing`, `secret.lost`
//!   is written, and a new value is set against the new recipient.

use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use stratum_store::{JobState, ResultKind};

use crate::support::work::{image_id, probe_manifest, JobImage, WorkStack};
use crate::support::{eventually, now_secs};

/// How long a job may take from its run to its result.
const JOB: Duration = Duration::from_secs(25);

const V1: &[u8] = b"s3cr3t-value-one-9f2c41";
const V2: &[u8] = b"s3cr3t-value-two-77ab0e";

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The probe's manifest, declaring `api_token` (required) and `extra`.
fn manifest(name: &str) -> Value {
    let mut manifest = probe_manifest(name, &image_id(name));
    manifest["secrets"] = json!([
        {"name": "api_token", "required": true, "description": "the report API"},
        {"name": "extra"}
    ]);
    manifest
}

/// Writes `value` to a file under the work directory and returns its path.
fn value_file(stack: &WorkStack, name: &str, value: &[u8]) -> String {
    let path = stack.dirs.root().join(name);
    std::fs::write(&path, value).expect("write the value");
    path.display().to_string()
}

/// The `secret` probe lines every container printed, in order.
fn secret_lines(stack: &WorkStack) -> Vec<Value> {
    stack
        .fake
        .job_output()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["probe"] == "secret")
        .collect()
}

fn installation_of(report: &Value) -> String {
    report["installation"]
        .as_str()
        .unwrap_or_else(|| panic!("an installation ID: {report}"))
        .to_owned()
}

/// `stratum app secret list` as `tenant`: the exit status and the JSON.
fn list(stack: &WorkStack, tenant: &crate::support::Tenant, installation: &str) -> (i32, Value) {
    let run = stack.as_member(tenant, &["--json", "app", "secret", "list", installation]);
    let code = run.code;
    (
        code,
        serde_json::from_str(&run.stdout).unwrap_or(Value::Null),
    )
}

fn state_of(listed: &Value, name: &str) -> String {
    listed["secrets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|secret| secret["name"] == name)
        .and_then(|secret| secret["state"].as_str())
        .unwrap_or_else(|| panic!("a state for {name}: {listed}"))
        .to_owned()
}

/// `stratum app secret set` from `file`, which is removed afterwards: a
/// value in the clear is on this machine only while the client reads it.
fn set(
    stack: &WorkStack,
    tenant: &crate::support::Tenant,
    installation: &str,
    name: &str,
    file: &str,
) {
    let run = stack.as_member(
        tenant,
        &[
            "--json",
            "app",
            "secret",
            "set",
            installation,
            name,
            "--node",
            &stack.node.node_did,
            "--file",
            file,
            "--yes",
        ],
    );
    std::fs::remove_file(file).expect("remove the value file");
    run.ok();
}

/// One installation, one job, three attempts on the test clock: the whole
/// life of a secret.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario walked in order: unset, set, released once, rotated, deleted"
)]
fn sj56_a_secret_is_set_released_once_per_lease_rotated_and_deleted() {
    let t0 = now_secs();
    let stack =
        WorkStack::fresh_with_clock(vec![JobImage::probe("keep", &[])], &[], &t0.to_string());
    let app = stack.approve(&manifest("keep"));
    let a = stack.member("a", b"a's input");
    stack
        .node
        .put(
            &a,
            "reports-input/probe-plan.json",
            br#"[["secret","--name","api_token"],["secret","--name","api_token"],["secret","--name","extra"],["secret","--name","other"]]"#,
        )
        .ok();
    let ia = installation_of(&stack.install(&a, &app, &[]));

    // Nothing is set: the client says so with exit 66, and a job that
    // requires the secret fails at once with no lease and no container.
    let (code, listed) = list(&stack, &a, &ia);
    assert_eq!(code, 66, "a required secret has no value: {listed}");
    assert_eq!(state_of(&listed, "api_token"), "unset");
    let created = stack.run_period(&a, &ia, 0);
    let first_job = created["job"].as_str().expect("a job").to_owned();
    let failed = stack.wait_store_job(&ia, 0, JOB, |job| job.state() == JobState::Failed);
    assert_eq!(failed.outcome(), Some(ResultKind::SecretMissing), "SJ61");
    assert_eq!(failed.attempts(), 0, "no attempt was made");
    assert_eq!(stack.audited("lease.claimed", &first_job), 0, "no lease");
    assert!(stack.fake.creates().is_empty(), "no container was created");
    assert_eq!(stack.audited("job.failed", &first_job), 1);

    // Set it. The list now says so and the client exits 0.
    let one = value_file(&stack, "v1", V1);
    set(&stack, &a, &ia, "api_token", &one);
    let (code, listed) = list(&stack, &a, &ia);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(state_of(&listed, "api_token"), "set");
    assert_eq!(state_of(&listed, "extra"), "unset");
    assert_eq!(stack.audited("secret.set", "api_token"), 1);
    // The listing carries no value and no ciphertext.
    assert!(!listed.to_string().contains("age-encryption"), "{listed}");

    // Period 1: attempt 1 asks four times.
    stack.run_period(&a, &ia, 1);
    let attempt1 = stack.wait_store_job(&ia, 1, JOB, |job| {
        job.state() == JobState::Pending && job.attempts() == 1
    });
    let job = attempt1.id().to_owned();
    let lines = secret_lines(&stack);
    assert_eq!(lines.len(), 4, "four asks: {lines:#?}");
    assert_eq!(lines[0]["status"], 200, "SJ56: {}", lines[0]);
    assert_eq!(lines[0]["sha256"], sha256_hex(V1).as_str(), "the value");
    assert_eq!(lines[0]["length"], V1.len());
    assert_eq!(lines[1]["status"], 409, "SJ57: once per lease and name");
    assert_eq!(lines[1]["code"], "secret_released");
    assert_eq!(lines[2]["status"], 404, "declared, never set: {}", lines[2]);
    assert_eq!(lines[3]["status"], 404, "not declared: {}", lines[3]);
    // The controller wrote `secret.released` once per lease and name (the
    // name the manifest does not declare never left the proxy).
    let released = |name: &str| {
        stack
            .audit()
            .iter()
            .filter(|(action, d)| {
                action == "secret.released"
                    && d.get("name").map(String::as_str) == Some(name)
                    && d.get("target").map(String::as_str) == Some(ia.as_str())
            })
            .count()
    };
    // SJ76: the controller refuses the second ask itself, before it asks
    // the signer, so one record is written however often a job asks.
    assert_eq!(released("api_token"), 1, "SJ58, SJ76: the one release");
    assert_eq!(released("extra"), 1);
    assert_eq!(released("other"), 0);

    // The value is in no container configuration, no log, no file, no audit
    // record, not in the store and not in a client run (SJ51, SJ59).
    stack.assert_nothing_holds(&[V1]);

    // Rotation: effective at the next lease (SJ62). The next request is
    // signed later than the one stored.
    std::thread::sleep(Duration::from_millis(1200));
    let two = value_file(&stack, "v2", V2);
    set(&stack, &a, &ia, "api_token", &two);
    assert_eq!(stack.audited("secret.set", "api_token"), 2);
    let next1 = attempt1.next_eligible_at().expect("backoff").as_secs();
    let t1 = next1 + 1;
    stack.set_clock(&t1.to_string());
    let attempt2 = stack.wait_store_job(&ia, 1, JOB, |job| {
        job.state() == JobState::Pending && job.attempts() == 2
    });
    let lines = secret_lines(&stack);
    assert_eq!(lines.len(), 8, "four more asks: {lines:#?}");
    // The containers' outputs are read in no fixed order, so what is
    // checked is the whole: two leases, each given its value once, one
    // the old value and one the new (before the rotation only the first
    // existed and held the old one).
    let given: Vec<&str> = lines
        .iter()
        .filter(|line| line["status"] == 200)
        .filter_map(|line| line["sha256"].as_str())
        .collect();
    assert_eq!(
        given.len(),
        2,
        "two leases were given the secret: {lines:#?}"
    );
    assert!(
        given.contains(&sha256_hex(V1).as_str()) && given.contains(&sha256_hex(V2).as_str()),
        "one lease the old value and the next lease the new one: {given:?}"
    );
    assert_eq!(
        lines.iter().filter(|line| line["status"] == 409).count(),
        2,
        "and each only once: {lines:#?}"
    );
    stack.assert_nothing_holds(&[V1, V2]);

    // Delete: the client says so, the list is unset, and the job, waiting
    // for its third attempt, is failed at the candidate step with no new
    // lease.
    stack
        .as_member(
            &a,
            &[
                "--json",
                "app",
                "secret",
                "delete",
                &ia,
                "api_token",
                "--yes",
            ],
        )
        .ok();
    let (code, listed) = list(&stack, &a, &ia);
    assert_eq!(code, 66);
    assert_eq!(state_of(&listed, "api_token"), "unset");
    assert_eq!(stack.audited("secret.deleted", "api_token"), 1, "SJ63");
    let next2 = attempt2.next_eligible_at().expect("backoff 2").as_secs();
    stack.set_clock(&(next2 + 1).to_string());
    let gone = stack.wait_store_job(&ia, 1, JOB, |job| job.state() == JobState::Failed);
    assert_eq!(gone.outcome(), Some(ResultKind::SecretMissing));
    assert_eq!(gone.attempts(), 2, "no third attempt");
    assert_eq!(stack.audited("lease.claimed", &job), 2, "two leases only");
    assert_eq!(secret_lines(&stack).len(), 8, "nobody asked again");

    // Nowhere: the identity is in the signer's volume, the values are not.
    stack.assert_nothing_holds(&[V1, V2]);
    let identity = std::fs::read_to_string(stack.node.dirs.secrets.join("identity"))
        .expect("the signer's identity");
    assert!(
        identity.trim().starts_with("AGE-SECRET-KEY-PQ-1"),
        "an age pq identity"
    );
}

/// An `age` file of `value` for `recipient`, in base64: what a client sends.
fn encrypt_to(recipient: &str, value: &[u8]) -> String {
    use std::io::Write as _;
    use std::str::FromStr as _;

    let recipient = age::pq::Recipient::from_str(recipient).expect("a pq recipient");
    let as_recipient: &dyn age::Recipient = &recipient;
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(as_recipient)).expect("encryptor");
    let mut out = Vec::new();
    let mut writer = encryptor.wrap_output(&mut out).expect("wrap");
    writer.write_all(value).expect("write");
    writer.finish().expect("finish");
    base64::engine::general_purpose::STANDARD.encode(out)
}

/// The controller's and the gate's refusals.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario of refusals walked in order"
)]
fn sj48_sj50_sj52_sj68_undeclared_names_other_members_stale_requests_and_missing_routes() {
    let stack = WorkStack::fresh_with(vec![JobImage::probe("refuse", &[])], &[]);
    let app = stack.approve(&manifest("refuse"));
    let a = stack.member("a", b"a's input");
    let b = stack.member("b", b"b's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let now = now_secs();

    // The client refuses a name the manifest does not declare, locally
    // (exit 65), and a name outside the grammar as a usage error (64).
    let file = value_file(&stack, "v", V1);
    let run = stack.as_member(
        &a,
        &[
            "--json",
            "app",
            "secret",
            "set",
            &ia,
            "nosuch",
            "--node",
            &stack.node.node_did,
            "--file",
            &file,
            "--yes",
        ],
    );
    assert_eq!(run.code, 65, "SJ48, the client's own check: {run}");
    let run = stack.as_member(
        &a,
        &[
            "app",
            "secret",
            "set",
            &ia,
            "Bad-Name",
            "--node",
            &stack.node.node_did,
            "--file",
            &file,
            "--yes",
        ],
    );
    assert_eq!(
        run.code, 64,
        "a name outside the grammar is a usage error: {run}"
    );
    std::fs::remove_file(&file).expect("remove the value file");

    // The route as the gate forwards it (SJ68), as a raw signed request on
    // tenant.sock: the recipient and the node's signature over it (SJ47).
    let path = |suffix: &str| format!("/api/v1/installations/{ia}/{suffix}");
    let (status, answer) = stack.tenant_signed_at(&a, "GET", &path("secrets"), None, now);
    assert_eq!(status, 200, "{answer}");
    let recipient = answer["recipient"].as_str().expect("recipient").to_owned();
    assert!(recipient.starts_with("age1pq1"), "{recipient}");
    assert_eq!(
        answer["recipient_event"]["content"],
        recipient.as_str(),
        "the node signs exactly the recipient it states"
    );
    let node = format!(
        "did:nostr:{}",
        answer["recipient_event"]["pubkey"]
            .as_str()
            .expect("node key")
    );
    let post = |tenant: &crate::support::Tenant,
                route: &str,
                name: &str,
                value: &[u8],
                op: &str,
                at: u64| {
        let body = json!({
            "node": node,
            "name": name,
            "value_age": encrypt_to(&recipient, value),
            "operation_id": op,
        })
        .to_string();
        stack.tenant_signed_at(tenant, "POST", &path(route), Some(body.as_bytes()), at)
    };

    // A name the manifest does not declare: refused by the controller, and
    // nothing is stored or recorded.
    let (status, answer) = post(&a, "secret", "nosuch", V1, "r-0", now);
    assert_eq!(
        (status, answer["error"]["code"].as_str()),
        (400, Some("secret_undeclared")),
        "SJ48: {answer}"
    );
    assert_eq!(stack.audited("secret.set", "nosuch"), 0);

    // Another member cannot list, set or delete.
    let (status, answer) = stack.tenant_signed_at(&b, "GET", &path("secrets"), None, now);
    assert_eq!(status, 403, "{answer}");
    let (status, answer) = post(&b, "secret", "api_token", V1, "r-b", now);
    assert_eq!(status, 403, "{answer}");
    let delete = json!({"node": node, "name": "api_token", "operation_id": "r-bd"}).to_string();
    let (status, answer) = stack.tenant_signed_at(
        &b,
        "POST",
        &path("secret-delete"),
        Some(delete.as_bytes()),
        now,
    );
    assert_eq!(status, 403, "{answer}");
    assert_eq!(
        stack.audited("secret.set", "api_token"),
        0,
        "nothing was stored"
    );

    // A first set is stored; an older request, and one signed in the same
    // second, are stale (SJ50) and write nothing.
    let (status, answer) = post(&a, "secret", "api_token", V1, "r-1", now);
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["secret"]["state"], "set", "{answer}");
    let (status, answer) = post(&a, "secret", "api_token", V2, "r-2", now - 20);
    assert_eq!(
        (status, answer["error"]["code"].as_str()),
        (409, Some("secret_stale")),
        "an older request: {answer}"
    );
    let (status, answer) = post(&a, "secret", "api_token", V2, "r-3", now);
    assert_eq!(
        (status, answer["error"]["code"].as_str()),
        (409, Some("secret_stale")),
        "the same second: {answer}"
    );
    let (status, answer) = post(&a, "secret", "api_token", V2, "r-4", now + 5);
    assert_eq!(status, 200, "a later one replaces: {answer}");
    assert_eq!(
        stack.audited("secret.set", "api_token"),
        2,
        "only the two that were stored"
    );

    // The routes that would read a value back do not exist.
    for (method, route) in [
        ("GET", "secret".to_owned()),
        ("GET", "secret-delete".to_owned()),
        ("GET", "secrets/api_token".to_owned()),
        ("GET", "secret/api_token".to_owned()),
    ] {
        let (status, answer) = stack.tenant_signed_at(&a, method, &path(&route), None, now);
        assert!(
            status == 404 || status == 405,
            "SJ52 {method} {route}: {status} {answer}"
        );
    }
    let (_, listed) = list(&stack, &a, &ia);
    assert_eq!(state_of(&listed, "api_token"), "set");
    stack.assert_nothing_holds(&[V1, V2]);
}

/// SJ65, with the signer's volume lost: a fresh identity, no records. The
/// controller finds each row it had as `set` absent at the signer, marks it
/// `missing` and writes `secret.lost`; the member sets it again against the
/// new recipient.
#[test]
fn sj65_a_lost_signer_volume_marks_each_secret_missing_and_a_new_value_is_set_again() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::probe("lost", &[])], &[]);
    let app = stack.approve(&manifest("lost"));
    let a = stack.member("a", b"a's input");
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let one = value_file(&stack, "v1", V1);
    set(&stack, &a, &ia, "api_token", &one);
    let one = value_file(&stack, "v1", V1);
    set(&stack, &a, &ia, "extra", &one);
    let (code, listed) = list(&stack, &a, &ia);
    assert_eq!(code, 0, "{listed}");

    // The volume goes, and the signer starts again with a new identity.
    stack.node.stop_signer();
    std::fs::remove_dir_all(&stack.node.dirs.secrets).expect("lose the volume");
    stack.node.start_signer();

    let found = eventually("the controller to find the secrets lost", JOB, || {
        let (code, listed) = list(&stack, &a, &ia);
        let missing = listed["secrets"].as_array().is_some_and(|all| {
            all.iter()
                .any(|s| s["name"] == "api_token" && s["state"] == "missing")
        });
        missing.then_some((code, listed))
    });
    assert_eq!(found.0, 66, "a required secret is missing: {}", found.1);
    assert_eq!(state_of(&found.1, "extra"), "missing");
    assert_eq!(stack.audited("secret.lost", "api_token"), 1);
    assert_eq!(stack.audited("secret.lost", "extra"), 1);

    // Setting it again works against the new recipient.
    std::thread::sleep(Duration::from_millis(1200));
    let two = value_file(&stack, "v2", V2);
    set(&stack, &a, &ia, "api_token", &two);
    let (code, listed) = list(&stack, &a, &ia);
    assert_eq!(code, 0, "{listed}");
    assert_eq!(state_of(&listed, "api_token"), "set");
    assert_eq!(state_of(&listed, "extra"), "missing");
    stack.assert_nothing_holds(&[V1, V2]);
}

/// SJ76: "once per lease and name" is kept by the controller, so a signer
/// that restarted while the job ran (its memory of what it released gone)
/// does not give the job a second copy, and the job's second ask writes no
/// second record.
#[test]
fn sj76_a_job_that_asks_again_after_the_signer_restarted_is_refused_by_the_controller() {
    let mut stack = WorkStack::fresh_with(vec![JobImage::probe("again", &[])], &[]);
    let app = stack.approve(&manifest("again"));
    let a = stack.member("a", b"a's input");
    stack
        .node
        .put(
            &a,
            "reports-input/probe-plan.json",
            br#"[["secret","--name","api_token"],["pause","--millis","9000"],["secret","--name","api_token"]]"#,
        )
        .ok();
    let ia = installation_of(&stack.install(&a, &app, &[]));
    let one = value_file(&stack, "v1", V1);
    set(&stack, &a, &ia, "api_token", &one);

    stack.run_period(&a, &ia, 1);
    // The first ask is answered; the job is then paused, and the signer
    // restarts under it.
    eventually("the job's first ask to be recorded", JOB, || {
        (stack.audited("secret.released", "api_token") == 1).then_some(())
    });
    // The record is written before the signer is asked: give the answer
    // time to reach the job, which then waits for nine seconds.
    std::thread::sleep(Duration::from_millis(2000));
    stack.node.stop_signer();
    stack.node.start_signer();
    let attempt = stack.wait_store_job(&ia, 1, JOB * 2, |job| {
        job.state() == JobState::Pending && job.attempts() == 1
    });
    let lines = secret_lines(&stack);
    assert_eq!(lines.len(), 2, "two asks: {lines:#?}");
    assert_eq!(lines[0]["status"], 200, "{}", lines[0]);
    assert_eq!(lines[0]["sha256"], sha256_hex(V1).as_str());
    assert_eq!(lines[1]["status"], 409, "{}", lines[1]);
    assert_eq!(lines[1]["code"], "secret_released", "{}", lines[1]);
    assert_eq!(
        stack.audited("secret.released", "api_token"),
        1,
        "the second ask wrote no record"
    );
    let _ = attempt;
    stack.assert_nothing_holds(&[V1]);
}
