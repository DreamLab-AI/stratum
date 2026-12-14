//! `/readyz` with pods (E2.19) and the pod admin key (E2.18).

use std::os::unix::fs::PermissionsExt as _;

use serde_json::json;
use stratum_controller::{ManualClock, ServeOptions, PINNED_POD_VERSION};

use crate::common::{
    active, admin, bind, captured, fresh, gate_id, invite, poll, tenant_a, PodStandIn, Poll, Req,
    Start, Volume, T0,
};

/// E2.19: `pod` is null without pods; `build` carries the version and the
/// lock-file hash supplied at build time (null when absent).
#[test]
fn e2_19_no_pods_reports_null() {
    crate::common::init_capture();
    let dir = tempfile::tempdir().expect("temp dir");
    let signer = crate::common::TestSigner::start(
        &dir.path().join("keys"),
        dir.path().join("signer-admin.sock"),
        &dir.path().join("signer-app.sock"),
    );
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let handle = rt
        .block_on(stratum_controller::start(
            ServeOptions::new(dir.path().join("state"), &signer.admin_sock)
                .with_listen("127.0.0.1:0".parse().expect("address"))
                .with_clock(ManualClock::new(T0)),
        ))
        .expect("start");
    let ready = crate::common::send_tcp(
        handle.local_addr(),
        &Req::get("/readyz").host(&handle.local_addr().to_string()),
    )
    .json();
    assert_eq!(ready["pod"], json!(null), "no pods");
    assert_eq!(
        ready["build"]["version"],
        env!("CARGO_PKG_VERSION"),
        "version"
    );
    assert_eq!(
        ready["build"]["lock_sha256"],
        option_env!("STRATUM_BUILD_LOCK_SHA256").map_or(json!(null), |v| json!(v)),
        "lock hash from the build environment"
    );
    rt.block_on(handle.shutdown()).expect("shutdown");
}

/// E2.19: each pod state, with a stand-in pod.
#[test]
fn e2_19_pod_states() {
    let (_volume, pod, node) = fresh();
    let ready = node.admin(Req::get("/readyz"));
    assert_eq!(ready.status, 200, "ready: {}", ready.text());
    let body = ready.json();
    assert_eq!(body["status"], "ready", "ready");
    // A node started without the work flags (the pods-only profile) answers
    // the plain body: no `runner` or `proxy` member to degrade it.
    assert!(
        body.get("runner").is_none() && body.get("proxy").is_none(),
        "no work members: {body}"
    );
    assert_eq!(body["pod"]["reachable"], true, "reachable");
    assert_eq!(body["pod"]["version"], PINNED_POD_VERSION, "version");
    assert_eq!(body["pod"]["open_registrations"], false, "closed");
    assert!(body["pod"]["free_bytes"].is_u64(), "free bytes");

    pod.set(|b| b.open_registrations = true);
    let open = node.admin(Req::get("/readyz"));
    assert_eq!(
        (open.status, open.json()["status"].clone()),
        (503, json!("degraded")),
        "open registration degrades"
    );
    assert_eq!(open.json()["pod"]["open_registrations"], true, "reported");

    pod.set(|b| {
        b.open_registrations = false;
        b.version = "0.5.0-alpha.27".to_owned();
    });
    let other = node.admin(Req::get("/readyz"));
    assert_eq!(
        (other.status, other.json()["status"].clone()),
        (503, json!("degraded")),
        "another version degrades"
    );
    assert_eq!(other.json()["pod"]["version"], "0.5.0-alpha.27", "reported");

    pod.set(|b| b.version = PINNED_POD_VERSION.to_owned());
    assert_eq!(node.admin(Req::get("/readyz")).status, 200, "recovers");
}

/// E2.19: an unreachable pod server is reported as such.
#[test]
fn e2_19_unreachable_pod() {
    let volume = Volume::new();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let dead = closed.local_addr().expect("address").to_string();
    drop(closed);
    let node = Start::with_upstream(&volume, dead).run();
    bind(&node, &volume, &[]);
    let body = node.admin(Req::get("/readyz")).json();
    assert_eq!(body["pod"]["reachable"], false, "unreachable: {body}");
    assert_eq!(body["pod"]["version"], json!(null), "no version");
    assert_eq!(body["pod"]["open_registrations"], json!(null), "unknown");
}

/// E2.18: the pod admin key is 32 random bytes in hex, mode 0600, created
/// once and never rewritten, and never appears in a response or the log.
#[test]
fn e2_18_admin_key_custody() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod).run();
    bind(&node, &volume, &[]);
    let path = volume.control.join("admin-key");
    let key = std::fs::read_to_string(&path).expect("admin key");
    assert_eq!(key.len(), 64, "32 bytes of hex");
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "lowercase hex"
    );
    assert_eq!(
        std::fs::metadata(&path).expect("stat").permissions().mode() & 0o777,
        0o600,
        "owner-only"
    );
    assert_eq!(
        std::fs::read_to_string(volume.control.join("canonical-origin")).expect("origin"),
        format!("{}\n", crate::common::ORIGIN),
        "canonical origin written"
    );
    active(&node, &tenant_a());
    let responses = vec![
        node.admin(Req::get("/readyz")).body,
        node.admin_get(&admin(), "/api/v1/members").body,
        node.admin_get(&admin(), "/api/v1/invitations").body,
        invite(&node, &crate::common::stranger().public(), None).body,
        node.tenant(&Req::get("/api/v1/admission/notice")).body,
        poll(
            &node.gate,
            &Poll {
                gate: &gate_id(9),
                applied: None,
                drained: false,
                tainted: false,
                wait: 0,
            },
        )
        .body,
    ];
    for body in &responses {
        assert!(!contains(body, key.as_bytes()), "key absent from responses");
    }
    node.stop();
    let node = Start::new(&volume, &pod).run();
    assert_eq!(
        std::fs::read_to_string(&path).expect("key"),
        key,
        "never rewritten"
    );
    node.stop();
    assert!(
        !contains(&captured(), key.as_bytes()),
        "key absent from the log"
    );
}

pub(crate) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}
