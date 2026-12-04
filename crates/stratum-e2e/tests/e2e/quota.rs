//! Step 3a: a quota per tenant, measured by the real controller and
//! enforced by the real gate (E3a.21).

use std::thread;
use std::time::{Duration, Instant};

use crate::support::upload::{start_upload, Upload};
use crate::support::{eventually, exit, http, random_bytes, Stack, Upstream, AUTHORITY, ORIGIN};

/// The limit the scenario configures: 256 KiB.
const LIMIT: u64 = 256 * 1024;

/// How long a change of the flag may take to land: the controller measures
/// a round 60 s after the previous one ended, and the binary has no
/// shorter interval.
const MEASURED: Duration = Duration::from_secs(180);

/// The pause between parts of a held upload's body: well inside the
/// gate's 10 s idle limit for a request body.
const TRICKLE: Duration = Duration::from_secs(2);

/// Polls `check` every [`TRICKLE`], sending one more byte of `upload`'s body
/// each time so the gate keeps waiting for it, until `check` returns
/// `Some` or `timeout` passes.
fn while_holding<T>(
    upload: &mut Upload,
    what: &str,
    timeout: Duration,
    mut check: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        upload.trickle(1);
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}"
        );
        thread::sleep(TRICKLE);
    }
}

/// E3a.21: A fills its pod past a small limit; once measured, A's `PUT` is
/// 507 (answered on the head alone, without the body), and so is an upload
/// whose head was admitted before the flag landed and whose body was still
/// arriving: it is refused after the body and never forwarded. `GET`,
/// `HEAD` and `DELETE` work and B's writes are unaffected; deleting brings
/// A below the limit and the next measurement clears the flag.
#[test]
fn e3a_21_a_pod_over_its_quota_refuses_puts_until_cleared() {
    let limit = format!("limits.pod_bytes_per_tenant={LIMIT}");
    let stack = Stack::fresh_with(Upstream::Recorded, &[&limit]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    let view = stack.show(&a.did);
    assert_eq!(view["over_quota"], false, "{view}");

    // An upload to A's pod whose head the gate admits now, while A is
    // under the limit; its body is held back until the flag has landed.
    let held_target = a.pod("inflight.bin");
    let mut upload = start_upload(&stack, &a, &held_target, 64 * 1024);
    assert!(
        !upload.answered_early(Duration::from_millis(500)),
        "the head was admitted: the gate waits for the body"
    );

    let fill = random_bytes(usize::try_from(LIMIT).expect("fits") + 64 * 1024);
    stack.put(&a, "fill.bin", &fill).ok();
    let view = while_holding(&mut upload, "A to be measured over quota", MEASURED, || {
        let view = stack.show(&a.did);
        (view["over_quota"] == true).then_some(view)
    });
    // The gate holds the flag once a new write by A is refused.
    while_holding(&mut upload, "the gate to take the flag", MEASURED, || {
        let probe = stack.put(&a, "probe.txt", b"p");
        (probe.code == exit::INSUFFICIENT_STORAGE).then_some(())
    });
    assert!(
        !upload.answered_early(Duration::from_millis(100)),
        "the held upload is still waiting for its body"
    );
    let mark = stack.recorder().upstream_bytes();
    let (target, response) = upload.finish();
    assert_eq!(response.status, 507, "{target}: {}", response.text());
    assert_eq!(
        response.code().as_deref(),
        Some("insufficient_storage"),
        "{target}"
    );
    assert!(
        !stack
            .recorder()
            .upstream_since(mark)
            .contains(&format!("PUT {target} ")),
        "{target} was never forwarded"
    );
    assert!(
        !stack
            .dirs
            .pods
            .join(target.trim_start_matches('/'))
            .exists(),
        "{target} was not stored"
    );
    assert!(
        view["pod_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > LIMIT),
        "{view}"
    );
    assert!(view["measured_at"].as_u64().is_some(), "{view}");

    let refused = stack
        .put(&a, "more.txt", b"small")
        .code(exit::INSUFFICIENT_STORAGE);
    assert!(refused.text().contains("insufficient_storage"), "{refused}");
    // A PUT announcing a large body that never comes is answered at once.
    let target = a.pod("never.bin");
    let url = format!("{ORIGIN}{target}");
    let body = vec![0u8; 1024 * 1024];
    let authorization = http::sign(
        &a.secret,
        "PUT",
        &url,
        Some(&body),
        crate::support::now_secs(),
    );
    let head = format!(
        "PUT {target} HTTP/1.1\r\nHost: {AUTHORITY}\r\nAuthorization: {authorization}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let response = http::exchange(stack.gate(), head.as_bytes());
    assert_eq!(response.status, 507, "{}", response.text());
    assert_eq!(response.code().as_deref(), Some("insufficient_storage"));

    assert_eq!(stack.get(&a, "fill.bin").expect("A reads"), fill);
    let head = stack.signed_as(&a, "HEAD", &a.pod("fill.bin"), None);
    assert_eq!(head.status, 200, "HEAD works over quota");
    stack.put(&b, "b.txt", b"B is unaffected").ok();
    assert_eq!(stack.get(&b, "b.txt").expect("B reads"), b"B is unaffected");

    stack.tenant(&a, &["pod", "rm", "fill.bin", "--yes"]).ok();
    eventually("A's flag to clear", MEASURED, || {
        (stack.show(&a.did)["over_quota"] == false).then_some(())
    });
    stack.put(&a, "more.txt", b"small").ok();
    assert_eq!(stack.get(&a, "more.txt").expect("A reads"), b"small");
}
