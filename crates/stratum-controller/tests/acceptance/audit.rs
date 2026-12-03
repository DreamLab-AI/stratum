//! E1.14: tamper detection through `stratumd audit verify` on a copied
//! database.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::common::{admin, apply, bind, output_text, stratumd, Server};

/// A bound node with several audit records, stopped, its database copied
/// into a fresh directory. Returns the copy's state directory and the
/// checkpoint the administrator saw before stopping.
fn copied_state() -> (tempfile::TempDir, PathBuf, String) {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    for (i, name) in ["one", "two", "three"].iter().enumerate() {
        let base = u64::try_from(i).expect("small") + 1;
        let resp = apply(
            &server,
            &admin(),
            base,
            &format!("t{i}"),
            &json!([{"path": "node.name", "value": name}]),
        );
        assert_eq!(resp.status, 200, "apply {name}");
    }
    let checkpoint = server
        .send(&server.signed_get(&admin(), "/api/v1/audit/checkpoint"))
        .json()["checkpoint"]
        .as_str()
        .expect("checkpoint")
        .to_owned();
    server.stop();
    let copy = tempfile::tempdir().expect("temp");
    let state = copy.path().join("state");
    std::fs::create_dir(&state).expect("mkdir");
    std::fs::copy(volume.state.join("stratum.db"), state.join("stratum.db")).expect("copy db");
    assert!(
        !volume.state.join("stratum.db-wal").exists()
            || std::fs::metadata(volume.state.join("stratum.db-wal"))
                .expect("wal")
                .len()
                == 0,
        "wal checkpointed on close"
    );
    (copy, state, checkpoint)
}

fn verify(state: &Path, checkpoint: Option<&str>) -> (bool, String) {
    let mut args = vec![
        "audit".to_owned(),
        "verify".to_owned(),
        "--state-dir".to_owned(),
        state.display().to_string(),
    ];
    if let Some(cp) = checkpoint {
        args.push("--checkpoint".to_owned());
        args.push(cp.to_owned());
    }
    let output = stratumd(&args);
    (output.status.success(), output_text(&output))
}

fn sql(state: &Path, statements: &[&str]) {
    let conn = rusqlite::Connection::open(state.join("stratum.db")).expect("sqlite");
    for statement in statements {
        conn.execute_batch(statement).expect("tamper statement");
    }
}

/// E1.14: an intact chain verifies, with and without the checkpoint.
#[test]
fn e1_14_intact_chain_verifies() {
    let (_copy, state, checkpoint) = copied_state();
    let before = std::fs::read(state.join("stratum.db")).expect("db bytes");
    let (ok, text) = verify(&state, None);
    assert!(ok, "intact chain: {text}");
    assert_eq!(
        std::fs::read(state.join("stratum.db")).expect("db bytes"),
        before,
        "verification writes nothing to the database"
    );
    assert!(
        text.contains(&checkpoint),
        "prints the tail checkpoint: {text}"
    );
    let (ok, text) = verify(&state, Some(&checkpoint));
    assert!(ok, "extends its own checkpoint: {text}");
}

/// E1.14: an edited record is detected.
#[test]
fn e1_14_edited_record_is_detected() {
    let (_copy, state, _) = copied_state();
    sql(&state, &["UPDATE audit SET record = CAST(replace(CAST(record AS TEXT), '\"v\":1', '\"v\":1 ') AS BLOB) WHERE seq = 3"]);
    let (ok, text) = verify(&state, None);
    assert!(!ok, "edited record detected: {text}");
    assert!(text.contains("audit record 3"), "names the record: {text}");
}

/// E1.14: a removed record is detected.
#[test]
fn e1_14_removed_record_is_detected() {
    let (_copy, state, _) = copied_state();
    sql(&state, &["DELETE FROM audit WHERE seq = 3"]);
    let (ok, text) = verify(&state, None);
    assert!(!ok, "removed record detected: {text}");
    assert!(text.contains("gap"), "reports a sequence gap: {text}");
}

/// E1.14: reordered records are detected.
#[test]
fn e1_14_reordered_records_are_detected() {
    let (_copy, state, _) = copied_state();
    sql(
        &state,
        &[
            "CREATE TEMP TABLE swap AS SELECT seq, record, prev_hash, hash FROM audit WHERE seq IN (3, 4)",
            "UPDATE audit SET record = (SELECT record FROM swap WHERE swap.seq = 7 - audit.seq), \
             prev_hash = (SELECT prev_hash FROM swap WHERE swap.seq = 7 - audit.seq), \
             hash = (SELECT hash FROM swap WHERE swap.seq = 7 - audit.seq) WHERE seq IN (3, 4)",
        ],
    );
    let (ok, text) = verify(&state, None);
    assert!(!ok, "reordering detected: {text}");
}

/// E1.14: truncation is invisible to the chain alone and detected against
/// a kept checkpoint.
#[test]
fn e1_14_truncation_is_detected_against_a_checkpoint() {
    let (_copy, state, checkpoint) = copied_state();
    sql(
        &state,
        &["DELETE FROM audit WHERE seq = (SELECT max(seq) FROM audit)"],
    );
    let (ok, text) = verify(&state, None);
    assert!(ok, "a truncated chain is internally consistent: {text}");
    let (ok, text) = verify(&state, Some(&checkpoint));
    assert!(!ok, "truncation detected against the checkpoint: {text}");
    assert!(
        text.contains("before checkpoint"),
        "reports truncation: {text}"
    );
}

/// E1.14: a malformed checkpoint argument is refused by the parser.
#[test]
fn e1_14_malformed_checkpoint_is_refused() {
    let (_copy, state, _) = copied_state();
    let (ok, text) = verify(&state, Some("3:nothex"));
    assert!(!ok, "malformed checkpoint refused: {text}");
}
