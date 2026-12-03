# stratum-store build report (Step 1)

Crate: `crates/stratum-store` (internal, `publish = false`). Nothing committed, no worktrees created.

## Gate results (run from the workspace root, output read)

| Gate | Result |
|---|---|
| `cargo build -p stratum-store` | finished, no warnings |
| `cargo fmt -p stratum-store -- --check` | exit 0 |
| `cargo clippy -p stratum-store --all-targets -- -D warnings` | clean |
| `cargo test -p stratum-store` | 58 integration tests passed, 3 doctests passed, 0 unit tests |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps` | clean |

Race tests (`concurrent`/`racing` filter, 4 tests) passed 15 consecutive runs after the final change, and 30 consecutive runs before it; the full suite passed 10 consecutive runs.

## Public API

- `Store::open(path)`: WAL, `synchronous=FULL`, foreign keys, `BUSY_TIMEOUT` (10 s). A fresh file gets the schema and genesis audit record in one immediate transaction. `Store::open_read_only(path)`: for snapshots; writes fail with a `DatabaseError` whose `is_read_only()` is true.
- Identity: `node_did`, `set_node_did_if_absent(did, now) -> NodeDidRecord::{Recorded, AlreadyRecorded}`.
- Bootstrap token: `install_bootstrap_token(token, now) -> TokenInstall::{Installed, Unchanged}` (stores SHA-256 only; replace allowed while unbound; refused once bound; minimum 16 bytes), `has_bootstrap_token`. Comparison uses `subtle::ConstantTimeEq` on the digests.
- Administrator: `administrator() -> Option<Administrator>`.
- Challenges: `create_challenge(&ClaimBody, config_text, now, max_outstanding)`, `challenge(id)`, `outstanding_challenges(now)`, `purge_expired_challenges(now)`, `expire_all_challenges(now, actor)`.
- Request-driven mutations take a `Mutation` (event ID, signer, optional body SHA-256, optional `OperationId`, now; `Mutation::from_verified(&VerifiedRequest, now)` builds it) and a `respond: FnOnce(&T) -> StoredResponse` callback run inside the transaction, and return `Outcome::{Fresh { value, response }, Replayed(StoredResponse)}`:
  - `claim(mutation, &ClaimBody, Option<&[u8]> token, respond) -> Outcome<ClaimReceipt>`
  - `apply_config(mutation, base_revision, text, respond) -> Outcome<AppliedRevision>`
  - `record_operation(mutation, action, detail, respond) -> Outcome<Checkpoint>` (administrator operations whose effect is outside the store, e.g. backup)
- Config: `head_revision` (0 when none), `config_text(rev)`, `active_revision`, `set_active_revision(rev, now, actor)`.
- Replay: `stored_response(event_id)` (read-only pre-check; the mutating methods check inside their own transaction regardless).
- Audit: `append_audit(now, actor, action, detail)`, `audit_checkpoint()`, `verify_audit()`, `verify_audit_against(checkpoint)`, `audit_entries(from, limit)`. `Checkpoint` has text form `<seq>:<64 hex>` (`Display`/`FromStr`). `Actor::{System, Operator, Principal(DidNostr)}`. `AuditDetail = BTreeMap<String, String>`. Action names the store writes are in `stratum_store::action`.
- Snapshot: `snapshot_into(dest)`.
- Constants: `DB_SCHEMA_VERSION = 1`, `AUDIT_ENCODING_VERSION = 1`, `AUDIT_HASH_DOMAIN = b"stratum.audit.v1"`, `APPLICATION_ID` (`STRT`), `BUSY_TIMEOUT`, `MIN_BOOTSTRAP_TOKEN_LEN`, `AUDIT_ACTION_MAX_LEN`.
- Errors, one per operation family, all `#[non_exhaustive]`, `thiserror`, lowercase: `OpenError`, `TokenError`, `ChallengeError`, `ClaimError`, `ApplyError`, `ActivateError`, `OperationError`, `AppendAuditError`, `AuditError`, `SnapshotError`, `OperationConflictError`, `InvalidActionError`, `ParseCheckpointError`. `DatabaseError` is opaque: it keeps only the SQLite extended code (or a corrupt/out-of-range kind), never SQL text, in both `Display` and `Debug`.

### Full signatures of the mutation entry points

```rust
// All three run in one BEGIN IMMEDIATE transaction; `respond` runs inside it.
impl Store {
    pub fn claim<F>(
        &mut self,
        mutation: &Mutation,
        body: &ClaimBody,
        token: Option<&[u8]>,
        respond: F,
    ) -> Result<Outcome<ClaimReceipt>, ClaimError>
    where
        F: FnOnce(&ClaimReceipt) -> StoredResponse;

    pub fn apply_config<F>(
        &mut self,
        mutation: &Mutation,
        base_revision: Revision,
        text: &str,
        respond: F,
    ) -> Result<Outcome<AppliedRevision>, ApplyError>
    where
        F: FnOnce(&AppliedRevision) -> StoredResponse;

    pub fn record_operation<F>(
        &mut self,
        mutation: &Mutation,
        action: &str,
        detail: &AuditDetail,
        respond: F,
    ) -> Result<Outcome<Checkpoint>, OperationError>
    where
        F: FnOnce(&Checkpoint) -> StoredResponse;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutation { /* private: event_id, actor, now, request_sha256, operation_id */ }

impl Mutation {
    pub fn new(event_id: EventId, actor: DidNostr, now: UnixTime) -> Self;
    pub fn from_verified(request: &VerifiedRequest, now: UnixTime) -> Self;
    #[must_use]
    pub fn with_request_sha256(mut self, digest: Sha256Digest) -> Self;
    #[must_use]
    pub fn with_operation_id(mut self, operation_id: OperationId) -> Self;
    pub fn event_id(&self) -> EventId;
    pub fn actor(&self) -> DidNostr;
    pub fn now(&self) -> UnixTime;
    pub fn request_sha256(&self) -> Option<Sha256Digest>;
    pub fn operation_id(&self) -> Option<&OperationId>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome<T> {
    Fresh { value: T, response: StoredResponse },
    Replayed(StoredResponse),
}

impl<T> Outcome<T> {
    pub fn response(&self) -> &StoredResponse;
    pub fn into_response(self) -> StoredResponse;
    pub fn is_replayed(&self) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StoredResponse { /* private: status: u16, body: Vec<u8> */ }

impl StoredResponse {
    pub fn new(status: u16, body: Vec<u8>) -> Self;
    pub fn status(&self) -> u16;
    pub fn body(&self) -> &[u8];
    pub fn into_body(self) -> Vec<u8>;
}
```

`ClaimReceipt` exposes `administrator()`, `revision()`, `config_sha256()` and `audit() -> Checkpoint`. `AppliedRevision` exposes `base()`, `revision()`, `config_sha256()` and `audit()`.

## Table layout (all `STRICT`)

| Table | Content |
|---|---|
| `meta` | `schema_version`, `audit_encoding_version` |
| `node_identity` | one row (`id = 1` check): DID, recorded_at |
| `bootstrap_token` | one row: SHA-256 (32 bytes), installed_at; deleted by the claim |
| `config_revision` | revision ≥ 1 (PK), exact text, SHA-256, created_at, actor, event_id |
| `config_state` | one row: active_revision (FK to config_revision) |
| `administrator` | one row: DID, bound_at, revision (FK); the single-row constraint makes a second binding impossible |
| `challenge` | id (16 bytes, PK), claimant, exact claim body bytes, exact config text, created_at, expires_at |
| `request` | replay table: event_id (PK), operation_id (UNIQUE, nullable), actor, request SHA-256, action, status, response bytes, recorded_at; never pruned |
| `audit` | seq (PK, ≥ 0), exact record bytes, prev_hash, hash |

## Transaction and audit design

- Every write is `BEGIN IMMEDIATE`, so concurrent writers from any handle or process are serialised and each sees the last commit.
- Request-driven mutations run, in one transaction: replay check (seen event ID → stored response; seen operation ID → stored response when signer and body digest match, `OperationConflict` otherwise), their own checks, their writes, the audit record, then `respond` and the replay-row insert. Any failure rolls all of it back.
- Claim order: replay → no administrator bound → token present and matching (constant time) → challenge exists, unexpired (`now < expires_at`, matching `ClaimBody::check`), byte-identical body → signer is the claimant → body names the recorded node → base revision is head → insert revision `base+1` with the stored config text, bind the stored claimant, delete the token and all challenges, audit, record response. No committed value comes from an unsigned parameter.
- Audit record encoding: compact JSON, fields in fixed order `v, seq, time, node, actor, action, detail`; detail is a `BTreeMap` so key order never depends on serde feature unification. `hash = SHA-256("stratum.audit.v1" ‖ prev_hash ‖ record_bytes)`; genesis prev is 32 zero bytes. Verification recomputes every hash from stored bytes and checks stored hash, link, contiguous sequence from 0 and each record's embedded `seq` and `v`. The crate docs state the limit: truncation at the tail and a full rewrite are detectable only against an external checkpoint.
- Open refuses a foreign SQLite file or another schema version before any write (including the journal-mode switch); the newer-version test compares file bytes before and after.
- Snapshot: destination claimed with `create_new` (so an existing empty file, which `VACUUM INTO` alone accepts, is refused), then `VACUUM INTO ?1`, then the copy is switched to a rollback journal and fsynced so it is one self-contained file. On failure the created file and any sidecars are removed.

## Tests (single `tests/acceptance` binary, real SQLite files in temp directories)

- open (7): genesis only on fresh file; WAL and version recorded; reopen appends nothing; newer schema refused read-write and read-only with file bytes unchanged; foreign file refused; read-only open of a missing file creates nothing; 8 threads opening one fresh file produce one genesis.
- identity (5): node DID recorded once; 8 threads racing open + record on a non-existent file agree on one DID with exactly one recorder; token stored only as digest and token bytes absent from the file; token rules; no token install after binding.
- challenge (8): exact bytes and config text kept, expiry boundary; cap of 16 and purge on expiry; config-digest, node, expiry, stale-base and duplicate refusals; node DID required; refused after binding; creation not audited; expire-all clears and audits; purge removes only expired.
- claim (12): success commits binding, revision 1, token and challenge consumption, audit record and stored response together; wrong token (challenge kept, right token then works); missing token; second claim; replayed event (byte-identical, state and audit length unchanged); expired at the exact boundary and live one second earlier; altered body (two variants); signer not claimant; unknown challenge; 8 concurrent valid claimants with separate handles → exactly one administrator, the rest `AlreadyBound`; injected failure via `RAISE(ABORT)` triggers on `audit`, `request` and `administrator` leaves no partial state and the same request then succeeds fresh; arbitrary response bytes returned verbatim.
- apply (9): next revision on head; stale → typed error, state unchanged; not bound / not administrator; replay byte-identical with audit unchanged; operation-ID retry returns stored result, different body conflicts; 8 racing applies on one base → one revision; failed audit insert fails the apply; active marker set separately; `record_operation` audited and idempotent.
- audit (11): exact encoding and hashes pinned; verifies against own and earlier checkpoints; edited record (`HashMismatch`); edited record with recomputed hash (`BrokenLink` at next); removed record (`SequenceGap`); reordered rows (`BrokenLink`); shifted chain; truncation passes `verify_audit` but fails `verify_audit_against` (`Truncated`); identical histories give identical chains; full rewrite verifies but `Diverged` against checkpoint; action validation; checkpoint text round trip.
- snapshot (5): snapshot verifies with same tail, no sidecar files, rollback journal; read-only snapshot refuses writes and bytes stay unchanged; existing destination refused even when empty and left untouched; restore expires challenges, keeps the replay table, replays the claim and extends the backup checkpoint; snapshot of a fresh store verifies.

All tampering is done with raw SQL on a snapshot copy, verified through `Store::open_read_only`.

## Bug found during the build

Concurrent first opens failed about 2 runs in 5 with `NotStratumDatabase` or `SQLITE_BUSY`. Causes: the pre-open probe ran several statements outside a transaction, so each saw a different snapshot while another process created the schema; and two connections switching a rollback-journal file to WAL deadlock on the shared-to-exclusive upgrade, which SQLite reports as `BUSY` without calling the busy handler. Fixed by running the probe in one read transaction and retrying the WAL switch within `BUSY_TIMEOUT`.

## Changes from the brief

- Challenge creation and `purge_expired_challenges` are not audited: both are reachable without authentication, and auditing them would let any local process grow the log.
- `expire_all_challenges` takes an `actor` parameter (restore runs as `Actor::Operator`).
- Genesis has `time: 0` and `node: null`, because `open(path)` takes no time and no DID exists yet.
- Refused requests are not recorded in the replay table; they change nothing, and a repeat is refused again.
- A reused operation ID with the same signer and body digest returns the stored response; with a different body it is `OperationConflict`.
- The claim checks for a bound administrator before the token, so a second claim reports `AlreadyBound`.
- Read-only snapshot access is `Store::open_read_only`, not a separate type. The snapshot is switched to a rollback journal and fsynced after `VACUUM INTO`, so it is not the raw `VACUUM INTO` output.
- No new workspace dependencies. `Cargo.lock` gained this crate's entries. Changes to `docs/design/agent-runtime.md` and `docs/reviews/` in the working tree are not mine.

## Contract issues for the lead

1. **E1.16 tail equality would fail every valid restore.** `expire_all_challenges` appends an audit record, so a restored chain's tail is past the manifest tail. `verify-restore` should do a prefix check (`verify_audit_against(manifest checkpoint)`), or run before the expiry. The restore test uses the prefix check.
2. **E1.10 says every mutating body carries `operation_id`; the claim body has none.** Claim idempotency rests on the event ID alone.
3. **"Backup refused: no recipient" through `append_audit` is not idempotent.** A repeated signed request appends a second refusal record. Recommend the controller send the refusal through `record_operation` with the failure status as the stored response, so a repeat returns the stored refusal.
4. **Audit encoding is deterministic.** Identical histories produce identical chains (pinned by a test); two fresh nodes therefore share a genesis hash, and installations are distinguished only from the `node.did_recorded` record onward.
