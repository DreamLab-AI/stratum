//! Step 4f, SJ29: a schema 6 database, as the `0.1.0-alpha.12` store wrote
//! it, opens at schema 7.
//!
//! `tests/fixtures/step6.db` was written by the store at commit `2f5663a`
//! (`0.1.0-alpha.12`), built from that commit outside this tree: one
//! administrator, one member, one approved application, an `active`
//! installation on a 300 s interval with one `succeeded` job and one
//! `pending` job, and a second installation still `pending_consent`. Its
//! write-ahead log was folded in, so the one file is the whole store.
//!
//! `tests/fixtures/step6-populated.db` is a second alpha.12 store, shaped
//! like a node that has been in use: three members (one suspended), four
//! installations (two `active`, one `withdrawn`, one `pending_consent`),
//! six jobs in five states, four leases (one of them current), two
//! federation peers (one withdrawn), two queued and two received
//! messages, three memory grants (one live) and a pending memory request.
//! Every row was written by the alpha.12 store's own transitions; the
//! program that wrote it is beside it, `step6-populated.gen.rs`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::Digest;
use stratum_node_core::MissedPolicy;
use stratum_node_core::{MemberState, UnixTime};
use stratum_store::{
    action, Actor, Checkpoint, InstallationState, IntervalPass, JobState, LeaseState, OpenError,
    Store, DB_SCHEMA_VERSION,
};

use crate::catalogue::hex_id;
use crate::common::{did, fixture, raw, Fixture, T0};

/// SHA-256 of the committed fixture, so a changed fixture is noticed.
const STEP6_FIXTURE_SHA256: &str =
    "1fb33b1abe4e33740446b58ddc7b64fc512dfa200172ff08522794b0a5de386f";

/// SHA-256 of the populated fixture (`tests/fixtures/step6-populated.db`).
const POPULATED_FIXTURE_SHA256: &str =
    "6fbad7604d098da286ea8d4233e41e135e979a002c4796012ed4e4ccc2a1de0d";

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Copies the small fixture into a fresh private directory.
fn step6_copy() -> Fixture {
    fixture_copy("step6.db", STEP6_FIXTURE_SHA256)
}

/// Copies fixture `name` into a fresh private directory as a `0600` file.
pub(crate) fn fixture_copy(name: &str, sha256: &str) -> Fixture {
    let bytes = std::fs::read(fixture_path(name)).expect("read fixture");
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    assert_eq!(digest, sha256, "{name} is the one committed");
    let fx = fixture();
    std::fs::write(&fx.path, &bytes).expect("copy fixture");
    std::fs::set_permissions(&fx.path, std::fs::Permissions::from_mode(0o600))
        .expect("owner-only fixture copy");
    fx
}

pub(crate) fn schema_version(path: &Path) -> i64 {
    raw(path)
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("schema version")
}

/// One audit row: sequence, record, previous hash, hash.
pub(crate) type AuditRow = (i64, Vec<u8>, Vec<u8>, Vec<u8>);

/// Every audit row, byte for byte.
pub(crate) fn audit_rows(path: &Path) -> Vec<AuditRow> {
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

/// The indexes schema 7 adds.
const SCHEMA_7_INDEXES: [&str; 6] = [
    "lease_current_installation",
    "lease_current_owner",
    "lease_job",
    "lease_installation",
    "job_pending",
    "job_in_progress",
];

/// Whether the file has a schema object of `kind` called `name`.
fn has_object(path: &Path, kind: &str, name: &str) -> bool {
    raw(path)
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = ?1 AND name = ?2)",
            [kind, name],
            |row| row.get(0),
        )
        .expect("schema object")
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
/// and `run_latest`, slice 1's columns and indexes exist, and nothing of the
/// later slices does.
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
    // Slice 2 adds schema 8 and slice 3 schema 9; an alpha.12 file is taken
    // through all of them in the one transaction, and the one record names
    // where it started and where it ended.
    assert_eq!(DB_SCHEMA_VERSION, 12, "schema 12");
    assert_eq!(store.schema_version(), 12, "current schema");
    assert_eq!(schema_version(&fx.path), 12, "stored version");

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
    assert_eq!(migrated[0].detail()["to"], "12", "to");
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

    // Slice 1's columns exist, with their defaults.
    for column in [
        "schedule_cron",
        "schedule_tz",
        "schedule_missed",
        "schedule_paused",
        "schedule_cursor",
        "schedule_rev",
        "schedule_changes_from",
        "schedule_changes",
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
    let defaults: (String, i64, Option<i64>) = raw(&fx.path)
        .query_row(
            "SELECT schedule_tz, schedule_changes, schedule_changes_from FROM installation \
             LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("defaults");
    assert_eq!(
        defaults,
        ("UTC".to_owned(), 0, None),
        "UTC and no schedule change counted"
    );

    // Nothing of the later slices: schema 7 is slice 1's alone (review A5).
    for column in ["terms_sha256", "egress_json"] {
        assert!(
            !columns(&fx.path, "installation").contains(&column.to_owned()),
            "no installation.{column}"
        );
    }
    for column in ["egress_external", "egress_lan"] {
        assert!(
            !columns(&fx.path, "application").contains(&column.to_owned()),
            "no application.{column}"
        );
    }
    // Slice 3's tables (schema 9) are there too, and the design's columns
    // on `application` are still absent: egress approval lives in its own
    // table.
    for table in ["egress_usage", "egress_day"] {
        assert!(has_object(&fx.path, "table", table), "table {table}");
    }
    // Slice 2's table is there, and empty.
    assert!(
        has_object(&fx.path, "table", "installation_secret"),
        "installation_secret"
    );
    assert!(
        has_object(&fx.path, "table", "secret_release"),
        "secret_release"
    );
    assert_eq!(
        raw(&fx.path)
            .query_row("SELECT count(*) FROM installation_secret", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("count"),
        0,
        "empty"
    );

    // The scheduler's indexes exist (review A4).
    for index in SCHEMA_7_INDEXES {
        assert!(has_object(&fx.path, "index", index), "index {index}");
    }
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
    // An index the migration creates already exists: its last statement
    // fails after the columns were added and five indexes created.
    raw(&fx.path)
        .execute_batch("CREATE INDEX job_in_progress ON job (state);")
        .expect("plant a conflicting index");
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
    assert!(
        !has_object(&fx.path, "index", "lease_job"),
        "and so were the indexes created before it"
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

/// Every table of the file with its columns, in schema order.
pub(crate) fn tables(path: &Path) -> Vec<(String, Vec<String>)> {
    let conn = raw(path);
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .expect("prepare");
    let names: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("tables");
    names
        .into_iter()
        .map(|name| {
            let columns = columns(path, &name);
            (name, columns)
        })
        .collect()
}

/// Every row of `table`, each of `columns` rendered as an SQL literal, in
/// a fixed order.
pub(crate) fn rows(path: &Path, table: &str, columns: &[String]) -> Vec<String> {
    let conn = raw(path);
    let quoted = columns
        .iter()
        .map(|column| format!("quote(\"{column}\")"))
        .collect::<Vec<_>>()
        .join(" || ',' || ");
    let mut statement = conn
        .prepare(&format!("SELECT {quoted} FROM \"{table}\" ORDER BY 1"))
        .expect("prepare");
    statement
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// SJ29, review item 7: a schema 6 store shaped like a node in use (a
/// current lease, federation peers and messages, memory grants, a
/// withdrawn installation, a suspended member) migrates with every row of
/// every table as it was, column for column, and reads through the store
/// as it did; the scheduler then treats what it finds by the new rules.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one migration checked table by table, then through the store"
)]
fn sj29_a_populated_alpha_12_store_keeps_every_row_of_every_table() {
    let fx = fixture_copy("step6-populated.db", POPULATED_FIXTURE_SHA256);
    assert_eq!(schema_version(&fx.path), 6, "an alpha.12 file");
    let before_tables = tables(&fx.path);
    let before: Vec<(String, Vec<String>, Vec<String>)> = before_tables
        .into_iter()
        .map(|(name, columns)| {
            let rows = rows(&fx.path, &name, &columns);
            (name, columns, rows)
        })
        .collect();
    let counts: Vec<(&str, usize)> = before
        .iter()
        .map(|(name, _, rows)| (name.as_str(), rows.len()))
        .collect();
    // What the fixture holds, so that a thinner one is noticed.
    for (table, expected) in [
        ("member", 3),
        ("installation", 4),
        ("app_key", 4),
        ("grant_record", 8),
        ("job", 6),
        ("lease", 4),
        ("federation_peer", 2),
        ("federation_outbox", 2),
        ("federation_inbox", 2),
        ("memory_grant", 3),
        ("memory_remote_request", 1),
        ("audit", 64),
        ("request", 27),
    ] {
        assert!(
            counts.contains(&(table, expected)),
            "the fixture holds {expected} rows of {table}: {counts:?}"
        );
    }

    let audit_before = audit_rows(&fx.path);

    let mut store = Store::open(&fx.path).expect("migrate the populated file");
    assert_eq!(store.schema_version(), DB_SCHEMA_VERSION, "current schema");
    store
        .verify_audit()
        .expect("chain valid after the migration");

    // Table by table: the same rows in every column the file had. Only
    // `meta` (the version) and `audit` (one record more) differ.
    let mut expected_tables: Vec<String> = before.iter().map(|(name, _, _)| name.clone()).collect();
    expected_tables.push("installation_secret".to_owned());
    expected_tables.push("secret_release".to_owned());
    for table in [
        "application_egress",
        "installation_egress",
        "egress_usage",
        "egress_day",
    ] {
        expected_tables.push(table.to_owned());
    }
    expected_tables.sort();
    let mut found_tables: Vec<String> = tables(&fx.path)
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    found_tables.sort();
    assert_eq!(
        found_tables, expected_tables,
        "the migration adds the secrets table and drops none"
    );
    for (table, columns, rows_before) in &before {
        let rows_after = rows(&fx.path, table, columns);
        match table.as_str() {
            "meta" => {
                assert_eq!(rows_after.len(), rows_before.len(), "meta rows");
            }
            "audit" => {
                let after = audit_rows(&fx.path);
                assert_eq!(after.len(), audit_before.len() + 1, "one record more");
                assert!(
                    after[..audit_before.len()] == audit_before[..],
                    "every earlier audit row unchanged"
                );
            }
            _ => assert_eq!(
                &rows_after, rows_before,
                "{table}: every row as it was, in every column it had"
            ),
        }
    }

    // Through the store: the current lease is still current.
    let (alice, bob) = (did(20), did(21));
    let current = store.current_leases().expect("current leases");
    assert_eq!(current.len(), 1, "one current lease");
    assert_eq!(current[0].id(), hex_id(51), "the started one");
    assert_eq!(current[0].state(), LeaseState::Started, "started");
    assert_eq!(current[0].job_id(), hex_id(12), "of the running job");
    assert_eq!(store.current_lease_count().expect("count"), 1, "counted");
    let states = |store: &Store, job: u32| {
        store
            .leases_of_job(&hex_id(job))
            .expect("leases")
            .iter()
            .map(stratum_store::Lease::state)
            .collect::<Vec<_>>()
    };
    assert_eq!(states(&store, 11), [LeaseState::Ended], "ended");
    assert_eq!(states(&store, 14), [LeaseState::Expired], "expired");
    assert_eq!(states(&store, 15), [LeaseState::Revoked], "revoked");

    // Installations and members.
    let installations = store.installations().expect("installations");
    assert_eq!(
        installations
            .iter()
            .map(|i| (i.id().to_owned(), i.state(), i.schedule_secs()))
            .collect::<Vec<_>>(),
        [
            (hex_id(2), InstallationState::Active, 300),
            (hex_id(3), InstallationState::Withdrawn, 300),
            (hex_id(4), InstallationState::PendingConsent, 300),
            (hex_id(5), InstallationState::Active, 300),
        ],
        "each installation in its state, on its interval"
    );
    assert!(
        installations
            .iter()
            .all(|i| i.calendar().is_none() && i.schedule_cursor().is_none()),
        "none has a calendar schedule"
    );
    let member_state =
        |store: &Store, who| store.member(who).expect("read").expect("member").state();
    assert_eq!(member_state(&store, alice), MemberState::Active, "alice");
    assert_eq!(member_state(&store, bob), MemberState::Suspended, "bob");
    assert_eq!(
        store
            .jobs_of(&hex_id(2))
            .expect("jobs")
            .iter()
            .map(|job| (job.period(), job.state()))
            .collect::<Vec<_>>(),
        [
            (3, JobState::Pending),
            (2, JobState::Running),
            (1, JobState::Succeeded),
            (0, JobState::Skipped),
        ],
        "installation 2's jobs, a pre-4f skipped period among them"
    );

    // Federation and memory grants, by their key fields.
    let conn = raw(&fx.path);
    let pairs = |sql: &str| -> Vec<(String, String)> {
        let mut statement = conn.prepare(sql).expect("prepare");
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    };
    assert_eq!(
        pairs("SELECT peer, state FROM federation_peer ORDER BY updated_at, peer"),
        [
            (did(0x30).to_string(), "trusted".to_owned()),
            (did(0x31).to_string(), "withdrawn".to_owned()),
        ],
        "peers"
    );
    assert_eq!(
        pairs("SELECT rumor_id, state FROM federation_outbox ORDER BY rumor_id"),
        [
            ("a1".repeat(32), "queued".to_owned()),
            ("f1".repeat(32), "queued".to_owned()),
        ],
        "queued messages"
    );
    assert_eq!(
        pairs("SELECT rumor_id, content FROM federation_inbox ORDER BY rumor_id"),
        [
            ("b1".repeat(32), "hello".to_owned()),
            ("b2".repeat(32), String::new()),
        ],
        "received messages"
    );
    assert_eq!(
        pairs(
            "SELECT state, coalesce(revoked_reason, '') FROM memory_grant \
             ORDER BY state, revoked_reason"
        ),
        [
            ("active".to_owned(), String::new()),
            ("revoked".to_owned(), "peer_withdrawn".to_owned()),
            ("revoked".to_owned(), "replaced".to_owned()),
        ],
        "memory grants"
    );
    assert_eq!(
        pairs("SELECT member, state FROM memory_remote_request"),
        [(alice.to_string(), "pending".to_owned())],
        "the pending memory request"
    );
    drop(conn);

    // The scheduler, by the new rules, on what the old store left: only
    // the active member's interval installation is listed; it has a job
    // running and one waiting, so no further job is made; and the waiting
    // one is not offered while the installation holds its lease.
    let now = UnixTime::from_secs(T0 + 3_000);
    assert_eq!(
        store
            .scheduled_installations()
            .expect("interval")
            .iter()
            .map(stratum_store::Installation::id)
            .collect::<Vec<_>>(),
        [hex_id(2)],
        "the suspended member's installation is not scheduled"
    );
    let audit_len = audit_rows(&fx.path).len();
    assert_eq!(
        store
            .consider_interval(&hex_id(2), &hex_id(99), now)
            .expect("consider"),
        IntervalPass::Waiting,
        "no new job behind the ones in progress"
    );
    assert!(
        store
            .eligible_jobs(now, 16, 2)
            .expect("eligible")
            .is_empty(),
        "the waiting job is not offered while the lease is current"
    );
    assert_eq!(audit_rows(&fx.path).len(), audit_len, "nothing written");
}
