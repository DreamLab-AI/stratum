//! Step 3a: a quota per tenant, measured by the real controller and
//! enforced by the real gate (E3a.21).

use std::time::Duration;

use crate::support::{eventually, exit, http, random_bytes, Stack, AUTHORITY, ORIGIN};

/// The limit the scenario configures: 256 KiB.
const LIMIT: u64 = 256 * 1024;

/// How long a change of the flag may take to land: the controller measures
/// a round 60 s after the previous one ended, and the binary has no
/// shorter interval.
const MEASURED: Duration = Duration::from_secs(180);

/// E3a.21: A fills its pod past a small limit; once measured, A's `PUT` is
/// 507 (answered on the head alone, without the body), while `GET`, `HEAD`
/// and `DELETE` work and B's writes are unaffected; deleting brings A below
/// the limit and the next measurement clears the flag.
#[test]
fn e3a_21_a_pod_over_its_quota_refuses_puts_until_cleared() {
    let limit = format!("limits.pod_bytes_per_tenant={LIMIT}");
    let stack = Stack::fresh(&[&limit]);
    let a = stack.new_tenant("a");
    let b = stack.new_tenant("b");
    stack.admit(&a);
    stack.admit(&b);
    let view = stack.show(&a.did);
    assert_eq!(view["over_quota"], false, "{view}");

    let fill = random_bytes(usize::try_from(LIMIT).expect("fits") + 64 * 1024);
    stack.put(&a, "fill.bin", &fill).ok();
    let view = eventually("A to be measured over quota", MEASURED, || {
        let view = stack.show(&a.did);
        (view["over_quota"] == true).then_some(view)
    });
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
