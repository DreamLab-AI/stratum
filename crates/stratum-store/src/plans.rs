//! The query plans of the scheduler's per-second statements (Step 4f).
//!
//! `lease` and `job` rows are never deleted, so a statement the scheduler
//! runs every second must not read either table from end to end. Each test
//! asks SQLite for the plan of the statement the store really runs, on a
//! file at the current schema, and checks which index every read of
//! `lease` and `job` goes through.

use rusqlite::Connection;

use crate::job::{eligible_jobs_sql, JOB_IN_PROGRESS_SQL};
use crate::lease::{
    job_leases_sql, latest_lease_sql, CURRENT_LEASES_SQL, INSTALLATION_CURRENT_LEASE_SQL,
    OWNER_CURRENT_LEASES_SQL,
};
use crate::schedule::{late_jobs_sql, JOB_HAS_LEASE_SQL, SKIP_LATE_JOB_SQL};
use crate::Store;

/// The detail lines of `EXPLAIN QUERY PLAN` for `sql`.
fn plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut statement = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("the statement prepares on a current file");
    // Parameters stay unbound: the plan does not depend on their values.
    let mut rows = statement.raw_query();
    let mut lines = Vec::new();
    while let Some(row) = rows.next().expect("plan row") {
        lines.push(row.get::<_, String>(3).expect("plan detail"));
    }
    lines
}

/// The plan lines that read `table`, under any alias.
fn reads<'a>(plan: &'a [String], table: &str, alias: &str) -> Vec<&'a str> {
    plan.iter()
        .map(String::as_str)
        .filter(|line| {
            [table, alias].iter().any(|name| {
                line.starts_with(&format!("SCAN {name}"))
                    || line.starts_with(&format!("SEARCH {name}"))
            })
        })
        .collect()
}

/// Asserts that every read of `lease` and `job` in the plan of `sql` goes
/// through one of `indexes`, and that each of `indexes` is used.
fn assert_indexed(conn: &Connection, what: &str, sql: &str, indexes: &[&str]) {
    let plan = plan(conn, sql);
    let mut touched = reads(&plan, "lease", "l");
    touched.extend(reads(&plan, "job", "j"));
    assert!(!touched.is_empty(), "{what}: reads lease or job: {plan:#?}");
    for line in &touched {
        assert!(
            indexes
                .iter()
                .any(|index| line.contains(&format!("INDEX {index}"))),
            "{what}: `{line}` does not use one of {indexes:?}\n{plan:#?}"
        );
    }
    for index in indexes {
        assert!(
            touched
                .iter()
                .any(|line| line.contains(&format!("INDEX {index}"))),
            "{what}: {index} is not used\n{plan:#?}"
        );
    }
}

fn current_store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let store = Store::open(dir.path().join("stratum.db")).expect("open");
    (dir, store)
}

/// A4: the list of jobs to claim reads the pending jobs through their
/// partial index, and both lease subqueries through the partial indexes
/// of current leases.
#[test]
fn a4_the_list_of_jobs_to_claim_reads_only_pending_jobs_and_current_leases() {
    let (_dir, store) = current_store();
    assert_indexed(
        &store.conn,
        "eligible_jobs",
        &eligible_jobs_sql(),
        &[
            "job_pending",
            "lease_current_installation",
            "lease_current_owner",
        ],
    );
}

/// A4: the claim's three counts read only current leases, and its busy
/// check only the jobs in progress.
#[test]
fn a4_the_claims_guards_read_only_current_leases_and_jobs_in_progress() {
    let (_dir, store) = current_store();
    assert_indexed(
        &store.conn,
        "the installation's current lease",
        INSTALLATION_CURRENT_LEASE_SQL,
        &["lease_current_installation"],
    );
    assert_indexed(
        &store.conn,
        "the member's current leases",
        OWNER_CURRENT_LEASES_SQL,
        &["lease_current_owner"],
    );
    let node = plan(&store.conn, CURRENT_LEASES_SQL);
    assert!(
        node.iter()
            .any(|line| line.contains("INDEX lease_current_")),
        "the node's count reads a partial index of current leases: {node:#?}"
    );
    assert_indexed(
        &store.conn,
        "a job in progress",
        JOB_IN_PROGRESS_SQL,
        &["job_in_progress"],
    );
    assert_indexed(
        &store.conn,
        "has the job had a lease",
        JOB_HAS_LEASE_SQL,
        &["lease_job"],
    );
}

/// A4: the late jobs are found among the pending jobs, and "never had a
/// lease" is a probe of the leases by job, in the select and the update.
#[test]
fn a4_late_jobs_are_found_among_pending_jobs_and_leases_by_job() {
    let (_dir, store) = current_store();
    assert_indexed(
        &store.conn,
        "skip_late_jobs, the select",
        &late_jobs_sql(),
        &["job_pending", "lease_job"],
    );
    let update = plan(&store.conn, SKIP_LATE_JOB_SQL);
    assert!(
        update
            .iter()
            .any(|line| line.starts_with("SEARCH job USING INDEX sqlite_autoindex_job_1")),
        "the update finds its job by primary key: {update:#?}"
    );
    assert!(
        reads(&update, "lease", "l")
            .iter()
            .all(|line| line.contains("INDEX lease_job")),
        "and its leases by job: {update:#?}"
    );
}

/// B0a: the leases a claim waits on are read by job and by installation,
/// the installation's latest without a sort.
#[test]
fn a4_the_leases_a_claim_waits_on_are_read_through_indexes() {
    let (_dir, store) = current_store();
    assert_indexed(
        &store.conn,
        "a job's leases",
        &job_leases_sql(),
        &["lease_job"],
    );
    let latest = latest_lease_sql();
    assert_indexed(
        &store.conn,
        "an installation's latest lease",
        &latest,
        &["lease_installation"],
    );
    assert!(
        plan(&store.conn, &latest)
            .iter()
            .all(|line| !line.contains("TEMP B-TREE")),
        "the latest lease is read from the end of the index, not sorted"
    );
}

/// Prints every plan above: `cargo test -p stratum-store --lib plans::print
/// -- --ignored --nocapture`.
#[test]
#[ignore = "prints the plans for a report; asserts nothing"]
fn print_the_plans() {
    let (_dir, store) = current_store();
    for (what, sql) in [
        ("eligible_jobs", eligible_jobs_sql()),
        (
            "claim: installation holds a current lease",
            INSTALLATION_CURRENT_LEASE_SQL.to_owned(),
        ),
        (
            "claim: the member's current leases",
            OWNER_CURRENT_LEASES_SQL.to_owned(),
        ),
        (
            "claim: the node's current leases",
            CURRENT_LEASES_SQL.to_owned(),
        ),
        (
            "busy check: a job in progress",
            JOB_IN_PROGRESS_SQL.to_owned(),
        ),
        (
            "is_late: has the job had a lease",
            JOB_HAS_LEASE_SQL.to_owned(),
        ),
        ("skip_late_jobs: select", late_jobs_sql()),
        ("skip_late_jobs: update", SKIP_LATE_JOB_SQL.to_owned()),
        ("leases_before_claim: the job's", job_leases_sql()),
        (
            "leases_before_claim: the installation's latest",
            latest_lease_sql(),
        ),
    ] {
        println!("== {what}");
        for line in plan(&store.conn, &sql) {
            println!("   {line}");
        }
    }
}
