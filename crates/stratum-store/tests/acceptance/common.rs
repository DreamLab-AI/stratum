//! Shared fixtures: keys, claim bodies, prepared stores and state probes.

use std::path::{Path, PathBuf};

use stratum_node_core::{
    ChallengeId, ClaimBody, ClaimFields, DidNostr, EventId, NostrSecretKey, OperationId, Revision,
    Sha256Digest, UnixTime,
};
use stratum_store::{ClaimReceipt, Mutation, Outcome, Store, StoredResponse};
use tempfile::TempDir;

pub(crate) const T0: u64 = 1_700_000_000;
pub(crate) const TTL: u64 = 300;
pub(crate) const TOKEN: &[u8] = b"bootstrap-token-0123456789abcdef";
pub(crate) const CONFIG: &str = "# seed\n[node]\nname = \"pod\"\n";
pub(crate) const MAX_CHALLENGES: usize = 16;

pub(crate) fn now() -> UnixTime {
    UnixTime::from_secs(T0)
}

pub(crate) fn at(offset: u64) -> UnixTime {
    UnixTime::from_secs(T0 + offset)
}

pub(crate) fn did(byte: u8) -> DidNostr {
    NostrSecretKey::from_hex(&format!("{byte:02x}").repeat(32))
        .expect("fixed test key is valid")
        .public()
}

pub(crate) fn node() -> DidNostr {
    did(6)
}

pub(crate) fn admin() -> DidNostr {
    did(7)
}

pub(crate) fn other() -> DidNostr {
    did(8)
}

pub(crate) fn event(byte: u8) -> EventId {
    EventId::from_bytes([byte; 32])
}

pub(crate) fn op(text: &str) -> OperationId {
    text.parse().expect("fixed operation id is valid")
}

/// A temporary directory holding one store path.
pub(crate) struct Fixture {
    pub(crate) dir: TempDir,
    pub(crate) path: PathBuf,
}

/// The directory is made `0700`: the store requires a snapshot directory
/// closed to group and others, and tests snapshot into it.
pub(crate) fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("temporary directory");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
        .expect("private temporary directory");
    let path = dir.path().join("stratum.db");
    Fixture { dir, path }
}

/// A store with the node DID recorded and the bootstrap token installed.
pub(crate) fn prepared(path: &Path) -> Store {
    let mut store = Store::open(path).expect("open store");
    store
        .set_node_did_if_absent(node(), now())
        .expect("record node did");
    store
        .install_bootstrap_token(TOKEN, now())
        .expect("install token");
    store
}

pub(crate) fn body_for(nonce: u8, claimant: DidNostr, config: &str) -> ClaimBody {
    ClaimBody::new(ClaimFields {
        nonce: ChallengeId::from_bytes([nonce; 16]),
        node: node(),
        claimant,
        expires_at: at(TTL),
        base_revision: Revision::new(0),
        config_sha256: Sha256Digest::of(config.as_bytes()),
    })
}

/// Issues a challenge for `claimant` and returns the claim body.
pub(crate) fn issue(store: &mut Store, nonce: u8, claimant: DidNostr) -> ClaimBody {
    let body = body_for(nonce, claimant, CONFIG);
    store
        .create_challenge(&body, CONFIG, now(), MAX_CHALLENGES)
        .expect("create challenge");
    body
}

pub(crate) fn claim_mutation(
    event_byte: u8,
    signer: DidNostr,
    body: &ClaimBody,
    time: UnixTime,
) -> Mutation {
    Mutation::new(event(event_byte), signer, time).with_request_sha256(body.sha256())
}

pub(crate) fn claim_response(receipt: &ClaimReceipt) -> StoredResponse {
    StoredResponse::new(
        200,
        format!(
            "{{\"administrator\":\"{}\",\"revision\":{}}}",
            receipt.administrator(),
            receipt.revision()
        )
        .into_bytes(),
    )
}

/// A store whose administrator is bound by event 1, with revision 1.
pub(crate) fn bound(path: &Path) -> (Store, StoredResponse) {
    let mut store = prepared(path);
    let body = issue(&mut store, 1, admin());
    let outcome = store
        .claim(
            &claim_mutation(1, admin(), &body, now()),
            &body,
            Some(TOKEN),
            claim_response,
        )
        .expect("claim");
    let Outcome::Fresh { response, .. } = outcome else {
        panic!("first claim must be fresh");
    };
    (store, response)
}

pub(crate) fn apply_mutation(
    event_byte: u8,
    signer: DidNostr,
    operation: &str,
    body: &[u8],
) -> Mutation {
    Mutation::new(event(event_byte), signer, at(10))
        .with_operation_id(op(operation))
        .with_request_sha256(Sha256Digest::of(body))
}

pub(crate) fn raw(path: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).expect("raw connection");
    conn.busy_timeout(std::time::Duration::from_secs(10))
        .expect("busy timeout");
    conn
}

pub(crate) fn audit_len(store: &Store) -> u64 {
    store
        .verify_audit()
        .expect("audit chain verifies")
        .sequence()
        + 1
}

/// Everything a refused bootstrap or apply must leave untouched.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) administrator: Option<DidNostr>,
    pub(crate) head: Revision,
    pub(crate) token: bool,
    pub(crate) challenges: usize,
    pub(crate) audit_len: u64,
    pub(crate) replay_rows: i64,
}

pub(crate) fn state(store: &Store) -> State {
    let replay_rows: i64 = raw(store.path())
        .query_row("SELECT count(*) FROM request", [], |row| row.get(0))
        .expect("count replay rows");
    State {
        administrator: store
            .administrator()
            .expect("read administrator")
            .map(|a| a.did()),
        head: store.head_revision().expect("read head"),
        token: store.has_bootstrap_token().expect("read token"),
        challenges: store
            .outstanding_challenges(now())
            .expect("count challenges"),
        audit_len: audit_len(store),
        replay_rows,
    }
}

/// Takes a current file back to what the schema 7 (Step 4f, slice 1) store
/// wrote: drops what the schema 8 migration added and writes version 7.
/// Only for a file that holds no secret row.
pub(crate) fn back_to_schema_7(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP INDEX federation_inbox_receipt_due;
         ALTER TABLE federation_inbox DROP COLUMN receipt;
         ALTER TABLE installation DROP COLUMN schedule_hold_noted;
         ALTER TABLE installation DROP COLUMN schedule_floor;
         DROP TABLE egress_day; DROP TABLE egress_usage; DROP TABLE installation_egress;
         DROP TABLE application_egress;
         DROP TABLE installation_secret; DROP TABLE secret_release;
         UPDATE meta SET value = 7 WHERE key = 'schema_version';",
    )
    .expect("back to schema 7");
}

/// Takes a current file back to what the schema 10 (Step 4f, slice 4b)
/// store wrote: drops the column the schema 11 migration added and writes
/// version 10. The rows stay, as the schema 10 store left them.
pub(crate) fn back_to_schema_10(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP INDEX federation_inbox_receipt_due;
         ALTER TABLE federation_inbox DROP COLUMN receipt;
         ALTER TABLE installation DROP COLUMN schedule_hold_noted;
         ALTER TABLE installation DROP COLUMN schedule_floor;
         UPDATE meta SET value = 10 WHERE key = 'schema_version';",
    )
    .expect("back to schema 10");
}

/// Takes a current file back to what the schema 9 (Step 4f, slice 3) store
/// wrote: drops the four columns the schema 10 migration added and writes
/// version 9. The rows stay, as the slice 3 store left them.
pub(crate) fn back_to_schema_9(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP INDEX federation_inbox_receipt_due;
         ALTER TABLE federation_inbox DROP COLUMN receipt;
         ALTER TABLE installation DROP COLUMN schedule_hold_noted;
         ALTER TABLE installation DROP COLUMN schedule_floor;
         ALTER TABLE installation_egress DROP COLUMN actuates;
         ALTER TABLE installation_egress DROP COLUMN lan_json;
         ALTER TABLE application_egress DROP COLUMN actuation;
         ALTER TABLE application_egress DROP COLUMN lan;
         UPDATE meta SET value = 9 WHERE key = 'schema_version';",
    )
    .expect("back to schema 9");
}

/// Takes a current file back to what the schema 8 (Step 4f, slice 2) store
/// wrote: drops what the schema 9 migration added and writes version 8.
/// Only for a file that holds no egress row.
pub(crate) fn back_to_schema_8(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP INDEX federation_inbox_receipt_due;
         ALTER TABLE federation_inbox DROP COLUMN receipt;
         ALTER TABLE installation DROP COLUMN schedule_hold_noted;
         ALTER TABLE installation DROP COLUMN schedule_floor;
         DROP TABLE egress_day; DROP TABLE egress_usage; DROP TABLE installation_egress;
         DROP TABLE application_egress;
         UPDATE meta SET value = 8 WHERE key = 'schema_version';",
    )
    .expect("back to schema 8");
}

/// Takes a current file back to what the schema 6 (Step 4e) store wrote:
/// drops everything the schema 7 and 8 migrations added and writes
/// version 6. Only for a file that holds no Step 4f data.
pub(crate) fn back_to_schema_6(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "DROP INDEX federation_inbox_receipt_due;
         ALTER TABLE federation_inbox DROP COLUMN receipt;
         ALTER TABLE installation DROP COLUMN schedule_hold_noted;
         ALTER TABLE installation DROP COLUMN schedule_floor;
         DROP TABLE egress_day; DROP TABLE egress_usage; DROP TABLE installation_egress;
         DROP TABLE application_egress;
         DROP TABLE installation_secret; DROP TABLE secret_release;
         DROP INDEX lease_current_installation; DROP INDEX lease_current_owner;
         DROP INDEX lease_job; DROP INDEX lease_installation;
         DROP INDEX job_pending; DROP INDEX job_in_progress;
         ALTER TABLE installation DROP COLUMN schedule_cron;
         ALTER TABLE installation DROP COLUMN schedule_tz;
         ALTER TABLE installation DROP COLUMN schedule_missed;
         ALTER TABLE installation DROP COLUMN schedule_paused;
         ALTER TABLE installation DROP COLUMN schedule_cursor;
         ALTER TABLE installation DROP COLUMN schedule_rev;
         ALTER TABLE installation DROP COLUMN schedule_changes_from;
         ALTER TABLE installation DROP COLUMN schedule_changes;
         ALTER TABLE job DROP COLUMN scheduled_for;
         UPDATE meta SET value = 6 WHERE key = 'schema_version';",
    )
    .expect("back to schema 6");
}
