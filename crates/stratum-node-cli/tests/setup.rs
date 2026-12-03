//! `stratum setup`: the bootstrap claim, local refusal of bad claim bodies,
//! and the resume file.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use stratum_node_cli::exit;
use stratum_node_core::{ClaimBody, Sha256Digest};
use support::{
    assert_headers, assert_signed_by_operator, key, FakeNode, Fixture, Tamper, CLAIM,
    OPERATOR_SECRET_HEX, TOKEN,
};

/// Runs `stratum setup --yes` with the fixture's token file.
fn setup(fx: &Fixture, node: &FakeNode, extra: &[&str]) -> support::Run {
    let token = fx.token_file.to_str().expect("utf8").to_owned();
    let mut args = vec!["setup", "--token-file", token.as_str(), "--yes"];
    args.extend_from_slice(extra);
    fx.run(&node.url(), &args)
}

/// The default resume file.
fn resume_path(fx: &Fixture) -> std::path::PathBuf {
    fx.path("operator.nsec.setup-resume")
}

#[test]
fn setup_claims_the_node_with_exact_requests() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let admin = key(OPERATOR_SECRET_HEX).public();
    assert!(
        run.stdout.contains(&format!("administrator: {admin}")),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("revision: 1"), "{}", run.stdout);
    assert!(
        run.stdout.contains("public config hash: "),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("+name = \"alpha\""),
        "diff shown: {}",
        run.stdout
    );
    for field in [
        "node:",
        "claimant:",
        "nonce:",
        "expires at:",
        "base revision:",
        "config sha256:",
    ] {
        assert!(
            run.stderr.contains(field),
            "claim field {field}: {}",
            run.stderr
        );
    }
    assert!(!resume_path(&fx).exists(), "resume file deleted on success");

    let requests = node.take();
    let lines: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "GET /readyz HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1",
            "POST /api/v1/bootstrap/challenge HTTP/1.1",
            "POST /api/v1/bootstrap/claim HTTP/1.1",
        ]
    );
    assert_headers(&requests[1], node.port, &["content-type", "content-length"]);
    assert_eq!(
        requests[1].signer, None,
        "preview before binding is unsigned"
    );
    let challenge = &requests[2];
    assert_headers(challenge, node.port, &["content-type", "content-length"]);
    assert_eq!(
        String::from_utf8_lossy(&challenge.body),
        format!(
            r#"{{"did":"{admin}","base_revision":0,"changes":[{{"path":"node.name","value":"alpha"}}]}}"#
        )
    );
    let claim = &requests[3];
    assert_headers(
        claim,
        node.port,
        &[
            "authorization",
            "content-type",
            "content-length",
            "stratum-bootstrap-token",
        ],
    );
    assert_eq!(claim.header("stratum-bootstrap-token"), Some(TOKEN));
    assert_signed_by_operator(claim);
    let issued = node.with(|st| st.issued.clone()).expect("issued");
    assert_eq!(claim.body, issued.as_bytes(), "claim body sent verbatim");
    assert_eq!(node.with(|st| st.admin), Some(admin));
}

#[test]
fn setup_refuses_bad_claim_bodies_and_sends_no_claim() {
    for (tamper, needle) in [
        (Tamper::OtherClaimant, "different claimant"),
        (Tamper::OtherNode, "different node"),
        (Tamper::Expired, "expired"),
        (Tamper::ConfigHash, "config_sha256"),
        (Tamper::ClaimUrl, "claim url"),
        (Tamper::NonceMismatch, "nonce"),
    ] {
        let fx = Fixture::new();
        let node = FakeNode::start();
        node.with(|st| st.tamper = tamper);
        let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{tamper:?}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(needle), "{tamper:?}: {}", run.stderr);
        assert!(
            node.take().iter().all(|r| r.path != CLAIM),
            "{tamper:?}: no claim request"
        );
        assert!(!resume_path(&fx).exists(), "{tamper:?}: no resume file");
        assert_eq!(node.with(|st| st.admin), None);
    }
}

#[test]
fn setup_without_confirmation_claims_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let token = fx.token_file.to_str().expect("utf8").to_owned();
    let run = fx.run(
        &node.url(),
        &["setup", "--token-file", &token, "--set", "node.name=alpha"],
    );
    assert_eq!(
        run.code,
        i32::from(exit::NOT_CONFIRMED),
        "stderr: {}",
        run.stderr
    );
    assert!(node.take().iter().all(|r| r.path != CLAIM));
    assert!(!resume_path(&fx).exists());
}

#[test]
fn setup_refuses_a_configured_node() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert_eq!(node.take().len(), 1, "only readyz");
}

#[test]
fn setup_with_an_invalid_initial_config_stops_after_preview() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = setup(&fx, &node, &["--set", "limits.max_body_bytes=0"]);
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    let paths: Vec<String> = node.take().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, ["/readyz", "/api/v1/config/preview"]);
}

#[test]
fn setup_with_a_bad_token_file_touches_nothing() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    fs::remove_file(&fx.token_file).expect("remove");
    support::write_mode(&fx.token_file, b"not-a-token\n", 0o600);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, i32::from(exit::FAILURE), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("token file"), "{}", run.stderr);
    assert!(
        node.take().is_empty(),
        "no request before the token is read"
    );

    let missing = Fixture::new();
    fs::remove_file(&missing.token_file).expect("remove");
    let run = setup(&missing, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, i32::from(exit::FAILURE), "stderr: {}", run.stderr);
}

#[test]
fn a_lost_response_is_recovered_by_resending_the_identical_request() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.drop_next_claim_response = true);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNREACHABLE),
        "stderr: {}",
        run.stderr
    );
    let resume = resume_path(&fx);
    assert!(resume.exists(), "resume file kept after a lost response");
    let mode = fs::metadata(&resume)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(
        run.stderr.contains("rerun the same command"),
        "{}",
        run.stderr
    );
    let first = node.take().pop().expect("first claim");
    assert_eq!(first.path, CLAIM);
    // The node committed: the token file would now be gone.
    fs::remove_file(&fx.token_file).expect("remove token");

    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("resending the saved claim"),
        "{}",
        run.stderr
    );
    assert!(run.stdout.contains("revision: 1"), "{}", run.stdout);
    assert!(!resume.exists(), "deleted after success");

    let requests = node.take();
    assert_eq!(requests.len(), 1, "only the claim is resent");
    let second = &requests[0];
    assert_eq!(second.request_line, first.request_line);
    assert_eq!(second.body, first.body, "identical body");
    assert_eq!(
        second.header("authorization"),
        first.header("authorization"),
        "identical signature"
    );
    assert_eq!(second.header("stratum-bootstrap-token"), Some(TOKEN));
    assert_eq!(second.header_names(), first.header_names());
}

#[test]
fn a_definitive_refusal_discards_the_resume_file() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.token_valid = false);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNAUTHORIZED),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("unauthorized: bad bootstrap token"),
        "{}",
        run.stderr
    );
    assert!(
        !resume_path(&fx).exists(),
        "a 4xx can never succeed on resend"
    );
}

#[test]
fn a_server_error_keeps_the_resume_file() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.force(
        CLAIM,
        500,
        r#"{"error":{"code":"internal","message":"disk full"}}"#,
    );
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(
        run.code,
        i32::from(exit::INTERNAL),
        "stderr: {}",
        run.stderr
    );
    assert!(resume_path(&fx).exists(), "a 5xx may succeed on resend");
}

#[test]
fn an_explicit_resume_file_is_used_and_a_wide_one_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.drop_next_claim_response = true);
    let resume = fx.path("claim.resume");
    let resume_arg = resume.to_str().expect("utf8").to_owned();
    let run = setup(
        &fx,
        &node,
        &["--set", "node.name=alpha", "--resume-file", &resume_arg],
    );
    assert_eq!(
        run.code,
        i32::from(exit::UNREACHABLE),
        "stderr: {}",
        run.stderr
    );
    assert!(resume.exists());
    fs::set_permissions(&resume, fs::Permissions::from_mode(0o644)).expect("chmod");
    node.take();
    let run = setup(&fx, &node, &["--resume-file", &resume_arg]);
    assert_eq!(run.code, i32::from(exit::FAILURE), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("wider than 0600"), "{}", run.stderr);
    assert!(node.take().is_empty(), "nothing resent from a wide file");
}

#[test]
fn a_resume_file_for_another_url_is_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    node.with(|st| st.drop_next_claim_response = true);
    let run = setup(&fx, &node, &["--set", "node.name=alpha"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNREACHABLE),
        "stderr: {}",
        run.stderr
    );
    let other = FakeNode::start();
    let token = fx.token_file.to_str().expect("utf8").to_owned();
    let run = fx.run(&other.url(), &["setup", "--token-file", &token, "--yes"]);
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
    assert!(other.take().is_empty());
}

#[test]
fn the_claim_body_hash_matches_the_previewed_text() {
    // The fake node hashes the same text its preview returns, as the real
    // controller must; this pins the check the client relies on.
    let fx = Fixture::new();
    let node = FakeNode::start();
    let run = setup(&fx, &node, &["--set", "node.name=alpha", "--json"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    let text = value["preview"]["text"].as_str().expect("text");
    assert_eq!(
        value["claim"]["config_sha256"],
        Sha256Digest::of(text.as_bytes()).to_string()
    );
    assert_eq!(value["claimed"], true);
    assert_eq!(
        value["result"]["administrator"],
        key(OPERATOR_SECRET_HEX).public().to_string()
    );
    let issued: ClaimBody = node.with(|st| st.issued.clone()).expect("issued");
    assert_eq!(value["claim"]["nonce"], issued.nonce().to_string());
}
