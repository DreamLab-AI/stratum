//! `stratum config`: exact requests, signatures over the bytes sent, the
//! preview-confirm-apply flow and value parsing.

mod support;

use serde_json::json;
use stratum_node_cli::{exit, parse_changes, ParseChangeError};
use stratum_node_config::Value;
use support::{assert_headers, assert_signed_by_operator, FakeNode, Fixture};

#[test]
fn schema_is_an_unsigned_get() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["config", "schema"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("node.name"), "{}", run.stdout);
    let requests = node.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].request_line,
        "GET /api/v1/config/schema HTTP/1.1"
    );
    assert_headers(&requests[0], node.port, &[]);

    let run = fx.run(&node.url(), &["--json", "config", "schema"]);
    assert_eq!(run.json()["schema_version"], 1);
}

#[test]
fn show_is_a_signed_get_without_payload() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["config", "show"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("schema_version = 1"), "{}", run.stdout);
    let requests = node.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].request_line, "GET /api/v1/config HTTP/1.1");
    assert_headers(&requests[0], node.port, &["authorization"]);
    assert_eq!(requests[0].body, b"", "no body");
    assert_signed_by_operator(&requests[0]);
}

#[test]
fn preview_sends_the_exact_body_signed_when_a_key_is_given() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &[
            "config",
            "preview",
            "--set",
            "node.name=alpha",
            "--set",
            "limits.max_body_bytes=65536",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("+name = \"alpha\""), "{}", run.stdout);
    assert!(
        run.stdout.contains("strictest apply class: restart"),
        "{}",
        run.stdout
    );

    let requests = node.take();
    assert_eq!(requests.len(), 2, "readyz then preview");
    assert_eq!(requests[0].request_line, "GET /readyz HTTP/1.1");
    let preview = &requests[1];
    assert_eq!(preview.request_line, "POST /api/v1/config/preview HTTP/1.1");
    assert_headers(
        preview,
        node.port,
        &["authorization", "content-type", "content-length"],
    );
    assert_eq!(
        preview.body,
        br#"{"base_revision":1,"changes":[{"path":"node.name","value":"alpha"},{"path":"limits.max_body_bytes","value":65536}]}"#
    );
    assert_signed_by_operator(preview);
    // Nothing changed.
    assert_eq!(node.with(|st| st.head_revision), 1);
}

#[test]
fn preview_without_a_key_is_unsigned_and_base_revision_skips_readyz() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = fx.run_no_key(
        &node.url(),
        &[
            "config",
            "preview",
            "--set",
            "node.name=alpha",
            "--base-revision",
            "0",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = node.take();
    assert_eq!(requests.len(), 1, "no readyz when --base-revision is given");
    assert_headers(&requests[0], node.port, &["content-type", "content-length"]);
    assert_eq!(requests[0].signer, None);
}

#[test]
fn preview_with_validation_errors_exits_invalid() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &["config", "preview", "--set", "listen.address=192.0.2.1:80"],
    );
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("listen.address"), "{}", run.stderr);
}

#[test]
fn apply_with_yes_previews_then_applies_on_the_same_base() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &[
            "config",
            "apply",
            "--set",
            "node.name=beta",
            "--operation-id",
            "op-retry-1",
            "--yes",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("+name = \"beta\""),
        "diff shown: {}",
        run.stdout
    );
    assert!(
        run.stdout.contains("strictest apply class: live"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("applied: revision 2"), "{}", run.stdout);
    assert!(
        run.stderr.contains("operation id: op-retry-1"),
        "{}",
        run.stderr
    );

    let requests = node.take();
    let lines: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /readyz HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1",
            "POST /api/v1/config/apply HTTP/1.1"
        ]
    );
    let apply = &requests[2];
    assert_headers(
        apply,
        node.port,
        &["authorization", "content-type", "content-length"],
    );
    assert_signed_by_operator(&requests[1]);
    assert_signed_by_operator(apply);
    let expected = format!(
        r#"{{"node":"{}","operation_id":"op-retry-1","base_revision":1,"changes":[{{"path":"node.name","value":"beta"}}]}}"#,
        node.did()
    );
    assert_eq!(String::from_utf8_lossy(&apply.body), expected);
    assert_eq!(node.with(|st| st.head_revision), 2);
}

#[test]
fn apply_generates_and_prints_an_operation_id() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &[
            "--json",
            "config",
            "apply",
            "--set",
            "node.name=gamma",
            "-y",
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    let op = value["operation_id"]
        .as_str()
        .expect("operation id")
        .to_owned();
    assert!(op.starts_with("op-") && op.len() == 35, "{op}");
    assert!(
        run.stderr.contains(&op),
        "printed for retries: {}",
        run.stderr
    );
    assert_eq!(value["applied"], true);
    assert_eq!(value["result"]["revision"], 2);
    let apply = node.take().pop().expect("apply request");
    let body: serde_json::Value = serde_json::from_slice(&apply.body).expect("json");
    assert_eq!(body["operation_id"], op.as_str());
}

#[test]
fn apply_without_confirmation_previews_and_applies_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["config", "apply", "--set", "node.name=beta"]);
    assert_eq!(
        run.code,
        i32::from(exit::NOT_CONFIRMED),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stdout.contains("+name = \"beta\""),
        "diff shown: {}",
        run.stdout
    );
    assert!(run.stderr.contains("--yes"), "{}", run.stderr);
    let requests = node.take();
    assert!(
        requests.iter().all(|r| r.path != "/api/v1/config/apply"),
        "no apply request"
    );
    assert_eq!(node.with(|st| st.head_revision), 1);
}

#[test]
fn apply_with_an_invalid_preview_sends_no_apply() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &[
            "config",
            "apply",
            "--set",
            "limits.max_body_bytes=0",
            "--yes",
        ],
    );
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    assert!(node.take().iter().all(|r| r.path != "/api/v1/config/apply"));
}

#[test]
fn apply_on_a_stale_base_is_a_conflict() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &[
            "config",
            "apply",
            "--set",
            "node.name=beta",
            "--base-revision",
            "0",
            "--yes",
        ],
    );
    assert_eq!(
        run.code,
        i32::from(exit::CONFLICT),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("conflict: stale base revision"),
        "{}",
        run.stderr
    );
    let requests = node.take();
    let apply = requests.last().expect("apply sent");
    assert!(String::from_utf8_lossy(&apply.body).contains(r#""base_revision":0"#));
    let preview = &requests[1];
    assert!(String::from_utf8_lossy(&preview.body).contains(r#""base_revision":0"#));
}

#[test]
fn apply_that_changes_nothing_is_not_sent() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &["config", "apply", "--set", "node.name=stratum", "--yes"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("nothing to apply"), "{}", run.stdout);
    assert!(node.take().iter().all(|r| r.path != "/api/v1/config/apply"));
}

#[test]
fn list_values_by_comma_or_repetition() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let a = format!("age1pq1{}", "q".repeat(10));
    let run = fx.run(
        &node.url(),
        &[
            "config",
            "preview",
            "--set",
            &format!("backup.age_recipients={a},{a}x"),
            "--set",
            &format!("backup.age_recipients={a}y"),
        ],
    );
    // The recipients are structurally invalid, so the preview reports errors;
    // what matters here is the body the client sent.
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    let preview = node.take().pop().expect("preview");
    let body: serde_json::Value = serde_json::from_slice(&preview.body).expect("json");
    assert_eq!(
        body["changes"],
        json!([{"path": "backup.age_recipients", "value": [a.clone(), format!("{a}x"), format!("{a}y")]}])
    );
}

#[test]
fn parse_changes_types_values_by_schema() {
    let changes = parse_changes([
        "federation.egress_enabled=true",
        "limits.max_outstanding_challenges=-3",
        "node.canonical_origin=",
        "backup.age_recipients=",
        "secrets.pod_admin_key_ref=custody:pod-admin",
    ])
    .expect("parse");
    assert_eq!(changes[0].value(), &Value::Boolean(true));
    assert_eq!(changes[1].value(), &Value::Integer(-3));
    assert_eq!(changes[2].value(), &Value::String(String::new()));
    assert_eq!(changes[3].value(), &Value::StringList(Vec::new()));
    assert_eq!(
        changes[4].value(),
        &Value::String("custody:pod-admin".into())
    );

    assert!(matches!(
        parse_changes(["federation.egress_enabled=yes"]),
        Err(ParseChangeError::InvalidValue { .. })
    ));
    assert!(matches!(
        parse_changes(["limits.max_body_bytes=1e3"]),
        Err(ParseChangeError::InvalidValue { .. })
    ));
    assert!(matches!(
        parse_changes(["node.name=a", "node.name=b"]),
        Err(ParseChangeError::Repeated { .. })
    ));
    assert!(matches!(
        parse_changes(["backup.age_recipients=a,,b"]),
        Err(ParseChangeError::InvalidValue { .. })
    ));
    assert!(matches!(
        parse_changes(["node"]),
        Err(ParseChangeError::MissingEquals { .. })
    ));
    assert!(matches!(
        parse_changes(["node.nam=x"]),
        Err(ParseChangeError::UnknownPath { .. })
    ));
}

#[test]
fn secret_reference_values_are_not_echoed_in_errors() {
    let err = parse_changes([
        "secrets.pod_admin_key_ref=x",
        "secrets.pod_admin_key_ref=custody:hidden",
    ])
    .expect_err("repeated");
    assert!(!err.to_string().contains("custody:hidden"), "{err}");
}
