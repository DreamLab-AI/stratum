//! `stratum sign-challenge` (offline), `stratum audit checkpoint` and
//! `stratum backup` with manifest verification.

mod support;

use stratum_node_cli::exit;
use stratum_node_core::{
    verify_request, ChallengeId, ClaimBody, ClaimFields, ExpectedRequest, RequestPolicy, Revision,
    Sha256Digest, UnixTime,
};
use support::{
    assert_headers, assert_signed_by_operator, key, now, write_mode, FakeNode, Fixture, Manifest,
    NODE_SECRET_HEX, OPERATOR_SECRET_HEX, OTHER_SECRET_HEX,
};

/// Writes a claim body naming `claimant_hex`'s key and returns it.
fn claim_file(
    fx: &Fixture,
    claimant_hex: &str,
    expires_in: i64,
    trailing: &str,
) -> (std::path::PathBuf, ClaimBody) {
    let expires = now()
        .as_secs()
        .checked_add_signed(expires_in)
        .expect("time");
    let body = ClaimBody::new(ClaimFields {
        nonce: ChallengeId::from_bytes([3; 16]),
        node: key(NODE_SECRET_HEX).public(),
        claimant: key(claimant_hex).public(),
        expires_at: UnixTime::from_secs(expires),
        base_revision: Revision::new(0),
        config_sha256: Sha256Digest::of(b"schema_version = 1\n"),
    });
    let path = fx.path("claim.json");
    let mut bytes = body.as_bytes().to_vec();
    bytes.extend_from_slice(trailing.as_bytes());
    write_mode(&path, &bytes, 0o644);
    (path, body)
}

#[test]
fn sign_challenge_prints_a_header_that_verifies_offline() {
    let fx = Fixture::new();
    let (path, body) = claim_file(&fx, OPERATOR_SECRET_HEX, 300, "");
    let claim_url = "http://127.0.0.1:7460/api/v1/bootstrap/claim";
    // Port 9 has no listener: the command must not need the network.
    for url in [claim_url, "http://127.0.0.1:7460"] {
        let run = fx.run(
            "http://127.0.0.1:9",
            &[
                "sign-challenge",
                "--expect-node",
                &support::node_did_text(),
                "--claim-body-file",
                path.to_str().expect("utf8"),
                "--url",
                url,
            ],
        );
        assert_eq!(run.code, 0, "{url}: {}", run.stderr);
        let header = run.stdout.trim_end();
        assert_eq!(run.stdout.lines().count(), 1, "stdout is the header only");
        let verified = verify_request(
            header,
            &ExpectedRequest::new("POST", claim_url, Some(body.as_bytes())),
            now(),
            &RequestPolicy::new(),
        )
        .expect("verifies");
        assert_eq!(verified.signer(), key(OPERATOR_SECRET_HEX).public());
        assert!(run.stderr.contains("claimant:"), "{}", run.stderr);
    }
}

#[test]
fn sign_challenge_json_and_trailing_newline_warning() {
    let fx = Fixture::new();
    let (path, _) = claim_file(&fx, OPERATOR_SECRET_HEX, 300, "\n");
    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "--json",
            "sign-challenge",
            "--expect-node",
            &support::node_did_text(),
            "--claim-body-file",
            path.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stderr.contains("ends in whitespace"), "{}", run.stderr);
    let value = run.json();
    assert_eq!(value["url"], "http://127.0.0.1:7460/api/v1/bootstrap/claim");
    assert_eq!(value["method"], "POST");
    let header = value["authorization"].as_str().expect("header");
    let bytes = std::fs::read(&path).expect("read");
    verify_request(
        header,
        &ExpectedRequest::new(
            "POST",
            "http://127.0.0.1:7460/api/v1/bootstrap/claim",
            Some(&bytes),
        ),
        now(),
        &RequestPolicy::new(),
    )
    .expect("signed over the exact file bytes");
}

#[test]
fn sign_challenge_refuses_another_claimant_or_an_expired_body() {
    let fx = Fixture::new();
    let (path, _) = claim_file(&fx, OTHER_SECRET_HEX, 300, "");
    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "sign-challenge",
            "--expect-node",
            &support::node_did_text(),
            "--claim-body-file",
            path.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(run.stdout.is_empty(), "no header printed");

    let fx = Fixture::new();
    let (path, _) = claim_file(&fx, OPERATOR_SECRET_HEX, -5, "");
    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "sign-challenge",
            "--expect-node",
            &support::node_did_text(),
            "--claim-body-file",
            path.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, i32::from(exit::REFUSED), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("expired"), "{}", run.stderr);

    let fx = Fixture::new();
    let path = fx.path("junk.json");
    write_mode(&path, b"{\"version\":1}", 0o644);
    let run = fx.run(
        "http://127.0.0.1:7460",
        &[
            "sign-challenge",
            "--expect-node",
            &support::node_did_text(),
            "--claim-body-file",
            path.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, i32::from(exit::FAILURE), "stderr: {}", run.stderr);
}

#[test]
fn audit_checkpoint_is_a_signed_get() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["audit", "checkpoint"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(
        run.stdout,
        format!("5:{}\nnode: {}\n", "ab".repeat(32), node.did())
    );
    let requests = node.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].request_line,
        "GET /api/v1/audit/checkpoint HTTP/1.1"
    );
    assert_headers(&requests[0], node.port, &["authorization"]);
    assert_signed_by_operator(&requests[0]);
}

#[test]
fn audit_checkpoint_with_another_key_is_unauthorized() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.admin = Some(key(OTHER_SECRET_HEX).public()));
    let run = fx.run(&node.url(), &["audit", "checkpoint"]);
    assert_eq!(
        run.code,
        i32::from(exit::UNAUTHORIZED),
        "stderr: {}",
        run.stderr
    );
}

#[test]
fn tu32_audit_tail_is_a_signed_get_and_sanitizes_output() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(
        &node.url(),
        &["audit", "tail", "--after", "1", "--limit", "2"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("#2  1700000002  config.applied"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("#3  1700000003  member.reserved"),
        "{}",
        run.stdout
    );
    assert!(
        !run.stdout.contains('\x1b'),
        "ESC sanitized: {:?}",
        run.stdout
    );
    assert!(
        !run.stdout.contains('\u{202e}'),
        "RLO sanitized: {:?}",
        run.stdout
    );
    assert!(
        !run.stdout.contains('\x07'),
        "BEL sanitized: {:?}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("more records available (latest sequence 5)"),
        "{}",
        run.stdout
    );
    let requests = node.take();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].request_line,
        "GET /api/v1/audit/records?after=1&limit=2 HTTP/1.1"
    );
    assert_headers(&requests[0], node.port, &["authorization"]);
    assert_signed_by_operator(&requests[0]);
}

#[test]
fn backup_verifies_the_manifest_and_prints_directory_and_checkpoint() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["backup", "--operation-id", "backup-1"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains("directory: /var/lib/stratum/backups/backup-1-0a0b0c0d"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains(&format!("checkpoint: 6:{}", "cd".repeat(32))),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains(&node.did().to_string()),
        "{}",
        run.stdout
    );

    let requests = node.take();
    let lines: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        lines,
        ["GET /readyz HTTP/1.1", "POST /api/v1/backup HTTP/1.1"]
    );
    let backup = &requests[1];
    assert_headers(
        backup,
        node.port,
        &["authorization", "content-type", "content-length"],
    );
    assert_signed_by_operator(backup);
    assert_eq!(
        String::from_utf8_lossy(&backup.body),
        format!(r#"{{"node":"{}","operation_id":"backup-1"}}"#, node.did())
    );
}

#[test]
fn backup_refuses_a_manifest_from_another_key_or_with_a_bad_signature() {
    for (manifest, needle) in [
        (Manifest::OtherKey, "not by the node"),
        (Manifest::BadSignature, "not a validly signed"),
    ] {
        let fx = Fixture::new();
        let node = FakeNode::start_bound();
        node.with(|st| st.manifest = manifest);
        let run = fx.run(&node.url(), &["backup"]);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{manifest:?}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(needle), "{manifest:?}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{manifest:?}");
    }
}

/// A node with pods writes manifest format 2: the Step 1 files, the pod
/// archive and its entry and byte counts. Found by the end-to-end run, where
/// the real controller's format 2 manifest was refused after the backup had
/// been taken.
#[test]
fn backup_accepts_the_format_two_manifest_of_a_node_with_pods() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.manifest = Manifest::WithPods);
    let run = fx.run(&node.url(), &["backup"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout.contains("pod archive: 12 entries, 3456 bytes"),
        "{}",
        run.stdout
    );
    let run = fx.run(&node.url(), &["--json", "backup"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).expect("json");
    assert_eq!(
        report["pod_archive"],
        serde_json::json!({"entries": 12, "bytes": 3456})
    );
}

/// A format 2 manifest must list the pod archive and describe it, and a
/// format 1 manifest must not describe one.
#[test]
fn backup_refuses_an_inconsistent_pods_manifest() {
    for (manifest, needle) in [
        (Manifest::PodsWithoutFacts, "not a stratum backup manifest"),
        (Manifest::FactsInFormatOne, "not a stratum backup manifest"),
        (
            Manifest::PodsWithoutArchiveFile,
            "does not list exactly stratum.db, stratum.toml, node-key.age, pods.tar.zst.age",
        ),
    ] {
        let fx = Fixture::new();
        let node = FakeNode::start_bound();
        node.with(|st| st.manifest = manifest);
        let run = fx.run(&node.url(), &["backup"]);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{manifest:?}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(needle), "{manifest:?}: {}", run.stderr);
    }
}

/// The Step 3b controller writes format 3: the store snapshot and the
/// configuration sealed to the backup recipients, the keystore export, and
/// the signer's export recipients. Without pods there is no pod archive.
#[test]
fn backup_accepts_the_format_three_manifest_without_pods() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.manifest = Manifest::Sealed);
    let run = fx.run(&node.url(), &["backup"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains("keystore sealed to 2 signer recipient(s)"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains("pod archive"), "{}", run.stdout);
    let run = fx.run(&node.url(), &["--json", "backup"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).expect("json");
    assert_eq!(report["pod_archive"], serde_json::Value::Null);
    assert_eq!(
        report["keystore_recipients"],
        serde_json::json!(["age1pq1first", "age1pq1second"])
    );
}

/// Format 3 of a node with pods lists the pod archive after the sealed
/// files and describes it.
#[test]
fn backup_accepts_the_format_three_manifest_with_pods() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.manifest = Manifest::SealedWithPods);
    let run = fx.run(&node.url(), &["--json", "backup"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).expect("json");
    assert_eq!(
        report["pod_archive"],
        serde_json::json!({"entries": 12, "bytes": 3456})
    );
}

/// A format 3 manifest must list exactly the sealed files, and the pod
/// archive exactly when it describes one.
#[test]
fn backup_refuses_a_format_three_manifest_with_a_wrong_file_list() {
    for (manifest, needle) in [
        (
            Manifest::SealedWithPlainFiles,
            "does not list exactly stratum.db.age, stratum.toml.age, node-key.age",
        ),
        (
            Manifest::SealedFactsWithoutArchiveFile,
            "does not list exactly stratum.db.age, stratum.toml.age, node-key.age, \
             pods.tar.zst.age",
        ),
        (
            Manifest::SealedArchiveFileWithoutFacts,
            "does not list exactly stratum.db.age, stratum.toml.age, node-key.age",
        ),
    ] {
        let fx = Fixture::new();
        let node = FakeNode::start_bound();
        node.with(|st| st.manifest = manifest);
        let run = fx.run(&node.url(), &["backup"]);
        assert_eq!(
            run.code,
            i32::from(exit::REFUSED),
            "{manifest:?}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(needle), "{manifest:?}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{manifest:?}");
    }
}

/// A format version the client does not know is refused before the rest is
/// read.
#[test]
fn backup_refuses_an_unknown_format_version() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.manifest = Manifest::FormatFour);
    let run = fx.run(&node.url(), &["backup"]);
    assert_eq!(run.code, i32::from(exit::REFUSED), "{}", run.stderr);
    assert!(
        run.stderr
            .contains("format version 4; this client reads versions 1, 2 and 3"),
        "{}",
        run.stderr
    );
}

#[test]
fn backup_refused_by_the_node_exits_19() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| st.backup_refused = true);
    let run = fx.run(&node.url(), &["backup"]);
    assert_eq!(
        run.code,
        i32::from(exit::BACKUP_REFUSED),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("backup_refused: no backup recipient"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("operation id: op-"), "{}", run.stderr);
}

#[test]
fn backup_rejects_a_bad_operation_id_before_sending() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["backup", "--operation-id", "has space"]);
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
    assert!(node.take().is_empty());
}
