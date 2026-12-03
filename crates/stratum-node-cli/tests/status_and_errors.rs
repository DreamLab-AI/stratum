//! `stratum status` exit codes, and the mapping of every server error code
//! to its exit code and `code: message` display.

mod support;

use serde_json::json;
use stratum_node_cli::exit;
use support::{assert_headers, FakeNode, Fixture};

#[test]
fn status_exit_codes_follow_readiness() {
    let fx = Fixture::new();
    for (status, code) in [
        ("ready", exit::OK),
        ("unconfigured", exit::UNCONFIGURED),
        ("degraded", exit::DEGRADED),
    ] {
        let node = FakeNode::start();
        node.with(|st| st.status = status.to_owned());
        let run = fx.run(&node.url(), &["status"]);
        assert_eq!(run.code, i32::from(code), "{status}: {}", run.stderr);
        assert!(
            run.stdout.contains(&format!("status: {status}")),
            "{status}: {}",
            run.stdout
        );
        assert!(run.stdout.contains(&node.did().to_string()), "{status}");

        let requests = node.take();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].request_line, "GET /readyz HTTP/1.1");
        assert_headers(&requests[0], node.port, &[]);
        assert_eq!(requests[0].body, b"", "no body");
    }
}

#[test]
fn status_json_is_the_readyz_body() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["--json", "status"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    assert_eq!(value["status"], "ready");
    assert_eq!(value["node_did"], node.did().to_string());
    assert_eq!(value["api_version"], 1);
}

#[test]
fn status_unreachable_is_exit_2() {
    let fx = Fixture::new();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let run = fx.run(&format!("http://127.0.0.1:{port}"), &["status"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNREACHABLE),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("cannot reach the node"),
        "{}",
        run.stderr
    );
}

#[test]
fn status_with_an_inconsistent_readyz_is_a_protocol_error() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force(
        "/readyz",
        503,
        &json!({"status": "ready", "version": "x", "image_digests": null, "head_revision": 0,
            "active_revision": 0, "public_config_hash": null, "node_did": node.did(), "api_version": 1})
        .to_string(),
    );
    let run = fx.run(&node.url(), &["status"]);
    assert_eq!(
        run.code,
        i32::from(exit::PROTOCOL),
        "stderr: {}",
        run.stderr
    );

    node.force("/readyz", 200, "not json");
    let run = fx.run(&node.url(), &["status"]);
    assert_eq!(
        run.code,
        i32::from(exit::PROTOCOL),
        "stderr: {}",
        run.stderr
    );
}

#[test]
fn every_server_error_code_maps_to_its_exit_code() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let cases = [
        ("bad_request", 400, exit::BAD_REQUEST),
        ("unauthorized", 401, exit::UNAUTHORIZED),
        ("forbidden", 403, exit::FORBIDDEN),
        ("not_found", 404, exit::NOT_FOUND),
        ("conflict", 409, exit::CONFLICT),
        ("payload_too_large", 413, exit::PAYLOAD_TOO_LARGE),
        ("unsupported_media_type", 415, exit::UNSUPPORTED_MEDIA_TYPE),
        ("invalid", 422, exit::INVALID),
        ("too_many_challenges", 429, exit::TOO_MANY_CHALLENGES),
        ("backup_refused", 409, exit::BACKUP_REFUSED),
        ("internal", 500, exit::INTERNAL),
        ("brand_new_code", 418, exit::UNKNOWN_SERVER_ERROR),
    ];
    for (code, status, expected) in cases {
        node.force(
            "/api/v1/audit/checkpoint",
            status,
            &json!({"error": {"code": code, "message": format!("the {code} message")}}).to_string(),
        );
        let run = fx.run(&node.url(), &["audit", "checkpoint"]);
        assert_eq!(run.code, i32::from(expected), "{code}: {}", run.stderr);
        assert_eq!(
            run.stderr,
            format!("error: {code}: the {code} message\n"),
            "{code} shown as code: message"
        );
        assert!(run.stdout.is_empty(), "{code}");

        let run = fx.run(&node.url(), &["--json", "audit", "checkpoint"]);
        assert_eq!(run.code, i32::from(expected), "{code} (json)");
        let value: serde_json::Value = serde_json::from_str(run.stderr.trim()).expect("json error");
        assert_eq!(value["error"]["code"], code);
        assert_eq!(value["exit_code"], expected);
    }
}

#[test]
fn invalid_errors_show_their_details() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force(
        "/api/v1/config/apply",
        422,
        &json!({"error": {"code": "invalid", "message": "invalid configuration",
            "errors": [{"kind": "out_of_range", "path": "limits.max_body_bytes", "message": "must be between 1 and 2"}]}})
        .to_string(),
    );
    let run = fx.run(
        &node.url(),
        &["config", "apply", "--set", "node.name=beta", "--yes"],
    );
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("error: invalid: invalid configuration"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains("  limits.max_body_bytes: must be between 1 and 2"),
        "{}",
        run.stderr
    );
}

#[test]
fn error_bodies_without_the_envelope_are_protocol_errors() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force("/api/v1/audit/checkpoint", 500, "<html>oops</html>");
    let run = fx.run(&node.url(), &["audit", "checkpoint"]);
    assert_eq!(
        run.code,
        i32::from(exit::PROTOCOL),
        "stderr: {}",
        run.stderr
    );
    assert!(!run.stderr.contains("<html>"), "the body is not echoed");
}

#[test]
fn control_characters_from_the_node_are_escaped() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force(
        "/api/v1/audit/checkpoint",
        409,
        &json!({"error": {"code": "conflict", "message": "a\u{1b}[2Jb"}}).to_string(),
    );
    let run = fx.run(&node.url(), &["audit", "checkpoint"]);
    assert_eq!(run.code, i32::from(exit::CONFLICT));
    assert!(
        !run.stderr.contains('\u{1b}'),
        "escape stripped: {:?}",
        run.stderr
    );
    assert!(run.stderr.contains("a\\u{1b}[2Jb"), "{:?}", run.stderr);
}

#[test]
fn oversized_response_bodies_are_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let huge = format!("{{\"pad\":\"{}\"}}", "x".repeat(5 * 1024 * 1024));
    node.force("/api/v1/config/schema", 200, &huge);
    let run = fx.run(&node.url(), &["config", "schema"]);
    assert_eq!(
        run.code,
        i32::from(exit::PROTOCOL),
        "stderr: {}",
        run.stderr
    );
    assert!(run.stderr.contains("larger than"), "{}", run.stderr);
}

#[test]
fn usage_errors_exit_64_and_help_exits_0() {
    let fx = Fixture::new();
    let run = fx.run("http://127.0.0.1:9", &["no-such-command"]);
    assert_eq!(run.code, i32::from(exit::USAGE));
    let run = fx.run("http://127.0.0.1:9", &["--help"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout.contains("Exit codes:"),
        "help documents exit codes"
    );
    assert!(run.stdout.contains("19  backup_refused"), "{}", run.stdout);
    let run = fx.run("http://127.0.0.1:9", &["--version"]);
    assert_eq!(run.code, 0);
    let run = fx.run(
        "http://127.0.0.1:9",
        &["config", "apply", "--set", "node.name"],
    );
    assert_eq!(run.code, i32::from(exit::USAGE));
    let run = fx.run(
        "http://127.0.0.1:9",
        &["config", "apply", "--set", "no.such=1"],
    );
    assert_eq!(run.code, i32::from(exit::USAGE));
}
