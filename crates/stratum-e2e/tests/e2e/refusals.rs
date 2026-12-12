//! Scenario 8: the gate's refusals against the real stack, written as raw
//! bytes on a socket (E2.9's unsigned case, E2.10, E2.12).

use crate::support::{http, now_secs, tree, Stack, AUTHORITY, ORIGIN};

/// Each refusal row: what it is, the request bytes, the status and code
/// the gate must answer with. The pod data directory gains nothing.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the refusal table is data; splitting it would hide the rows"
)]
fn gate_refuses_before_the_pod_server_and_provisions_nothing() {
    let stack = Stack::fresh(&[]);
    let a = stack.new_tenant("a");
    let stranger = stack.new_tenant("stranger");
    stack.admit(&a);
    stack.put(&a, "x.txt", b"x").ok();
    let admin_key =
        std::fs::read_to_string(stack.dirs.control.join("admin-key")).expect("the pod admin key");
    let admin_key = admin_key.trim();
    let before = tree(&stack.dirs.pods);

    let provision = format!("/_admin/provision/{}", stranger.pk);
    let signed_provision = http::sign(
        &a.secret,
        "POST",
        &format!("{ORIGIN}{provision}"),
        Some(b"{}"),
        now_secs(),
    );
    let upper = format!("/pods/{}/x.txt", a.pk.to_uppercase());
    let dot = format!("/pods/{}/./x.txt", a.pk);
    let dot_dot = format!("/pods/{}/../{}/x.txt", a.pk, stranger.pk);
    let own = a.pod("x.txt");
    let rows: Vec<(&str, Vec<u8>, u16, &str)> = vec![
        (
            "admin route, signed, with the correct admin key",
            http::request(
                "POST",
                &provision,
                AUTHORITY,
                &[
                    ("Authorization", &signed_provision),
                    ("x-pod-admin-key", admin_key),
                    ("Content-Type", "application/json"),
                ],
                Some(b"{}"),
            ),
            404,
            "not_found",
        ),
        (
            "/.pods",
            http::request(
                "POST",
                "/.pods",
                AUTHORITY,
                &[("Content-Type", "application/json")],
                Some(br#"{"name":"intruder"}"#),
            ),
            404,
            "not_found",
        ),
        (
            "/pods/check/x",
            http::request("GET", "/pods/check/x", AUTHORITY, &[], None),
            404,
            "not_found",
        ),
        (
            "uppercase key",
            http::request("GET", &upper, AUTHORITY, &[], None),
            404,
            "not_found",
        ),
        (
            "a dot segment",
            http::request("GET", &dot, AUTHORITY, &[], None),
            400,
            "bad_request",
        ),
        (
            "a dot-dot segment",
            http::request("GET", &dot_dot, AUTHORITY, &[], None),
            400,
            "bad_request",
        ),
        (
            "wrong Host",
            http::request("GET", &own, "evil.test", &[], None),
            421,
            "misdirected_request",
        ),
        (
            "a second Host",
            http::request("GET", &own, AUTHORITY, &[("Host", AUTHORITY)], None),
            400,
            "bad_request",
        ),
        (
            "unsigned",
            http::request("GET", &own, AUTHORITY, &[], None),
            401,
            "unauthorized",
        ),
    ];
    for (what, bytes, status, code) in rows {
        let response = http::exchange(stack.gate(), &bytes);
        assert_eq!(response.status, status, "{what}: {}", response.text());
        assert_eq!(response.code().as_deref(), Some(code), "{what}");
        if status == 401 {
            assert!(
                response
                    .header("www-authenticate")
                    .is_some_and(|value| value.starts_with("Nostr")),
                "{what}: WWW-Authenticate: Nostr"
            );
        }
    }
    let unlocked = |tree: std::collections::BTreeMap<String, Option<u64>>| {
        tree.into_iter()
            .filter(|(path, _)| !path.starts_with(".solid-pod-locks"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        unlocked(tree(&stack.dirs.pods)),
        unlocked(before.clone()),
        "the pod data gained nothing"
    );

    // A signed write carrying the correct admin key is forwarded as a write
    // and nothing else: the header does not reach the pod server, and no
    // pod appears for anyone.
    let target = a.pod("with-admin-header.txt");
    let url = format!("{ORIGIN}{target}");
    let body = b"plain write";
    let response = http::through_start_hold(|| {
        let authorization = http::sign(&a.secret, "PUT", &url, Some(body), now_secs());
        http::exchange(
            stack.gate(),
            &http::request(
                "PUT",
                &target,
                AUTHORITY,
                &[
                    ("Authorization", &authorization),
                    ("x-pod-admin-key", admin_key),
                    ("Content-Type", "text/plain"),
                ],
                Some(body),
            ),
        )
    });
    assert_eq!(response.status, 201, "{}", response.text());
    let after = tree(&stack.dirs.pods);
    // The pod server's own lock files under `.solid-pod-locks/` aside.
    let added: Vec<&String> = after
        .keys()
        .filter(|path| !before.contains_key(*path) && !path.starts_with(".solid-pod-locks"))
        .collect();
    let prefix = format!("pods/{}/with-admin-header.txt", a.pk);
    assert!(
        added.iter().all(|path| path.starts_with(&prefix)),
        "only the written resource (and its sidecar) appeared: {added:?}"
    );
    assert!(
        !after.contains_key(&format!("pods/{}", stranger.pk)),
        "no pod for the stranger"
    );
    // Nothing secret reached the request log.
    let log = stack.gate_log();
    assert!(!log.contains(admin_key), "the admin key is not logged");
    assert!(!log.contains("Nostr "), "no Authorization value is logged");
}
