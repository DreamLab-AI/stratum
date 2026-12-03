//! Regression tests for the round-3 cross-vendor review findings (B1–B8 and
//! X2 in `docs/reviews/step-1-code-review-round-3.md`). Each test names the
//! finding it pins.

mod support;

use stratum_node_cli::exit;
use stratum_node_core::{
    verify_request, ChallengeId, ClaimBody, ClaimFields, ExpectedRequest, RequestPolicy, Revision,
    Sha256Digest, UnixTime,
};
use support::{
    key, now, write_mode, FakeNode, Fixture, Manifest, Reflect, Tamper, CLAIM, NODE_SECRET_HEX,
    OPERATOR_SECRET_HEX, OTHER_SECRET_HEX, TOKEN,
};

/// Runs `stratum setup --yes` with the fixture's token file.
fn setup(fx: &Fixture, node: &FakeNode, extra: &[&str]) -> support::Run {
    let token = fx.token_file.to_str().expect("utf8").to_owned();
    let mut args = vec!["setup", "--token-file", token.as_str(), "--yes"];
    args.extend_from_slice(extra);
    fx.run(&node.url(), &args)
}

/// Returns the request lines the node received, clearing them.
fn lines(node: &FakeNode) -> Vec<String> {
    node.take().into_iter().map(|r| r.request_line).collect()
}

/// Writes a claim body for the fixture operator naming `node_hex`'s node.
fn claim_file(fx: &Fixture, node_hex: &str) -> (std::path::PathBuf, ClaimBody) {
    let body = ClaimBody::new(ClaimFields {
        nonce: ChallengeId::from_bytes([3; 16]),
        node: key(node_hex).public(),
        claimant: key(OPERATOR_SECRET_HEX).public(),
        expires_at: UnixTime::from_secs(now().as_secs() + 300),
        base_revision: Revision::new(0),
        config_sha256: Sha256Digest::of(b"schema_version = 1\n"),
    });
    let path = fx.path("claim.json");
    write_mode(&path, body.as_bytes(), 0o644);
    (path, body)
}

// B8 -------------------------------------------------------------------------

#[test]
fn b8_setup_without_set_claims_with_the_seed_configuration() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = setup(&fx, &node, &[]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("revision: 1"), "{}", run.stdout);
    let requests = node.take();
    let challenge = requests
        .iter()
        .find(|r| r.path == "/api/v1/bootstrap/challenge")
        .expect("challenge sent");
    let body: serde_json::Value = serde_json::from_slice(&challenge.body).expect("json");
    assert_eq!(
        body["changes"],
        serde_json::json!([]),
        "explicit empty list"
    );
    assert!(requests.iter().any(|r| r.path == CLAIM), "claim sent");
}

// B7 -------------------------------------------------------------------------

#[test]
fn b7_any_127_8_literal_is_accepted() {
    let fx = Fixture::new();
    let node = FakeNode::start_on("127.0.0.2");
    let url = format!("http://127.0.0.2:{}", node.port);
    let run = fx.run(&url, &["status"]);
    assert_eq!(run.code, i32::from(exit::UNCONFIGURED), "{}", run.stderr);
    let requests = node.take();
    assert_eq!(
        requests[0].header("host"),
        Some(format!("127.0.0.2:{}", node.port).as_str())
    );
    for good in ["http://127.255.255.254:7460", "http://127.1.2.3"] {
        let parsed: Result<stratum_node_cli::LoopbackUrl, _> = good.parse();
        assert!(parsed.is_ok(), "{good} accepted");
    }
}

#[test]
fn b7_non_canonical_and_non_loopback_ipv4_forms_are_still_refused() {
    let fx = Fixture::new();
    for bad in [
        "http://127.1:7460",
        "http://127.0.0.01:7460",
        "http://0177.0.0.1:7460",
        "http://127.0.0.256:7460",
        "http://128.0.0.1:7460",
        "http://126.255.255.255:7460",
        "http://0.0.0.0:7460",
        "http://127.0.0.1.:7460",
    ] {
        let run = fx.run(bad, &["status"]);
        assert_eq!(run.code, i32::from(exit::USAGE), "{bad}: {}", run.stderr);
    }
}

// B4 -------------------------------------------------------------------------

#[test]
fn b4_localhost_is_dialled_on_127_0_0_1_and_keeps_its_host_header() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let url = format!("http://localhost:{}", node.port);
    let run = fx.run(&url, &["audit", "checkpoint"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = node.take();
    let hosts: Vec<&str> = requests[0]
        .headers
        .iter()
        .filter(|(name, _)| name == "host")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        hosts,
        [format!("localhost:{}", node.port)],
        "exactly one Host"
    );
    // The signature verified against http://localhost:<port>/…, the URL
    // the node rebuilds from Host.
    assert_eq!(requests[0].auth_error, None);
    assert_eq!(requests[0].signer, Some(key(OPERATOR_SECRET_HEX).public()));
}

// B1 -------------------------------------------------------------------------

#[test]
fn b1_sign_challenge_needs_an_expected_node() {
    let fx = Fixture::new();
    let (path, _) = claim_file(&fx, NODE_SECRET_HEX);
    let file = path.to_str().expect("utf8");
    let run = fx.run(
        "http://127.0.0.1:7460",
        &["sign-challenge", "--claim-body-file", file],
    );
    assert_eq!(run.code, i32::from(exit::USAGE), "{}", run.stderr);
    assert_eq!(run.stdout, "");
}

#[test]
fn b1_sign_challenge_refuses_a_claim_for_another_node() {
    let fx = Fixture::new();
    let (path, _) = claim_file(&fx, OTHER_SECRET_HEX);
    let expected = key(NODE_SECRET_HEX).public().to_string();
    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "sign-challenge",
            "--claim-body-file",
            path.to_str().expect("utf8"),
            "--expect-node",
            &expected,
        ],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(run.stdout.is_empty(), "no header printed");
}

#[test]
fn b1_sign_challenge_signs_only_for_the_claim_route() {
    let fx = Fixture::new();
    let (path, body) = claim_file(&fx, NODE_SECRET_HEX);
    let expected = key(NODE_SECRET_HEX).public().to_string();
    let file = path.to_str().expect("utf8");
    let run = fx.run(
        "http://127.0.0.1:7460/api/v1/config/apply",
        &[
            "sign-challenge",
            "--claim-body-file",
            file,
            "--expect-node",
            &expected,
        ],
    );
    assert_eq!(run.code, i32::from(exit::USAGE), "{}", run.stderr);
    assert_eq!(run.stdout, "");

    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "sign-challenge",
            "--claim-body-file",
            file,
            "--expect-node",
            &expected,
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    verify_request(
        run.stdout.trim_end(),
        &ExpectedRequest::new(
            "POST",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim",
            Some(body.as_bytes()),
        ),
        now(),
        &RequestPolicy::new(),
    )
    .expect("verifies");
}

// X2 / B2 --------------------------------------------------------------------

#[test]
fn x2_setup_with_another_expected_node_sends_no_token() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let run = setup(&fx, &node, &["--expect-node", &other]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    let requests = node.take();
    assert_eq!(requests.len(), 1, "only readyz was asked");
    assert_eq!(requests[0].path, "/readyz");
    assert!(requests
        .iter()
        .all(|r| r.header("stratum-bootstrap-token").is_none()));
}

#[test]
fn x2_setup_with_the_right_expected_node_claims() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let did = node.did().to_string();
    let run = setup(&fx, &node, &["--expect-node", &did]);
    assert_eq!(run.code, 0, "{}", run.stderr);
}

#[test]
fn x2_resume_with_another_expected_node_resends_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.drop_next_claim_response = true);
    let run = setup(&fx, &node, &[]);
    assert_ne!(run.code, 0, "lost response");
    let resume = fx.path("operator.nsec.setup-resume");
    assert!(resume.exists(), "resume file kept");
    node.take();

    let other = key(OTHER_SECRET_HEX).public().to_string();
    let run = setup(&fx, &node, &["--expect-node", &other]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        node.take().iter().all(|r| r.path != CLAIM),
        "no claim resent"
    );
    assert!(resume.exists(), "resume file kept for the right node");

    let did = node.did().to_string();
    let run = setup(&fx, &node, &["--expect-node", &did]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        lines(&node),
        [
            "GET /readyz HTTP/1.1",
            "POST /api/v1/bootstrap/claim HTTP/1.1"
        ]
    );
}

#[test]
fn b2_setup_refuses_a_preview_whose_text_differs_from_the_local_derivation() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.tamper = Tamper::PreviewText);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        node.take().iter().all(|r| r.path != CLAIM),
        "nothing signed or sent"
    );
}

#[test]
fn b2_show_text_prints_exactly_the_hashed_text() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = setup(&fx, &node, &["--set", "node.name=alpha", "--show-text"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let expected = stratum_node_config::preview(
        &stratum_node_config::schema().seed_text(),
        &[stratum_node_config::Change::new("node.name", "alpha")],
    )
    .expect("preview");
    assert!(
        run.stdout.contains(expected.text()),
        "full text shown: {}",
        run.stdout
    );
    let digest = Sha256Digest::of(expected.text().as_bytes()).to_string();
    assert!(run.stdout.contains(&digest), "{}", run.stdout);
}

// B3 -------------------------------------------------------------------------
// `Fixture::run` fails the test if the token appears in either stream.

#[test]
fn b3_a_token_reflected_in_an_error_is_redacted() {
    for json in [false, true] {
        let fx = Fixture::new();
        let node = FakeNode::start();
        node.with(|st| st.reflect = Reflect::InError);
        let mut extra = vec!["--set", "node.name=alpha"];
        if json {
            extra.push("--json");
        }
        let run = setup(&fx, &node, &extra);
        assert_eq!(run.code, i32::from(exit::UNAUTHORIZED), "{}", run.stderr);
        assert!(run.stderr.contains("<redacted>"), "{}", run.stderr);
    }
}

#[test]
fn b3_a_token_reflected_to_a_resent_claim_is_redacted() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.drop_next_claim_response = true);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_ne!(run.code, 0, "lost response");
    assert!(fx.path("operator.nsec.setup-resume").exists());
    node.with(|st| st.reflect = Reflect::InError);
    // The token now comes from the resume file only.
    std::fs::remove_file(&fx.token_file).expect("remove token file");
    let run = setup(&fx, &node, &[]);
    assert_eq!(run.code, i32::from(exit::UNAUTHORIZED), "{}", run.stderr);
    assert!(run.stderr.contains("<redacted>"), "{}", run.stderr);
}

#[test]
fn b3_a_token_reflected_in_a_success_response_is_not_echoed() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.reflect = Reflect::InSuccess);
    let run = setup(&fx, &node, &["--json", "--set", "node.name=alpha"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let value = run.json();
    assert_eq!(value["claimed"], true);
    assert!(value["result"].get("echo").is_none(), "{value}");
}

#[test]
fn b3_a_token_quoted_by_a_decoding_error_is_redacted() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.reflect = Reflect::InMistypedField);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, i32::from(exit::PROTOCOL), "{}", run.stderr);
    assert!(!run.stderr.contains(TOKEN));
}

// B5 -------------------------------------------------------------------------

#[test]
fn b5_backup_checks_the_signed_manifest_content() {
    for kind in [
        Manifest::UnrelatedContent,
        Manifest::WrongFormat,
        Manifest::WrongNodeInContent,
        Manifest::CheckpointMismatch,
    ] {
        let fx = Fixture::new();
        let node = FakeNode::start_bound();
        node.with(|st| st.manifest = kind);
        let run = fx.run(&node.url(), &["backup"]);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{kind:?}: {}",
            run.stderr
        );
        assert!(
            !run.stdout.contains("checkpoint:"),
            "{kind:?}: {}",
            run.stdout
        );
    }
}

#[test]
fn b5_backup_prints_the_manifest_facts() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["backup"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains(&format!("checkpoint: 6:{}", "cd".repeat(32))),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("config revision: 3"), "{}", run.stdout);
}

#[test]
fn x2_backup_with_another_expected_node_sends_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let other = key(OTHER_SECRET_HEX).public().to_string();
    let run = fx.run(&node.url(), &["backup", "--expect-node", &other]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert_eq!(lines(&node), ["GET /readyz HTTP/1.1"]);
}

// B6 -------------------------------------------------------------------------

/// Runs `f` on a thread and fails if it has not returned within 5 s, so a
/// regression that blocks on a FIFO fails instead of hanging the suite.
fn within_5s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _sent = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("returned without blocking")
}

#[test]
fn b6_a_fifo_is_refused_without_blocking() {
    let fx = Fixture::new();
    let fifo = fx.path("fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(made.success());
    let token_path = fifo.clone();
    let token =
        within_5s(move || stratum_node_cli::BootstrapToken::read_file(&token_path).is_err());
    assert!(token, "token read refuses a fifo");
    let key_path = fifo;
    let key = within_5s(move || stratum_node_cli::load_key_file(&key_path).is_err());
    assert!(key, "key read refuses a fifo");
}
