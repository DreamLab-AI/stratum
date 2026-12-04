//! The nonce experiment: do the verifiers accept a signed request carrying
//! one extra tag, `["nonce", "<32 hex>"]`?
//!
//! Two identical requests signed in the same second are one event, because
//! the event ID covers the whole-second time, the URL, the method and the
//! payload, not the signature. A random `nonce` tag makes each event
//! distinct, and on the strength of this experiment the client now adds one
//! to every signed request instead of waiting for a fresh second. This test
//! pins one `created_at` for every request, so "the same second" is
//! certain, and sends each request twice: identical (the control) and
//! differing only in the nonce.

use std::net::SocketAddr;

use stratum_node_core::NostrSecretKey;

use crate::support::http::{self, Response};
use crate::support::{now_secs, random_hex16, Stack, AUTHORITY, ORIGIN};

/// Where a signed request goes and how it is addressed.
struct Target<'a> {
    what: &'a str,
    method: &'a str,
    body: Option<Vec<u8>>,
    addr: SocketAddr,
    host: String,
    url: String,
    path: String,
    ok: u16,
    /// Whether the verifier keeps the event ID and refuses a second
    /// presentation. The pod routes do (the gate and the pod server each
    /// keep a replay cache); signed reads on the tenant socket and the
    /// loopback API do not, as Step 1 makes event IDs single-use for
    /// operations only.
    single_use: bool,
}

fn send(target: &Target<'_>, authorization: &str) -> Response {
    let mut headers = vec![("Authorization", authorization)];
    if target.body.is_some() {
        headers.push(("Content-Type", "application/json"));
    }
    http::exchange(
        target.addr,
        &http::request(
            target.method,
            &target.path,
            &target.host,
            &headers,
            target.body.as_deref(),
        ),
    )
}

/// Sends the control pair and the nonce pair at one pinned second.
fn experiment(target: &Target<'_>, key: &NostrSecretKey, created_at: u64) {
    let body = target.body.as_deref();
    let first = http::sign(key, target.method, &target.url, body, created_at);
    let second = http::sign(key, target.method, &target.url, body, created_at);
    assert_ne!(first, second, "the signatures differ");
    assert_eq!(
        http::event_id(&first),
        http::event_id(&second),
        "but the event is the same"
    );
    let a = send(target, &first);
    let b = send(target, &second);
    let replayed = if target.single_use { 401 } else { target.ok };
    assert_eq!(
        a.status,
        target.ok,
        "{}: control first: {}",
        target.what,
        a.text()
    );
    assert_eq!(
        b.status,
        replayed,
        "{}: control replay: {}",
        target.what,
        b.text()
    );

    let nonce_a = random_hex16();
    let nonce_b = random_hex16();
    let with_a = http::sign_with_tags(
        key,
        target.method,
        &target.url,
        body,
        created_at,
        &[["nonce", &nonce_a]],
    );
    let with_b = http::sign_with_tags(
        key,
        target.method,
        &target.url,
        body,
        created_at,
        &[["nonce", &nonce_b]],
    );
    assert_ne!(
        http::event_id(&with_a),
        http::event_id(&with_b),
        "a nonce makes the events distinct"
    );
    let a = send(target, &with_a);
    let b = send(target, &with_b);
    assert_eq!(
        a.status,
        target.ok,
        "{}: nonce first: {}",
        target.what,
        a.text()
    );
    assert_eq!(
        b.status,
        target.ok,
        "{}: nonce second: {}",
        target.what,
        b.text()
    );
    // A nonce event is single-use exactly where any event is.
    let again = send(target, &with_a);
    assert_eq!(
        again.status,
        replayed,
        "{}: nonce replay: {}",
        target.what,
        again.text()
    );
}

/// Through the gate to a pod resource, directly to the pod server, through
/// the gate to the controller's tenant socket, and on the loopback API:
/// each refuses the identical second request and accepts the pair that
/// differs only in a `nonce` tag.
#[test]
fn a_nonce_tag_makes_same_second_requests_distinct_everywhere() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    stack.admit(&a);
    stack.put(&a, "nonce.txt", b"nonce").ok();
    let admin = NostrSecretKey::from_nsec(
        std::fs::read_to_string(&stack.admin_key)
            .expect("admin key")
            .trim(),
    )
    .expect("nsec");
    let api: SocketAddr = stack
        .api_url()
        .strip_prefix("http://")
        .expect("http")
        .parse()
        .expect("api address");

    let pod_paths = [
        a.pod("nonce.txt"),
        a.pod("nonce.txt?direct"),
        a.pod("nonce-put.txt"),
    ];
    let confirm = serde_json::json!({
        "node": stack.node_did,
        "operation_id": stack.members()["members"][0]["operation_id"],
    })
    .to_string()
    .into_bytes();
    let targets = [
        Target {
            what: "gate to pod server, GET",
            method: "GET",
            body: None,
            addr: stack.gate(),
            host: AUTHORITY.to_owned(),
            url: format!("{ORIGIN}{}", pod_paths[0]),
            path: pod_paths[0].clone(),
            ok: 200,
            single_use: true,
        },
        Target {
            what: "pod server directly, GET",
            method: "GET",
            body: None,
            addr: stack.pod_addr(),
            host: format!("127.0.0.1:{}", stack.pod_port),
            url: format!("{ORIGIN}{}", pod_paths[1]),
            path: pod_paths[1].clone(),
            ok: 200,
            single_use: true,
        },
        Target {
            what: "gate to tenant socket, GET operation",
            method: "GET",
            body: None,
            addr: stack.gate(),
            host: AUTHORITY.to_owned(),
            url: format!("{ORIGIN}/api/v1/admission/operation"),
            path: "/api/v1/admission/operation".to_owned(),
            ok: 200,
            single_use: false,
        },
        Target {
            what: "gate to pod server, PUT",
            method: "PUT",
            body: Some(b"{\"same\":\"bytes\"}".to_vec()),
            addr: stack.gate(),
            host: AUTHORITY.to_owned(),
            url: format!("{ORIGIN}{}", pod_paths[2]),
            path: pod_paths[2].clone(),
            ok: 201,
            single_use: true,
        },
        Target {
            what: "gate to tenant socket, POST confirm",
            method: "POST",
            body: Some(confirm),
            addr: stack.gate(),
            host: AUTHORITY.to_owned(),
            url: format!("{ORIGIN}/api/v1/admission/confirm"),
            path: "/api/v1/admission/confirm".to_owned(),
            ok: 200,
            single_use: false,
        },
    ];
    let created_at = now_secs();
    for target in &targets {
        experiment(target, &a.secret, created_at);
    }
    let loopback = Target {
        what: "loopback administrator API, GET members",
        method: "GET",
        body: None,
        addr: api,
        host: api.to_string(),
        url: format!("http://{api}/api/v1/members"),
        path: "/api/v1/members".to_owned(),
        ok: 200,
        single_use: false,
    };
    experiment(&loopback, &admin, now_secs());
}
