//! E1.14: tamper detection through `stratumd audit verify` on a copied
//! database.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::common::{
    admin, apply, bind, key, loopback0, output_text, stratumd, Server, Volume, THIRD_HEX,
};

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

/// TU30: `GET /api/v1/audit/records?after=<seq>&limit=<n>` returns a bounded
/// page oldest first with sequence, time, kind, actor and subject, and changes
/// nothing.
#[test]
fn tu30_audit_records_returns_bounded_page_oldest_first_and_changes_nothing() {
    let (volume, server) = Server::fresh();
    bind(&server, &volume);
    for (i, name) in ["one", "two", "three"].iter().enumerate() {
        let base = u64::try_from(i).expect("small") + 1;
        let resp = apply(
            &server,
            &admin(),
            base,
            &format!("tail-{i}"),
            &json!([{"path": "node.name", "value": name}]),
        );
        assert_eq!(resp.status, 200, "apply {name}");
    }

    let cp_before = server
        .send(&server.signed_get(&admin(), "/api/v1/audit/checkpoint"))
        .json();
    let latest_seq = cp_before["sequence"].as_u64().expect("sequence");
    assert!(latest_seq >= 4, "expected at least 4 records: {cp_before}");

    let page1 = server.send(&server.signed_get(&admin(), "/api/v1/audit/records?after=0&limit=2"));
    assert_eq!(
        page1.status,
        200,
        "page 1: {}",
        String::from_utf8_lossy(&page1.body)
    );
    let body1 = page1.json();
    assert_eq!(body1["latest_sequence"].as_u64(), Some(latest_seq));
    assert_eq!(body1["has_more"].as_bool(), Some(true));
    let recs1 = body1["records"].as_array().expect("records");
    assert_eq!(recs1.len(), 2);
    assert_eq!(recs1[0]["sequence"].as_u64(), Some(1));
    assert_eq!(recs1[1]["sequence"].as_u64(), Some(2));
    for rec in recs1 {
        assert!(rec["time"].as_u64().is_some(), "time: {rec}");
        assert!(
            rec["kind"].as_str().is_some_and(|s| !s.is_empty()),
            "kind: {rec}"
        );
        assert!(
            rec["actor"].as_str().is_some_and(|s| !s.is_empty()),
            "actor: {rec}"
        );
        assert!(rec.get("subject").is_some(), "subject field present: {rec}");
    }

    // The subject is the allowlisted detail value itself, not just a member
    // that is present: each applied change names the revision it committed.
    let all = server
        .send(&server.signed_get(&admin(), "/api/v1/audit/records?after=0&limit=200"))
        .json();
    let applied: Vec<String> = all["records"]
        .as_array()
        .expect("records")
        .iter()
        .filter(|r| r["kind"].as_str() == Some("config.applied"))
        .map(|r| r["subject"].as_str().unwrap_or("<not a string>").to_owned())
        .collect();
    assert_eq!(applied, ["2", "3", "4"], "{all}");

    let page2 = server.send(&server.signed_get(&admin(), "/api/v1/audit/records?after=2&limit=50"));
    assert_eq!(
        page2.status,
        200,
        "page 2: {}",
        String::from_utf8_lossy(&page2.body)
    );
    let body2 = page2.json();
    assert_eq!(body2["has_more"].as_bool(), Some(false));
    let recs2 = body2["records"].as_array().expect("records");
    assert_ne!(recs2.len(), 0);
    assert_eq!(recs2[0]["sequence"].as_u64(), Some(3));
    assert_eq!(
        recs2.last().and_then(|r| r["sequence"].as_u64()),
        Some(latest_seq)
    );

    let i64_max = u64::try_from(i64::MAX).expect("positive");
    for high in [latest_seq, i64_max, u64::MAX - 1, u64::MAX] {
        let empty = server.send(&server.signed_get(
            &admin(),
            &format!("/api/v1/audit/records?after={high}&limit=10"),
        ));
        assert_eq!(
            empty.status,
            200,
            "high after={high}: {}",
            String::from_utf8_lossy(&empty.body)
        );
        assert_eq!(empty.json()["records"].as_array().map(Vec::len), Some(0));
        assert_eq!(empty.json()["has_more"].as_bool(), Some(false));
    }

    // Omitting `after` and `limit` starts from genesis (seq 0) with default limit.
    let default_page = server.send(&server.signed_get(&admin(), "/api/v1/audit/records"));
    assert_eq!(default_page.status, 200);
    let default_recs = default_page.json()["records"]
        .as_array()
        .expect("records")
        .clone();
    assert_eq!(default_recs[0]["sequence"].as_u64(), Some(0));
    assert_eq!(default_recs[0]["kind"].as_str(), Some("store.genesis"));

    let cp_after = server
        .send(&server.signed_get(&admin(), "/api/v1/audit/checkpoint"))
        .json();
    assert_eq!(cp_before, cp_after, "reading audit records changes nothing");
}

/// TU31: unsigned requests, other keys, out-of-range limits, unknown params
/// and query tampering are refused, and no record carries a secret or token.
#[test]
fn tu31_audit_records_refuses_unauthorized_invalid_limits_and_leaks_no_secrets() {
    let (volume, server) = Server::fresh();
    let token = std::fs::read_to_string(volume.state.join("bootstrap-token"))
        .expect("bootstrap token")
        .trim()
        .to_owned();
    bind(&server, &volume);

    // Unsigned -> 401.
    let unsigned = server.get("/api/v1/audit/records");
    assert_eq!(
        unsigned.status,
        401,
        "unsigned: {}",
        String::from_utf8_lossy(&unsigned.body)
    );

    // Signed by another key -> 403.
    let other = server.send(&server.signed_get(&key(THIRD_HEX), "/api/v1/audit/records"));
    assert_eq!(
        other.status,
        403,
        "other key: {}",
        String::from_utf8_lossy(&other.body)
    );

    // Invalid limits / query params -> 400.
    for bad in [
        "/api/v1/audit/records?limit=0",
        "/api/v1/audit/records?limit=201",
        "/api/v1/audit/records?limit=+5",
        "/api/v1/audit/records?limit=abc",
        "/api/v1/audit/records?after=-1",
        "/api/v1/audit/records?after=+1",
        "/api/v1/audit/records?after=abc",
        "/api/v1/audit/records?unknown=1",
        "/api/v1/audit/records?limit=1&limit=2",
    ] {
        let resp = server.send(&server.signed_get(&admin(), bad));
        assert_eq!(
            resp.status,
            400,
            "{bad}: {}",
            String::from_utf8_lossy(&resp.body)
        );
    }

    // Query string tampering (signed for limit=5, sent with limit=10) -> 401.
    let mut tampered = server.signed_get(&admin(), "/api/v1/audit/records?after=0&limit=5");
    tampered.path = "/api/v1/audit/records?after=0&limit=10".to_owned();
    let resp = server.send(&tampered);
    assert_eq!(
        resp.status,
        401,
        "tampered query: {}",
        String::from_utf8_lossy(&resp.body)
    );

    // A signature over the path alone does not cover a query added afterwards,
    // on this route and on another signed admin route -> 401.
    for (signed, sent) in [
        ("/api/v1/audit/records", "/api/v1/audit/records?limit=5"),
        ("/api/v1/audit/checkpoint", "/api/v1/audit/checkpoint?x=1"),
    ] {
        let mut path_only = server.signed_get(&admin(), signed);
        path_only.path = sent.to_owned();
        let resp = server.send(&path_only);
        assert_eq!(
            resp.status,
            401,
            "path-only signature for {sent}: {}",
            String::from_utf8_lossy(&resp.body)
        );
    }
    // Signing the whole URL, query included, is accepted.
    let whole = server.send(&server.signed_get(&admin(), "/api/v1/audit/records?limit=5"));
    assert_eq!(
        whole.status,
        200,
        "{}",
        String::from_utf8_lossy(&whole.body)
    );

    // No record carries the bootstrap token or raw secret fields. The test
    // plants values outside the allowlist in a record's detail, under keys such
    // as `secret`, `token`, `reason` and `outcome`, and shows that none of them
    // is returned and that each record has exactly the five public members. The
    // chain is not valid after this edit; the route does not verify it.
    let planted = [
        "hunter2-planted-secret",
        "planted-token-value",
        "planted-reason",
    ];
    let conn = rusqlite::Connection::open(volume.state.join("stratum.db")).expect("sqlite");
    let changed = conn
        .execute(
            &format!(
                "UPDATE audit SET record = CAST(json_set(CAST(record AS TEXT), \
         '$.detail.secret', '{}', '$.detail.token', '{}', '$.detail.reason', '{}', \
         '$.detail.outcome', '{}') AS BLOB) WHERE seq >= 1",
                planted[0], planted[1], planted[2], planted[0]
            ),
            [],
        )
        .expect("plant");
    let after_genesis: i64 = conn
        .query_row("SELECT COUNT(*) FROM audit WHERE seq >= 1", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert!(changed >= 2, "the edit reached the records: {changed}");
    assert_eq!(
        i64::try_from(changed).expect("count"),
        after_genesis,
        "every record after genesis was planted"
    );
    drop(conn);
    let ok = server.send(&server.signed_get(&admin(), "/api/v1/audit/records"));
    assert_eq!(
        ok.status,
        200,
        "default page: {}",
        String::from_utf8_lossy(&ok.body)
    );
    let text = String::from_utf8_lossy(&ok.body);
    assert!(!text.contains(&token), "bootstrap token leaked: {text}");
    for value in planted {
        assert!(
            !text.contains(value),
            "a planted detail value leaked: {text}"
        );
    }
    let records = ok.json()["records"].as_array().expect("records").clone();
    assert!(records.len() >= 2, "the planted records are on the page");
    for rec in records {
        let mut members: Vec<&str> = rec
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        members.sort_unstable();
        assert_eq!(
            members,
            ["actor", "kind", "sequence", "subject", "time"],
            "{rec}"
        );
    }
}

/// Waits for `path` to exist.
fn appears(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{} was not written",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn verify_file(state: &Path, file: &Path) -> (bool, String) {
    let output = stratumd(&[
        "audit".to_owned(),
        "verify".to_owned(),
        "--state-dir".to_owned(),
        state.display().to_string(),
        "--checkpoint-file".to_owned(),
        file.display().to_string(),
    ]);
    (output.status.success(), output_text(&output))
}

/// One signed checkpoint a day is written to the configured directory and
/// never replaced. A log that grew passes against it; one that was cut,
/// rewritten or belongs to another node fails, as does an edited file.
#[test]
fn a_daily_signed_checkpoint_holds_the_log_to_what_it_was() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let server = Server::try_start_with(
        stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
            .with_listen(loopback0())
            .with_audit_checkpoint_dir(away.path().to_path_buf())
            .with_audit_checkpoint_poll(std::time::Duration::from_millis(20)),
        &clock,
    )
    .expect("start");
    let first = away.path().join("audit-checkpoint-2026-12-08.json");
    appears(&first);
    let written = std::fs::read(&first).expect("the first day's file");
    bind(&server, &volume);
    let resp = apply(
        &server,
        &admin(),
        1,
        "t",
        &json!([{"path": "node.name", "value": "one"}]),
    );
    assert_eq!(resp.status, 200);
    clock.advance(86_400);
    let second = away.path().join("audit-checkpoint-2026-12-09.json");
    appears(&second);
    assert_eq!(
        std::fs::read(&first).expect("the first day's file"),
        written,
        "a day's file is never replaced"
    );
    server.stop();

    let copy = |name: &str| {
        let state = away.path().join(name);
        std::fs::create_dir(&state).expect("mkdir");
        std::fs::copy(volume.state.join("stratum.db"), state.join("stratum.db")).expect("copy");
        state
    };
    let state = copy("intact");
    for file in [&first, &second] {
        let (ok, text) = verify_file(&state, file);
        assert!(ok, "the log extends both: {text}");
        assert!(text.contains("extends signed checkpoint"), "{text}");
    }

    let cut = copy("cut");
    sql(
        &cut,
        &["DELETE FROM audit WHERE seq = (SELECT max(seq) FROM audit)"],
    );
    let (ok, text) = verify(&cut, None);
    assert!(ok, "the log alone shows nothing: {text}");
    let (ok, text) = verify_file(&cut, &second);
    assert!(!ok && text.contains("before checkpoint"), "{text}");

    // Another node's log is a whole, valid chain written afresh.
    let (other, other_server) = Server::fresh();
    other_server.stop();
    let (ok, text) = verify_file(&other.state, &first);
    assert!(!ok && text.contains("signed by this node"), "{text}");

    let edited = away.path().join("edited.json");
    let text = String::from_utf8(written)
        .expect("JSON")
        .replacen("2026", "2027", 1);
    let text = text.replacen("stratum-audit-checkpoint", "stratum-audit-checkpoinT", 1);
    std::fs::write(&edited, text).expect("write");
    let (ok, text) = verify_file(&state, &edited);
    assert!(!ok && text.contains("not a signed event"), "{text}");
}

/// A log rewritten from some point on, by the same node with its own key, is
/// a whole and valid chain. It is not the one that was signed.
#[test]
fn a_rewritten_log_diverges_from_its_signed_checkpoint() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let start = || {
        Server::try_start_with(
            stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
                .with_listen(loopback0())
                .with_audit_checkpoint_dir(away.path().to_path_buf())
                .with_audit_checkpoint_poll(std::time::Duration::from_millis(20)),
            &clock,
        )
        .expect("start")
    };
    let name = |server: &Server, base: u64, name: &str| {
        let change = json!([{"path": "node.name", "value": name}]);
        let resp = apply(server, &admin(), base, name, &change);
        assert_eq!(resp.status, 200, "{name}");
    };
    let server = start();
    bind(&server, &volume);
    server.stop();
    let database = volume.state.join("stratum.db");
    let before = std::fs::read(&database).expect("the log so far");

    let server = start();
    name(&server, 1, "what-happened");
    clock.advance(86_400);
    let kept = away.path().join("audit-checkpoint-2026-12-09.json");
    appears(&kept);
    server.stop();
    let (ok, text) = verify_file(&volume.state, &kept);
    assert!(ok, "the true log: {text}");

    std::fs::write(&database, before).expect("put the old log back");
    let server = start();
    name(&server, 1, "another-story");
    name(&server, 2, "and-more-of-it");
    server.stop();
    let (ok, text) = verify(&volume.state, None);
    assert!(ok, "the rewritten log alone shows nothing: {text}");
    let (ok, text) = verify_file(&volume.state, &kept);
    assert!(!ok && text.contains("diverges"), "{text}");
}

/// A node that writes its checkpoints into `away`, looking every 20 ms.
fn checkpointing(volume: &Volume, away: &Path, clock: &stratum_controller::ManualClock) -> Server {
    Server::try_start_with(
        stratum_controller::ServeOptions::new(&volume.state, volume.signer_admin())
            .with_listen(loopback0())
            .with_audit_checkpoint_dir(away.to_path_buf())
            .with_audit_checkpoint_poll(std::time::Duration::from_millis(20)),
        clock,
    )
    .expect("start")
}

fn verify_dir(state: &Path, dir: &Path) -> (bool, String) {
    let output = stratumd(&[
        "audit".to_owned(),
        "verify".to_owned(),
        "--state-dir".to_owned(),
        state.display().to_string(),
        "--checkpoint-dir".to_owned(),
        dir.display().to_string(),
    ]);
    (output.status.success(), output_text(&output))
}

/// A clock that ran ahead, was set back and was then corrected is not a
/// second history: each checkpoint follows the one written before it,
/// whatever day it bears.
#[test]
fn a_clock_set_back_and_corrected_forks_no_checkpoints() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let day = 86_400;
    let eighth = 1_796_731_200;
    let clock = stratum_controller::ManualClock::new(eighth + 2 * day);
    let file = |name: &str| {
        away.path()
            .join(format!("audit-checkpoint-2026-12-{name}.json"))
    };
    let looks = || std::thread::sleep(std::time::Duration::from_millis(200));
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&file("10"));
    clock.set(eighth);
    appears(&file("08"));
    let copy = volume.state.join("audit-checkpoint-last.json");
    let last_is = |name: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::fs::read(&copy).ok() != std::fs::read(file(name)).ok() {
            assert!(std::time::Instant::now() < deadline, "last is {name}");
            looks();
        }
    };
    last_is("08");
    clock.set(eighth + 2 * day);
    looks();
    last_is("08");
    clock.set(eighth + 3 * day);
    appears(&file("11"));
    looks();
    server.stop();
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok, "nothing is wrong with the log: {text}");
    assert!(!text.contains("problem:"), "{text}");
    assert!(
        text.contains("clock: number 2, of 2026-12-08, was written after number 1, of 2026-12-10"),
        "{text}"
    );
    assert!(text.contains("from 2026-12-08 to 2026-12-11"), "{text}");
    assert!(text.contains("gap: no checkpoint for 2026-12-09"), "{text}");
}

/// A history carried on twice from one point: the node went on from an old
/// state with its newest file out of sight, and the file then came back.
#[test]
fn a_forked_history_fails_the_check_as_a_fork() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let file = |name: &str| {
        away.path()
            .join(format!("audit-checkpoint-2026-12-{name}.json"))
    };
    let copy = volume.state.join("audit-checkpoint-last.json");
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&copy);
    let first = std::fs::read(&copy).expect("the first copy");
    clock.advance(86_400);
    appears(&file("09"));
    server.stop();

    let second = std::fs::read(file("09")).expect("the second file");
    std::fs::remove_file(file("09")).expect("out of sight");
    std::fs::write(&copy, first).expect("the old state");
    clock.advance(86_400);
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&file("10"));
    server.stop();
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok, "one history so far: {text}");

    std::fs::write(file("09"), second).expect("back again");
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(!ok, "{text}");
    assert!(
        text.contains("fork: the checkpoints of 2026-12-09 and 2026-12-10 are both number 2"),
        "{text}"
    );
    assert!(text.contains("0 problem(s) and 1 fork(s)"), "{text}");
}

/// The node's own copy of its last checkpoint can be behind, when the node
/// stopped before writing it, or gone. The next one is linked right all the
/// same, and the copy is made good.
#[test]
fn a_late_or_lost_copy_of_the_last_checkpoint_is_made_good() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let file = |name: &str| {
        away.path()
            .join(format!("audit-checkpoint-2026-12-{name}.json"))
    };
    let copy = volume.state.join("audit-checkpoint-last.json");
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&copy);
    let first = std::fs::read(&copy).expect("the first copy");
    clock.advance(86_400);
    appears(&file("09"));
    server.stop();

    std::fs::write(&copy, first).expect("put the first copy back");
    clock.advance(86_400);
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&file("10"));
    server.stop();
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok, "the third follows the second: {text}");

    std::fs::remove_file(&copy).expect("lose the copy");
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&copy);
    server.stop();
    std::fs::remove_file(file("10")).expect("delete the newest file");
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(!ok && text.contains("of 2026-12-10, is missing"), "{text}");
}

/// Waits for the node to log an error that names `dir` and says `what`.
fn logs_an_error(dir: &Path, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let dir = dir.display().to_string();
    loop {
        let logs = String::from_utf8_lossy(&crate::common::captured()).into_owned();
        if logs
            .lines()
            .any(|line| line.contains("ERROR") && line.contains(&dir) && line.contains(what))
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no error says {what:?} of {dir}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A file that has the name of the day's checkpoint and is not it does not
/// hide the day: the node says so each time it looks, writes the checkpoint
/// once the file is gone, and `audit verify` names the file.
#[test]
fn a_file_in_the_place_of_a_checkpoint_is_reported_not_passed_over() {
    crate::common::init_capture();
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let first = away.path().join("audit-checkpoint-2026-12-08.json");
    let second = away.path().join("audit-checkpoint-2026-12-09.json");
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&first);

    std::fs::write(&second, "").expect("an empty file");
    clock.advance(86_400);
    logs_an_error(away.path(), "it is not a signed event");
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(!ok, "{text}");
    assert!(
        text.contains("problem: audit-checkpoint-2026-12-09.json: it is not a signed event"),
        "{text}"
    );

    // Yesterday's genuine checkpoint is not today's.
    std::fs::copy(&first, &second).expect("copy");
    logs_an_error(away.path(), "it was signed for 2026-12-08");

    std::fs::remove_file(&second).expect("remove");
    appears(&second);
    server.stop();
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok, "{text}");
}

/// A directory that cannot be written is the operator's to notice, and the
/// log is where the node says so.
#[test]
fn a_checkpoint_that_cannot_be_written_is_logged_as_an_error() {
    crate::common::init_capture();
    let away = tempfile::tempdir().expect("the other machine's directory");
    let missing = away.path().join("not-mounted");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let server = checkpointing(&volume, &missing, &clock);
    logs_an_error(&missing, "the checkpoint file could not be written");
    server.stop();
}

/// An older checkpoint under a newer name would hide what was cut from the
/// log since: the signed day decides.
#[test]
fn an_older_checkpoint_under_a_newer_name_is_refused() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let server = checkpointing(&volume, away.path(), &clock);
    let first = away.path().join("audit-checkpoint-2026-12-08.json");
    let second = away.path().join("audit-checkpoint-2026-12-09.json");
    appears(&first);
    bind(&server, &volume);
    clock.advance(86_400);
    appears(&second);
    server.stop();

    let (ok, text) = verify_file(&volume.state, &second);
    assert!(ok && text.contains("of 2026-12-09"), "{text}");
    std::fs::copy(&first, &second).expect("copy");
    let (ok, text) = verify_file(&volume.state, &second);
    assert!(!ok, "{text}");
    assert!(text.contains("it was signed for 2026-12-08"), "{text}");
}

/// Each checkpoint names the one before, across restarts. A day without one
/// is named as a gap; a deleted one, the newest included, is a problem.
#[test]
fn a_missing_checkpoint_is_found_by_the_links_between_them() {
    let away = tempfile::tempdir().expect("the other machine's directory");
    let volume = Volume::new();
    let clock = stratum_controller::ManualClock::new(1_796_731_200);
    let day = |day: u32| {
        away.path()
            .join(format!("audit-checkpoint-2026-12-{day:02}.json"))
    };
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&day(8));
    clock.advance(86_400);
    appears(&day(9));
    server.stop();
    // The node is off on the tenth.
    clock.advance(2 * 86_400);
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&day(11));
    server.stop();

    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok, "{text}");
    assert!(text.contains("signed checkpoints 3"), "{text}");
    assert!(text.contains("from 2026-12-08 to 2026-12-11"), "{text}");
    assert!(text.contains("gap: no checkpoint for 2026-12-10"), "{text}");
    assert!(!text.contains("problem"), "{text}");

    for (gone, says) in [
        (9, "number 3, of 2026-12-11, follows a checkpoint"),
        (
            11,
            "the last checkpoint the node wrote, of 2026-12-11, is missing",
        ),
    ] {
        let kept = std::fs::read(day(gone)).expect("read");
        std::fs::remove_file(day(gone)).expect("delete");
        let (ok, text) = verify_dir(&volume.state, away.path());
        assert!(!ok && text.contains(says), "{gone}: {text}");
        std::fs::write(day(gone), kept).expect("put back");
    }

    // A state directory without the node's own copy, as after a restore,
    // goes on from the newest file.
    std::fs::remove_file(volume.state.join("audit-checkpoint-last.json")).expect("the copy");
    clock.advance(86_400);
    let server = checkpointing(&volume, away.path(), &clock);
    appears(&day(12));
    server.stop();
    let (ok, text) = verify_dir(&volume.state, away.path());
    assert!(ok && text.contains("signed checkpoints 4"), "{text}");
}
