//! E1.12: the node key, the bootstrap token and the backup identity never
//! appear in responses, error bodies, command output or captured tracing,
//! on success and failure paths alike.

use std::path::Path;

use base64::Engine as _;
use serde_json::json;

use stratum_controller::{ManualClock, ServeOptions};
use stratum_node_core::{DidNostr, UnixTime};

use crate::backup::{contains, encodings, node_key_bytes};
use crate::common::{
    admin, apply, apply_body, backup_body, captured, challenge, claim_request, initial_changes,
    other, output_text, pq_identity, read_token, sign, stratumd, write_0600, Req, Resp, Server, T0,
};

fn record(seen: &mut Vec<u8>, resp: &Resp) {
    for (name, value) in &resp.headers {
        seen.extend_from_slice(name.as_bytes());
        seen.extend_from_slice(value.as_bytes());
    }
    seen.extend_from_slice(&resp.body);
}

fn run(seen: &mut Vec<u8>, args: &[&str]) {
    let output = stratumd(args);
    seen.extend_from_slice(output_text(&output).as_bytes());
}

fn path(p: &Path) -> &str {
    p.to_str().expect("utf-8 path")
}

/// E1.12: drive every route and offline command, including failures, and
/// search everything captured for every encoding of every secret.
#[test]
fn e1_12_secrets_never_appear_in_output() {
    let (volume, server) = Server::fresh();
    let token = read_token(&server.state);
    let key = node_key_bytes(&volume.signer.keys, &server.node_did);
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    let mut seen = Vec::new();
    let send = |seen: &mut Vec<u8>, req: &Req| {
        let resp = server.send(req);
        record(seen, &resp);
        resp
    };

    // Before binding: open routes, preview and challenge in good and bad
    // forms, refused policy cases, and every failing claim.
    for p in [
        "/healthz",
        "/readyz",
        "/setup",
        "/setup/setup.js",
        "/setup/setup.css",
        "/api/v1/config/schema",
        "/nope",
    ] {
        send(&mut seen, &Req::get(p));
    }
    send(&mut seen, &Req::get("/healthz").host("evil.example"));
    send(
        &mut seen,
        &Req::get("/readyz").header("Origin", "http://evil.example"),
    );
    send(
        &mut seen,
        &Req::new("POST", "/api/v1/config/preview")
            .header("Content-Type", "text/plain")
            .body(b"{}"),
    );
    send(
        &mut seen,
        &Req::post("/api/v1/config/preview", &vec![b'x'; 300 * 1024]),
    );
    send(
        &mut seen,
        &Req::post("/api/v1/config/preview", b"{not json"),
    );
    send(
        &mut seen,
        &Req::post(
            "/api/v1/config/preview",
            json!({"base_revision": 0, "changes": [{"path": "limits.max_body_bytes", "value": 1}]})
                .to_string()
                .as_bytes(),
        ),
    );
    send(
        &mut seen,
        &Req::post("/api/v1/bootstrap/challenge", b"{\"did\":\"nope\"}"),
    );
    let mut changes = initial_changes(&volume);
    changes
        .as_array_mut()
        .expect("array")
        .push(json!({"path": "backup.age_recipients", "value": [recipient]}));
    let bad = challenge(
        &server,
        &admin().public(),
        0,
        &json!([{"path": "listen.address", "value": "0.0.0.0:1"}]),
    );
    record(&mut seen, &bad);
    let issued = challenge(&server, &admin().public(), 0, &changes);
    record(&mut seen, &issued);
    let issued = issued.json();
    send(
        &mut seen,
        &claim_request(&server, &admin(), &issued, Some(&"f".repeat(64))),
    );
    send(
        &mut seen,
        &claim_request(&server, &admin(), &issued, Some("short")),
    );
    send(&mut seen, &claim_request(&server, &admin(), &issued, None));
    send(
        &mut seen,
        &claim_request(&server, &other(), &issued, Some(&token)),
    );
    let body = issued["claim_body"].as_str().expect("body").as_bytes();
    let stale = sign(
        &admin(),
        "POST",
        &server.url("/api/v1/bootstrap/claim"),
        Some(body),
        server.now() - 61,
    );
    send(
        &mut seen,
        &Req::post("/api/v1/bootstrap/claim", body)
            .header("Authorization", &stale)
            .header("Stratum-Bootstrap-Token", &token),
    );
    send(
        &mut seen,
        &Req::post("/api/v1/bootstrap/claim", b"{}")
            .header("Authorization", "Nostr !!!")
            .header("Stratum-Bootstrap-Token", &token),
    );
    for p in ["/api/v1/config", "/api/v1/audit/checkpoint"] {
        send(&mut seen, &server.signed_get(&admin(), p));
    }
    send(
        &mut seen,
        &server.signed_post(&admin(), "/api/v1/backup", &backup_body(&server, "pre")),
    );

    // The claim, its replay, and every administrator route after binding.
    let claim = claim_request(&server, &admin(), &issued, Some(&token));
    send(&mut seen, &claim);
    send(&mut seen, &claim);
    for p in [
        "/api/v1/config",
        "/api/v1/audit/checkpoint",
        "/setup",
        "/readyz",
    ] {
        send(&mut seen, &server.signed_get(&admin(), p));
        send(&mut seen, &server.signed_get(&other(), p));
    }
    record(
        &mut seen,
        &apply(
            &server,
            &admin(),
            1,
            "s-ok",
            &json!([{"path": "secrets.pod_admin_key_ref", "value": "vault:x"}]),
        ),
    );
    record(
        &mut seen,
        &apply(
            &server,
            &admin(),
            1,
            "s-stale",
            &json!([{"path": "node.name", "value": "y"}]),
        ),
    );
    record(
        &mut seen,
        &apply(
            &server,
            &admin(),
            2,
            "s-bad",
            &json!([{"path": "limits.max_body_bytes", "value": 1}]),
        ),
    );
    send(
        &mut seen,
        &server.signed_post(
            &admin(),
            "/api/v1/config/apply",
            &apply_body(&server, 2, "s-ok", &json!([])),
        ),
    );
    send(
        &mut seen,
        &server.signed_post(
            &admin(),
            "/api/v1/config/preview",
            json!({"base_revision": 2, "changes": []})
                .to_string()
                .as_bytes(),
        ),
    );
    send(
        &mut seen,
        &server.signed_post(
            &admin(),
            "/api/v1/bootstrap/challenge",
            json!({"did": admin().public().to_string(), "base_revision": 2, "changes": []})
                .to_string()
                .as_bytes(),
        ),
    );
    let backup = server.signed_post(
        &admin(),
        "/api/v1/backup",
        &backup_body(&server, "s-backup"),
    );
    let made = send(&mut seen, &backup);
    assert_eq!(made.status, 200, "backup: {}", made.text());
    send(&mut seen, &backup);
    let backup_dir = std::path::PathBuf::from(made.json()["directory"].as_str().expect("dir"));
    seen.extend_from_slice(server.handle_debug().as_bytes());
    let node = server.node_did.to_string();
    server.stop();

    // Offline commands, succeeding and failing.
    let work = tempfile::tempdir().expect("work");
    let id_file = work.path().join("id.txt");
    write_0600(&id_file, &identity);
    let (wrong_identity, _) = pq_identity();
    let wrong_file = work.path().join("wrong.txt");
    write_0600(&wrong_file, &wrong_identity);
    let restored = work.path().join("restored");
    let state_arg = path(&volume.state);
    run(&mut seen, &["audit", "verify", "--state-dir", state_arg]);
    run(
        &mut seen,
        &[
            "audit",
            "verify",
            "--state-dir",
            state_arg,
            "--checkpoint",
            &format!("999:{}", "0".repeat(64)),
        ],
    );
    let restored_keys = work.path().join("restored-keys");
    run(
        &mut seen,
        &[
            "restore",
            "--from",
            path(&backup_dir),
            "--state-dir",
            path(&work.path().join("x")),
            "--keys-dir",
            path(&work.path().join("x-keys")),
            "--identity-file",
            path(&wrong_file),
            "--signer-identity-file",
            path(&wrong_file),
            "--expect-node-did",
            &node,
        ],
    );
    run(
        &mut seen,
        &[
            "restore",
            "--from",
            path(&backup_dir),
            "--state-dir",
            path(&restored),
            "--keys-dir",
            path(&restored_keys),
            "--identity-file",
            path(&id_file),
            "--signer-identity-file",
            path(&id_file),
            "--expect-node-did",
            &node,
        ],
    );
    let mut restored_signer = crate::common::TestSigner::start(
        restored_keys,
        work.path().join("restored-admin.sock"),
        work.path().join("restored-app.sock"),
    );
    run(
        &mut seen,
        &[
            "verify-restore",
            "--state-dir",
            path(&restored),
            "--signer-admin-socket",
            path(&restored_signer.admin_sock),
            "--expect-node-did",
            &node,
            "--backup",
            path(&backup_dir),
        ],
    );
    run(
        &mut seen,
        &[
            "verify-restore",
            "--state-dir",
            path(&restored),
            "--signer-admin-socket",
            path(&restored_signer.admin_sock),
            "--expect-node-did",
            &other().public().to_string(),
            "--backup",
            path(&backup_dir),
        ],
    );
    run(
        &mut seen,
        &["serve", "--state-dir", state_arg, "--listen", "0.0.0.0:1"],
    );
    let mut extra_tokens = Vec::new();
    debug_of_failures(
        &mut seen,
        &mut extra_tokens,
        &backup_dir,
        &restored,
        &restored_signer.admin_sock,
        &volume.state,
        &wrong_file,
        &node,
    );
    restored_signer.stop();
    // A first start with the signer down is refused (the store names no
    // node yet); the restored store names the node, so it starts degraded
    // (review S02) and its readiness answer is searched too.
    let never_started = work.path().join("never-started");
    run(
        &mut seen,
        &[
            "serve",
            "--state-dir",
            path(&never_started),
            "--signer-admin-socket",
            path(&restored_signer.admin_sock),
            "--listen",
            "127.0.0.1:0",
        ],
    );
    match Server::try_start(
        &restored,
        &restored_signer.admin_sock,
        &ManualClock::new(T0),
    ) {
        Ok(degraded) => {
            let ready = degraded.get("/readyz");
            assert_eq!(ready.status, 503, "degraded without the signer");
            record(&mut seen, &ready);
            degraded.stop();
        }
        Err(err) => panic!("a restored store starts degraded without the signer: {err:?}"),
    }

    let logs = captured();
    assert!(
        contains(&logs, b"administrator bound"),
        "tracing was captured from this test"
    );
    let mut needles = encodings(&key);
    needles.push(token.clone().into_bytes());
    needles.push(token.to_uppercase().into_bytes());
    needles.push(
        base64::engine::general_purpose::STANDARD
            .encode(&token)
            .into_bytes(),
    );
    needles.extend(encodings(&hex::decode(&token).expect("token hex")));
    for extra in &extra_tokens {
        needles.push(extra.clone().into_bytes());
        needles.extend(encodings(&hex::decode(extra).expect("token hex")));
    }
    needles.push(identity.clone().into_bytes());
    needles.push(identity.to_lowercase().into_bytes());
    for (i, needle) in needles.iter().enumerate() {
        assert!(
            !contains(&seen, needle),
            "secret encoding {i} found in responses or command output"
        );
        assert!(
            !contains(&logs, needle),
            "secret encoding {i} found in tracing output"
        );
    }
}

/// Appends the `Debug` and `Display` text of real failure values from the
/// library: boot refusals, restore refusals, verify-restore and audit
/// verification failures, and the options type.
#[expect(
    clippy::too_many_arguments,
    reason = "test helper inspects error formatting across all failure paths"
)]
fn debug_of_failures(
    seen: &mut Vec<u8>,
    extra_tokens: &mut Vec<String>,
    backup_dir: &Path,
    restored: &Path,
    restored_signer_admin: &Path,
    state: &Path,
    wrong_identity: &Path,
    node: &str,
) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut push = |text: String| seen.extend_from_slice(text.as_bytes());
    let node: DidNostr = node.parse().expect("did");
    let now = UnixTime::from_secs(T0);
    let work = tempfile::tempdir().expect("work");

    // A token file with a wide mode refuses the start.
    let (wide, server) = Server::fresh();
    extra_tokens.push(read_token(&wide.state));
    server.stop();
    std::fs::set_permissions(
        wide.state.join("bootstrap-token"),
        std::fs::Permissions::from_mode(0o644),
    )
    .expect("chmod");
    match Server::try_start(&wide.state, wide.signer_admin(), &ManualClock::new(T0)) {
        Err(err) => push(format!("{err:?} {err}")),
        Ok(_) => panic!("a 0644 token file must refuse the start"),
    }
    push(format!(
        "{:?}",
        ServeOptions::new(&wide.state, wide.signer_admin())
    ));

    let restore_wrong = stratum_controller::restore(
        backup_dir,
        &work.path().join("a"),
        &work.path().join("a-keys"),
        wrong_identity,
        wrong_identity,
        &node,
        now,
    );
    push(format!(
        "{:?} {}",
        restore_wrong,
        restore_wrong
            .as_ref()
            .map_or_else(ToString::to_string, |_| String::new())
    ));
    let tampered = work.path().join("tampered");
    std::fs::create_dir(&tampered).expect("dir");
    for name in crate::common::listing(backup_dir) {
        std::fs::copy(backup_dir.join(&name), tampered.join(&name)).expect("copy");
    }
    std::fs::write(tampered.join("manifest.json"), b"{\"not\":\"a manifest\"}").expect("tamper");
    let restore_tampered = stratum_controller::restore(
        &tampered,
        &work.path().join("b"),
        &work.path().join("b-keys"),
        wrong_identity,
        wrong_identity,
        &node,
        now,
    );
    assert!(restore_tampered.is_err(), "tampered manifest refused");
    push(format!("{restore_tampered:?}"));

    let wrong_did = other().public();
    let verify_wrong =
        stratum_controller::verify_restore(restored, restored_signer_admin, &wrong_did, backup_dir);
    assert!(
        verify_wrong.is_err(),
        "verify-restore with the wrong DID fails"
    );
    push(format!("{verify_wrong:?}"));

    let truncated = work.path().join("truncated");
    std::fs::create_dir(&truncated).expect("dir");
    std::fs::copy(state.join("stratum.db"), truncated.join("stratum.db")).expect("copy db");
    let full = stratum_controller::audit_verify(&truncated, None).expect("intact copy verifies");
    let conn = rusqlite::Connection::open(truncated.join("stratum.db")).expect("sqlite");
    conn.execute_batch("DELETE FROM audit WHERE seq = (SELECT max(seq) FROM audit)")
        .expect("truncate");
    drop(conn);
    let audit = stratum_controller::audit_verify(&truncated, Some(full));
    assert!(audit.is_err(), "truncation detected");
    push(format!("{audit:?}"));
}
