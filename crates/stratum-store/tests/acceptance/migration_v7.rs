//! Step 4f, SJ29: a schema 6 database, as the `0.1.0-alpha.12` store wrote
//! it, opens at schema 7.
//!
//! `tests/fixtures/step6.db` was written by the store at commit `2f5663a`
//! (`0.1.0-alpha.12`), built from that commit outside this tree: one
//! administrator, one member, one approved application, an `active`
//! installation on a 300 s interval with one `succeeded` job and one
//! `pending` job, and a second installation still `pending_consent`. Its
//! write-ahead log was folded in, so the one file is the whole store.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::Digest;
use stratum_node_core::MissedPolicy;
use stratum_store::{
    action, Actor, Checkpoint, InstallationState, JobState, OpenError, Store, DB_SCHEMA_VERSION,
};

use crate::catalogue::hex_id;
use crate::common::{fixture, raw, Fixture};

/// SHA-256 of the committed fixture, so a changed fixture is noticed.
const STEP6_FIXTURE_SHA256: &str =
    "1fb33b1abe4e33740446b58ddc7b64fc512dfa200172ff08522794b0a5de386f";

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/step6.db")
}

/// Copies the fixture into a fresh private directory as a `0600` file.
fn step6_copy() -> Fixture {
    let bytes = std::fs::read(fixture_path()).expect("read fixture");
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    assert_eq!(
        digest, STEP6_FIXTURE_SHA256,
        "fixture is the one written by 0.1.0-alpha.12"
    );
    let fx = fixture();
    std::fs::write(&fx.path, &bytes).expect("copy fixture");
    std::fs::set_permissions(&fx.path, std::fs::Permissions::from_mode(0o600))
        .expect("owner-only fixture copy");
    fx
}

fn schema_version(path: &Path) -> i64 {
    raw(path)
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("schema version")
}

/// One audit row: sequence, record, previous hash, hash.
type AuditRow = (i64, Vec<u8>, Vec<u8>, Vec<u8>);

/// Every audit row, byte for byte.
fn audit_rows(path: &Path) -> Vec<AuditRow> {
    let conn = raw(path);
    let mut statement = conn
        .prepare("SELECT seq, record, prev_hash, hash FROM audit ORDER BY seq")
        .expect("prepare");
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

fn count(path: &Path, table: &str) -> i64 {
    raw(path)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

/// The columns of `table`, in order.
fn columns(path: &Path, table: &str) -> Vec<String> {
    let conn = raw(path);
    let mut statement = conn
        .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
        .expect("prepare");
    statement
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("columns")
}

/// SJ29: the alpha.12 file is read as schema 6 until it is opened for
/// writing; then it migrates in one transaction with one `store.migrated`
/// record, every installation keeps its interval with no calendar schedule
/// and `run_latest`, and the Step 4f tables exist and are empty.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "walks one migration from the read-only view to the second open"
)]
fn sj29_an_alpha_12_database_opens_at_schema_7_and_keeps_every_installation() {
    let fx = step6_copy();
    let (tail, before): (Checkpoint, _) = {
        let old = Store::open_read_only(&fx.path).expect("read-only open of the alpha.12 file");
        assert_eq!(old.schema_version(), 6, "read as version 6");
        // A schema 6 file opened read-only has no schedule columns, and
        // its installations and jobs are still readable.
        let installations = old.installations().expect("installations");
        assert_eq!(installations.len(), 2, "both installations");
        assert!(
            installations.iter().all(|i| i.calendar().is_none()
                && i.missed() == MissedPolicy::RunLatest
                && !i.schedule_paused()
                && i.schedule_rev() == 1),
            "read with no calendar schedule"
        );
        let jobs = old.jobs_of(&hex_id(2)).expect("jobs");
        assert_eq!(jobs.len(), 2, "both jobs");
        assert!(
            jobs.iter().all(|j| j.scheduled_for().is_none()),
            "no occurrence"
        );
        assert_eq!(
            old.installation_summaries().expect("summaries").len(),
            2,
            "the administrator's list reads too"
        );
        assert!(
            old.calendar_installations().expect("calendar").is_empty(),
            "and there is no calendar installation to list"
        );
        (old.verify_audit().expect("chain"), installations)
    };
    assert_eq!(schema_version(&fx.path), 6, "read-only did not migrate");
    let audit_before = audit_rows(&fx.path);

    let store = Store::open(&fx.path).expect("migrate the alpha.12 file");
    assert_eq!(DB_SCHEMA_VERSION, 7, "schema 7");
    assert_eq!(store.schema_version(), 7, "current schema");
    assert_eq!(schema_version(&fx.path), 7, "stored version");

    // One `store.migrated` record, appended to an unchanged chain.
    let audit_after = audit_rows(&fx.path);
    assert_eq!(
        audit_after.len(),
        audit_before.len() + 1,
        "exactly one record appended"
    );
    assert_eq!(
        audit_after[..audit_before.len()],
        audit_before[..],
        "every earlier audit byte unchanged"
    );
    let migrated: Vec<_> = store
        .audit_entries(0, 1_000)
        .expect("entries")
        .into_iter()
        .map(|entry| entry.record().clone())
        .filter(|record| record.action() == action::STORE_MIGRATED)
        .collect();
    assert_eq!(migrated.len(), 1, "one store.migrated record");
    assert_eq!(migrated[0].actor(), Actor::System, "actor");
    assert_eq!(migrated[0].detail()["from"], "6", "from");
    assert_eq!(migrated[0].detail()["to"], "7", "to");
    let after_tail = store
        .verify_audit()
        .expect("chain valid after the migration");
    assert_eq!(
        after_tail.sequence(),
        tail.sequence() + 1,
        "the chain extends the pre-migration checkpoint by one"
    );

    // Every installation as before: its interval, no calendar, run_latest.
    let after = store.installations().expect("installations");
    assert_eq!(after, before, "every installation reads exactly as before");
    let active = &after[0];
    assert_eq!(active.state(), InstallationState::Active, "active");
    assert_eq!(active.schedule_secs(), 300, "interval kept");
    assert_eq!(active.calendar(), None, "no calendar schedule");
    assert_eq!(active.missed(), MissedPolicy::RunLatest, "run_latest");
    assert_eq!(active.schedule_cursor(), None, "no cursor");
    assert_eq!(
        store
            .scheduled_installations()
            .expect("interval")
            .iter()
            .map(stratum_store::Installation::id)
            .collect::<Vec<_>>(),
        [hex_id(2)],
        "it is still scheduled on its interval"
    );
    let jobs = store.jobs_of(&hex_id(2)).expect("jobs");
    assert_eq!(
        jobs.iter()
            .map(stratum_store::Job::state)
            .collect::<Vec<_>>(),
        [JobState::Pending, JobState::Succeeded],
        "its jobs are as they were"
    );
    assert_eq!(
        store
            .eligible_jobs(jobs[0].created_at(), 10, 2)
            .expect("eligible")
            .len(),
        1,
        "and its pending job is still eligible"
    );

    // The Step 4f columns and tables exist; the tables are empty.
    for column in [
        "schedule_cron",
        "schedule_tz",
        "schedule_missed",
        "schedule_paused",
        "schedule_cursor",
        "schedule_rev",
        "terms_sha256",
        "egress_json",
    ] {
        assert!(
            columns(&fx.path, "installation").contains(&column.to_owned()),
            "installation.{column}"
        );
    }
    assert!(
        columns(&fx.path, "job").contains(&"scheduled_for".to_owned()),
        "job.scheduled_for"
    );
    for column in ["egress_external", "egress_lan"] {
        assert!(
            columns(&fx.path, "application").contains(&column.to_owned()),
            "application.{column}"
        );
    }
    for table in ["installation_secret", "egress_usage", "egress_day"] {
        assert_eq!(count(&fx.path, table), 0, "{table} exists and is empty");
    }
    let defaults: (String, i64, i64) = raw(&fx.path)
        .query_row(
            "SELECT schedule_tz, egress_external, egress_lan FROM installation, application \
             LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("defaults");
    assert_eq!(
        defaults,
        ("UTC".to_owned(), 0, 0),
        "UTC and no egress approved"
    );
    drop(store);

    // A second open changes nothing.
    let rows = audit_rows(&fx.path);
    Store::open(&fx.path).expect("open again");
    assert_eq!(audit_rows(&fx.path), rows, "a second open writes nothing");
}

/// SJ29: the migration is one transaction. A file whose migration cannot
/// finish is left exactly as it was, at schema 6.
#[test]
fn sj29_a_migration_that_fails_leaves_the_schema_6_file_as_it_was() {
    let fx = step6_copy();
    // A table the migration creates already exists: its last statements
    // fail after the columns were added.
    raw(&fx.path)
        .execute_batch("CREATE TABLE egress_day (owner TEXT) STRICT;")
        .expect("plant a conflicting table");
    let audit_before = audit_rows(&fx.path);
    assert!(
        matches!(Store::open(&fx.path), Err(OpenError::Database(_))),
        "the open fails"
    );
    assert_eq!(schema_version(&fx.path), 6, "still version 6");
    assert_eq!(audit_rows(&fx.path), audit_before, "no audit record");
    assert!(
        !columns(&fx.path, "installation").contains(&"schedule_cron".to_owned()),
        "the columns added before the failure were rolled back"
    );
}

/// SJ29: a store that knows schema `n` refuses a file at `n + 1` and leaves
/// it unchanged. That rule, at `n` = 6, is what makes the alpha.12 binary
/// refuse a migrated file; it is checked here for the current version, and
/// was checked once by hand with the alpha.12 store itself (see the
/// contract).
#[test]
fn sj29_a_file_one_schema_newer_is_refused_unchanged() {
    let fx = step6_copy();
    drop(Store::open(&fx.path).expect("migrate"));
    let newer = i64::from(DB_SCHEMA_VERSION) + 1;
    raw(&fx.path)
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            [newer],
        )
        .expect("write a newer version");
    let rows = audit_rows(&fx.path);
    for opened in [
        Store::open(&fx.path).map(|_| ()),
        Store::open_read_only(&fx.path).map(|_| ()),
    ] {
        assert_eq!(
            opened,
            Err(OpenError::UnsupportedSchema {
                found: newer,
                supported: DB_SCHEMA_VERSION
            }),
            "a newer file is refused"
        );
    }
    assert_eq!(schema_version(&fx.path), newer, "and left as it was");
    assert_eq!(audit_rows(&fx.path), rows, "with no audit record");
}
