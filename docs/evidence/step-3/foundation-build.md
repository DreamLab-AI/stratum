# Step 3a Wave 1: shared types and persistence, build report

Date: 4 December 2026. Scope: `crates/stratum-node-core`, `crates/stratum-node-config`, `crates/stratum-store`, the workspace version fields, and the minimum mechanical edits other crates needed to build and pass their existing tests. Contract: [step-3a.md](../../expectations/step-3a.md), revision 2. Nothing is committed; every change is in the working tree.

Revision 3 (`4f4d6c9`) was committed while this wave was being built. Its changes are the 310 s enforcement fallback, the gate's lease running from the sending of the poll, the upstream deadline wording, and "drained and untainted" for archive. All of them concern the controller and the gate. Nothing in the three crates here depends on them.

## Outcome

- **Versions.** Every crate and every inter-crate pin moved from `0.1.0-alpha.2` to `0.1.0-alpha.3`. `Cargo.lock` was updated with `cargo update -w --offline`, which changed only the nine workspace entries. `cargo package` was not run, as instructed.
- **`stratum-node-core`: done.** Two new states, three named state predicates, the gate's tolerant directory state, the error codes, the route wire types, and the profile path, matcher, document, ACL and owner check. Every new public item has rustdoc and a compiling example.
- **`stratum-node-config`: done.** `membership.removal_grace_days` and `limits.pod_bytes_per_tenant` are in the schema, so the seed text, `config show/apply` and `setup` pick them up through the schema-driven machinery. They have typed accessors and `is_over_quota`, and the pinned public hash is re-pinned.
- **`stratum-store`: done.** Schema 3 rebuilds the member table, and the migration chain writes literal versions. The lifecycle operations are suspend, resume, archive, remove, begin and finish purge, and measurement. Invitations and operation IDs are bound to the generation, re-admission is in, the D07 order is in `redeem` and `confirm`, and capacity has one definition. A committed Step 2 fixture backs the migration tests.
- **New dependencies:** none in the library code. One dev-dependency was added: `stratum-store` now dev-depends on `stratum-node-config`, a sibling workspace crate. It exists for one test that pins the store's `DEFAULT_REMOVAL_GRACE` to the configuration's default, so the two cannot drift.
- **Cryptography:** none was written. The operation fingerprint is SHA-256 from `sha2` through `Sha256Digest::of`, under a new domain tag.

## What was built

### `stratum-node-core` (published)

- `MemberState` gains `Suspended` and `Removed`, plus `MemberState::ALL`. The predicates are written as exhaustive matches, so the compiler catches a new variant inside the crate:
  - `holds_slot`: reserved, provisioned, active, suspended. This is capacity.
  - `may_provision`: reserved, provisioned, active. This is for repair, the reconciler and recorded provisioning failures. See contract question 1.
  - `is_listed`: provisioned, active, suspended. This is the gate directory and the unsigned profile read.
- **`DirectoryMemberState`** (`Known(MemberState)` or `Unknown`) is the mechanism for "unknown states fail closed, one member at a time".
  - It is used only on the gate's read path. Strict `MemberState` parsing is unchanged everywhere else.
  - Any string deserialises; a non-string is still an error. The unknown text is not kept.
  - `admits()` returns `Some` only for `provisioned` or `active`. A test parses a document that lists an invented state beside a valid member and keeps both entries.
- **`ErrorCode`** has three constants: `SUSPENDED` (403), `ARCHIVE_REQUIRED` (409) and `POD_DATA_PRESENT` (409). It also has `as_str`, `status`, `from_code` and `ALL`. No error code had a home in core before. The pre-Step-3a codes stay as string literals in the controller, the gate and the CLI; I did not move them.
- **Wire types** live in `members.rs`. Requests are `Serialize + Deserialize` with `deny_unknown_fields`, and serialise in declaration order. Responses ignore unknown members, following the CLI convention.
  - `MemberActionRequest {node, operation_id}` serves suspend, resume and archive.
  - `RemoveRequest {node, operation_id, require_archive}`: `require_archive` defaults to `true` and is always written.
  - `SuspendResponse {state, enforcement, directory_rev, suspension}` and `ResumeResponse {state}`.
  - `ArchiveResponse {directory, entries, bytes, manifest}`.
  - `RemoveResponse {state, purge_not_before, archive}`, where `archive` is a `RemovalArchive`.
  - `MemberView` and `Enforcement` (`enforcing`/`enforced`).
  - `RemovalArchive` is `Archive(EventId)` or `Waived`, with the text form `"waived"` or 64 lowercase hex digits. It cannot be ambiguous.
- **Profile:**
  - Constants: `PROFILE_CARD_RELATIVE` (`profile/card`), `PROFILE_CONTENT_TYPE` (`text/turtle`) and `PROFILE_MAX_BYTES` (65 536).
  - `profile_card_path(&DidNostr) -> PodPath` builds the path.
  - `profile_owner(&[u8]) -> Option<DidNostr>` is the exact byte matcher. It requires `/pods/` + 64 bytes in `[0-9a-f]` + `/profile/card`, and the key must be a valid point. It never decodes.
  - `profile_card(&DidNostr) -> String`, `profile_acl(&DidNostr) -> String` and `card_names_owner(&[u8], &DidNostr) -> bool`.
- **Profile document text:**
  - The card is `<#me> a foaf:Person ; owl:sameAs <did:nostr:<pk>> .`, with `foaf` and `owl` prefixes.
  - The ACL has exactly the two rules measured in [profile-spike.md](profile-spike.md): `#owner` with Read, Write and Control, and `#public` with `foaf:Agent` Read. Both use the root-relative `acl:accessTo </pods/<pk>/profile/card>`, and there is no `acl:default`.
- **`card_names_owner`** is conservative and has no parser dependency; the workspace has no Turtle parser. A small tokenizer handles IRIs, all four string quotings with escapes, comments, punctuation, and `@prefix`/`PREFIX` directives. It returns `true` only when all of these hold:
  - some statement whose subject is `<#me>` has the predicate `owl:sameAs` (with `owl:` bound to the OWL namespace at that point) or the full IRI, with the object `<did:nostr:<owner>>`;
  - that statement has no brackets;
  - there is no `@base`/`BASE`;
  - no IRI anywhere, prefix declarations included, begins with `did:` (in any case) unless it is exactly the owner's.

  It never accepts an identifier that appears only in a comment or a literal, under another subject, under another predicate, or alongside a second key. The same goes for any other `did:` IRI, including one built from a prefix such as `@prefix d: <did:> .`. All of these are tested; the full list is in the tests section.

### `stratum-node-config` (published)

| Field | Type, range | Default | Class |
|---|---|---|---|
| `membership.removal_grace_days` | integer `0..=3650` | 30 | live |
| `limits.pod_bytes_per_tenant` | integer `0..=i64::MAX` | 10 737 418 240 (10 GiB) | live |

- Accessors: `removal_grace_days() -> u32`, `removal_grace() -> Duration` (whole days; the 120 s floor is the node's), `pod_bytes_per_tenant() -> u64` and `is_over_quota(pod_bytes: u64) -> bool` (limit above 0 and bytes strictly above it). That last one is the single definition of "over quota".
- The `membership.max_tenants` description now says suspended members count and removed ones do not. Descriptions are not hashed.
- **Public hash.** Both fields are public, so the default hash changes from `7d5336b0…2d0f30` to `33c6b7acd29d112dc03edcb005d3cae7bb851f295bc20cc29973c56d1a4e2772`.
  - I computed it outside the crate with `printf 'stratum.public-config.v1\n…' | sha256sum`.
  - The same pipeline reproduces the old pin from the old text, which checks the method.
  - The "every public field changes the hash" test covers both new fields.
  - Nothing outside the config crate pins the value.

### `stratum-store` (unpublished, documented to the workspace standard)

**Schema 3** ([schema.rs](../../../crates/stratum-store/src/schema.rs)):

- **Literal versions.** Each step sets its own target version under `AND value = <prior>` (`set_schema_version(conn, from, to)`), so a step cannot be skipped (D46).
- **Same schema on every path.** A fresh file runs v1 → v2 → v3 in its creating transaction. Fresh, v1 and v2 files therefore end with identical `sqlite_schema` text, and a test compares all three.
- **Invitation table.** `invitation` gains `generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1)`.
- **Member table rebuild, in one transaction.** Rename `member` to `member_v2`, create the new `member` under its final name, copy, then drop `member_v2`. `PRAGMA foreign_key_check` runs before commit. The new table keeps every v2 constraint: the primary key, `invitation UNIQUE REFERENCES invitation(id)`, `operation_id UNIQUE` and the state `CHECK`, now with six states.
- **New columns:**
  - `generation` and `suspension`;
  - `suspended_from` and `suspended_at`;
  - `removed_at` and `purge_not_before`;
  - `removal_archive` or `removal_waived_by`;
  - the archive claim: `archive_event`, `archive_generation`, `archive_suspension`, `archive_recorded_at`;
  - `purge_begun_at` and `purged_at`;
  - `over_quota`;
  - `pod_bytes`, `measured_at`, `measurement_ms` and `measured_generation`.
- **Column constraints.**
  - Exactly while the state holds: `suspended_from`/`suspended_at` while suspended, `purge_not_before` while removed or cancelled, `removed_at` while removed, `cancelled_at` while cancelled.
  - A removed row has exactly one of archive or waiver, and no other row has either.
  - The archive claim, the measurement and the purge progress are each all-or-nothing.
- **The copy.** Rows get generation 1, suspension 0 and `over_quota` 0. A `cancelled` row gets `cancelled_at + grace`, where the grace is the caller's, floored at 120 s.
- **Audit.** Existing audit rows are untouched. One `store.migrated` record (`from`, `to`, `cancelled_grace_secs`) is appended in the same transaction.
- **Read-only handles** on v2 files read every membership and invitation as generation 1, so verify-restore of a Step 2 backup works.

**Operation binding.**

- Every administrator member operation binds its operation ID to the action, the member, the member's generation (read inside the immediate transaction) and the request body digest. The operations are cancel, repair, suspend, resume, archive and remove.
- The fingerprint is `SHA-256("stratum-store/operation-member/v2\0" ‖ "member:<hex>:<generation>" ‖ 0 ‖ body digest)`, and the action is compared separately. Any mismatch is the existing `OperationConflict` (409).
- Invitation revocation keeps its v1 tag.

**D07.** `redeem` and `confirm_member` read the signer's membership first, and return `Suspended` before any stored response is looked up.

**Capacity.** The SQL `IN (...)` list is built from `MemberState::ALL.filter(holds_slot)`. A unit test pins the generated SQL, and an acceptance test compares the count with the Rust rule over a store holding a member in every state.

**Answering a resend before the work.** `member_operation_response` is a read-only form of the same generation-bound replay check, and it writes nothing. The archive route pauses writes and builds the archive before it can call `record_archive`. With this lookup it can answer a re-signed resend from the stored response first, instead of repeating the archive or refusing on a precondition that has since changed. Step 2's backup route has only an event-ID pre-check, so it is not a precedent here. The route order to use is: look up, test the preconditions, do the work, then `record_archive`, whose own check still settles a race with a concurrent resend.

**Re-admission.** Removed or cancelled → `reserved` under generation + 1, inside `redeem`. The invitation must record exactly that generation, and the caller's `PodData` must be `Absent`. Every per-generation field is cleared, and the audit records `generation`, `previous_generation` and `previous_state`.

## Public API Wave 2 will call

### Core (re-exported from the crate root)

```rust
impl MemberState {
    pub const ALL: [MemberState; 6];
    pub fn holds_slot(self) -> bool;     // reserved | provisioned | active | suspended
    pub fn may_provision(self) -> bool;  // reserved | provisioned | active
    pub fn is_listed(self) -> bool;      // provisioned | active | suspended
}
#[non_exhaustive] pub enum DirectoryMemberState { Known(MemberState), Unknown }
impl DirectoryMemberState { pub fn admits(self) -> Option<MemberState>; pub fn known(self) -> Option<MemberState>; }
impl From<MemberState> for DirectoryMemberState; // + Serialize/Deserialize (lenient read)

pub struct ErrorCode; // SUSPENDED 403, ARCHIVE_REQUIRED 409, POD_DATA_PRESENT 409, ALL
impl ErrorCode { pub const fn as_str(self) -> &'static str; pub const fn status(self) -> u16; pub fn from_code(&str) -> Option<Self>; }

#[non_exhaustive] pub enum Enforcement { Enforcing, Enforced }
pub struct MemberActionRequest { pub node: DidNostr, pub operation_id: OperationId }
pub struct RemoveRequest { pub node: DidNostr, pub operation_id: OperationId, pub require_archive: bool }
pub struct SuspendResponse { pub state: MemberState, pub enforcement: Enforcement, pub directory_rev: u64, pub suspension: u64 }
pub struct ResumeResponse { pub state: MemberState }
pub struct ArchiveResponse { pub directory: String, pub entries: u64, pub bytes: u64, pub manifest: EventId }
#[non_exhaustive] pub enum RemovalArchive { Archive(EventId), Waived } // Display/FromStr/serde: hex or "waived"
pub struct ParseRemovalArchiveError;
pub struct RemoveResponse { pub state: MemberState, pub purge_not_before: UnixTime, pub archive: RemovalArchive }
pub struct MemberView {
    pub did: DidNostr, pub state: MemberState, pub generation: u64, pub suspension: u64,
    pub reserved_at: UnixTime, pub provisioned_at: Option<UnixTime>, pub activated_at: Option<UnixTime>,
    pub suspended_at: Option<UnixTime>, pub cancelled_at: Option<UnixTime>, pub removed_at: Option<UnixTime>,
    pub enforcement: Option<Enforcement>, pub over_quota: bool, pub pod_bytes: Option<u64>,
    pub measured_at: Option<UnixTime>, pub measurement_ms: Option<u64>,
    pub purge_not_before: Option<UnixTime>, pub archive: Option<EventId>,
}

pub const PROFILE_CARD_RELATIVE: &str;   // "profile/card"
pub const PROFILE_CONTENT_TYPE: &str;    // "text/turtle"
pub const PROFILE_MAX_BYTES: usize;      // 65_536
pub fn profile_card_path(owner: &DidNostr) -> PodPath;
pub fn profile_owner(target: &[u8]) -> Option<DidNostr>;
pub fn profile_card(owner: &DidNostr) -> String;
pub fn profile_acl(owner: &DidNostr) -> String;
pub fn card_names_owner(card: &[u8], owner: &DidNostr) -> bool;
```

### Config

```rust
impl Config {
    pub fn removal_grace_days(&self) -> u32;
    pub fn removal_grace(&self) -> Duration;
    pub fn pod_bytes_per_tenant(&self) -> u64;
    pub fn is_over_quota(&self, pod_bytes: u64) -> bool;
}
```

### Store

```rust
pub const DB_SCHEMA_VERSION: u32 = 3;
pub const MIN_PURGE_GRACE: Duration;        // 120 s
pub const DEFAULT_REMOVAL_GRACE: Duration;  // 30 days, pinned to the config default

impl Store {
    pub fn open_with_grace(path: impl AsRef<Path>, grace: Duration) -> Result<Store, OpenError>;
    // open(path) == open_with_grace(path, DEFAULT_REMOVAL_GRACE)

    // Read-only replay check bound like the operation; for the archive route before its work.
    pub fn member_operation_response(&self, m: &Mutation, did: DidNostr, action: &str) -> Result<Option<StoredResponse>, MemberError>;

    pub fn suspend_member<F>(&mut self, m: &Mutation, did: DidNostr, respond: F) -> Result<Outcome<Member>, MemberError>;
    pub fn resume_member<F>(&mut self, m: &Mutation, did: DidNostr, respond: F) -> Result<Outcome<Member>, MemberError>;
    pub fn record_archive<F>(&mut self, m: &Mutation, did: DidNostr, archive: &NewArchive, respond: F) -> Result<Outcome<Member>, MemberError>;
    pub fn remove_member<F>(&mut self, m: &Mutation, did: DidNostr, removal: &Removal, respond: F) -> Result<Outcome<Member>, MemberError>;
    pub fn begin_purge(&mut self, did: DidNostr, now: UnixTime, actor: Actor) -> Result<PurgeStart, PurgeError>;
    pub fn finish_purge(&mut self, did: DidNostr, generation: u64, now: UnixTime, actor: Actor) -> Result<Member, PurgeError>;
    pub fn record_measurement(&mut self, did: DidNostr, measurement: &Measurement, quota: QuotaState) -> Result<QuotaUpdate, MemberError>;
    // F: FnOnce(&Member) -> StoredResponse, called inside the transaction

    // Changed signatures:
    pub fn cancel_member<F>(&mut self, m: &Mutation, did: DidNostr, grace: Duration, respond: F) -> Result<Outcome<Member>, MemberError>;
    // issue_invitation / redeem: unchanged signatures; NewInvitation and Admission gained `pod_data: PodData`.
    // member(did) is the single-member read for GET /members/{pk}.
}

#[non_exhaustive] pub enum PodData { Absent, Present }
#[non_exhaustive] pub enum ArchivePolicy { Required, Waived }
pub struct Removal { pub archive: ArchivePolicy, pub grace: Duration }
pub struct NewArchive { pub reference: EventId, pub generation: u64, pub suspension: u64 }
pub struct ArchiveClaim;      // reference(), generation(), suspension(), recorded_at()
#[non_exhaustive] pub enum RemovalBasis { Archive(EventId), Waived { by: DidNostr } } // to_wire() -> RemovalArchive
#[non_exhaustive] pub enum PurgeProgress { NotStarted, Begun { at }, Done { begun_at, done_at } }
#[non_exhaustive] pub enum PurgeBasis { Archive(EventId), Waived { by: DidNostr }, Cancelled }
pub struct PurgeTicket;       // did(), generation(), basis()
#[non_exhaustive] pub enum PurgeStart { Begun(PurgeTicket), Resumed(PurgeTicket) } // ticket()
pub struct Measurement;       // new(generation, pod_bytes, measured_at, duration); getters
#[non_exhaustive] pub enum QuotaState { Within, Over }
#[non_exhaustive] pub enum QuotaUpdate { Changed(Member), Unchanged(Member), Stale(Member) }

impl Member { // new accessors
    pub fn generation(&self) -> u64;           pub fn suspension(&self) -> u64;
    pub fn suspended_from(&self) -> Option<MemberState>; pub fn suspended_at(&self) -> Option<UnixTime>;
    pub fn removed_at(&self) -> Option<UnixTime>;       pub fn purge_not_before(&self) -> Option<UnixTime>;
    pub fn removal(&self) -> Option<RemovalBasis>;      pub fn archive(&self) -> Option<ArchiveClaim>;
    pub fn purge(&self) -> PurgeProgress;               pub fn over_quota(&self) -> bool;
    pub fn measurement(&self) -> Option<Measurement>;
}
impl Invitation { pub fn generation(&self) -> u64; }
```

**New error variants:**

- `InvitationError::PodDataPresent`.
- `RedeemError::{Suspended, PodDataPresent, WrongGeneration { invited, expected }}`.
- `MemberError::{Suspended, ArchiveRequired, ArchiveMismatch { generation, suspension }, GraceOutOfRange}`.
- The new `PurgeError::{UnknownMember, NotPurgeable { state }, GraceNotElapsed { not_before }, ClockBehindAudit { latest }, NotBegun, GenerationMismatch, Database}`.

**New audit actions (reserved):** `member.suspended`, `member.resumed`, `member.archived`, `member.removed`, `member.quota_changed`, `purge.begun`, `purge.done`. Every `member.*` and `invitation.*` record now carries `generation`.

**The directory revision** lives in controller memory (`directory.rs`), not in the store.

- Every `Outcome::Fresh` of suspend, resume and remove changes what the gate sees, and so does every `QuotaUpdate::Changed`. The controller announces the revision after commit.
- `SuspendResponse.directory_rev` sits in the stored response, which is built inside the transaction. The controller therefore has to reserve the next revision under its directory lock inside the `respond` closure, then publish it after commit.

**Behaviour Wave 2 should know:**

- `remove_member(Required)` accepts only an archive claim whose generation and suspension number are current. Resume clears the claim.
- `remove_member` and `cancel_member` revoke every `issued` invitation for the key, expired or not, and list them in the audit detail.
- `begin_purge` checks, in order: state, then `now >= purge_not_before`, then `now >=` the last audit time.
  - A begun but unfinished purge returns `Resumed` with no new record.
  - A finished purge may be begun again.
  - `finish_purge` is idempotent.
- `record_measurement` returns `Stale` for another generation, or for a measurement completed before the stored one; nothing is written. It audits only a change of the flag, with actor `system`.

## Mechanical edits outside my crates (placeholder behaviour for Wave 2)

| File | Edit | What it does now | Wave 2 must |
|---|---|---|---|
| `stratum-controller/src/api/members.rs` (invite) | `NewInvitation { …, pod_data: PodData::Present }` | **Fails closed.** An invitation for a removed or cancelled key is refused with `InvitationError::PodDataPresent`, which the existing wildcard maps to **500 `internal`**. Invitations for new keys are unaffected. | Test the pod data set on disk; map `PodDataPresent` to 409 `pod_data_present`. |
| `stratum-controller/src/api/tenant.rs` (redeem) | `Admission { …, pod_data: PodData::Present }` | **Fails closed.** No removed or cancelled key is re-admitted. | Test the pod data set at redemption. |
| `stratum-controller/src/api/members.rs` (cancel) | Passes `core.runtime.running.config().removal_grace()` to `cancel_member` | Real behaviour, not a placeholder: cancellation stores `purge_not_before` and revokes the key's unredeemed invitations. | Nothing. |
| `stratum-controller/tests/step2/admission.rs` | `e2_3_refusals_table`'s last assertion: a cancelled key presenting its used invitation | Was 200 with `state: cancelled` (Step 2's "a cancelled key cannot be admitted again"). Now 403 `invitation_refused` ("already used"), because a cancelled key goes down the re-admission path. The contract supersedes this Step 2 expectation. | Nothing, unless the lead prefers a different refusal. |
| `stratum-store/tests/acceptance/membership.rs` | Same change at store level (`AlreadyMember(cancelled)` → `Err(AlreadyRedeemed)`); `PodData::Absent` and a grace added to call sites | Test-only. | Nothing. |
| `stratum-store/tests/acceptance/migration.rs` | The Step 1 migration's `to` is now `3` | Test-only. | Nothing. |

**Not done in other crates (Wave 2), and important:**

0. **Archive route order.** Call `member_operation_response(…, action::MEMBER_ARCHIVED)` before the enforced and backup checks and before the pause, so a resend is answered from the stored response (E3a.25).
1. **The controller's `redeem` and `confirm` still answer a stored response before the store sees the request.** `ctx.authenticate_mutation(&core.store, …)` returns `Mutating::Stored` by event ID before `store.redeem`/`confirm_member` run, so the store's D07 ordering never fires for an exact resend. The controller must check `member(signer).state() == Suspended` before `authenticate_mutation`'s stored-response lookup on these two routes.
2. **New store errors fall into existing wildcards and reach the client as 500 `internal`.** These are `RedeemError::{Suspended, PodDataPresent, WrongGeneration}` and `MemberError::{Suspended, ArchiveRequired, ArchiveMismatch, GraceOutOfRange}`. They need mapping to `ErrorCode` and to `invitation_refused` as appropriate.
3. **The directory still lists only `provisioned` and `active`.** The controller's answer filters with `matches!(…, Provisioned | Active)`. It should use `is_listed()` and add `over_quota` (always serialised). The gate's `AnswerMember.state` is still the strict `MemberState`; it should become `DirectoryMemberState`, with `over_quota` read as `#[serde(default)]`.
4. **Boot still calls `Store::open`, so the default 30-day grace applies at migration.** This is exact for a Step 2 → 3a upgrade (see contract question 3). Use `open_with_grace` if the configured grace is ever known before the first open.
5. **Reconciler and repair.** `repair_member`, `record_provision_failure` and `mark_provisioned` refuse suspended and removed members in the store. The controller must also test `may_provision()` before any external call, per E3a.19.
6. **CLI.** Exit codes and messages for the three new error codes are not added.

## The Step 2 fixture

`crates/stratum-store/tests/fixtures/step2.db`, SHA-256 `385595c6ddc787713e3ab10c53ac4b5b55707ffc066eb66e644093518b35e713`, audit tail `18:4712eca7319062ceb2514b6aaadf785946278485c41a2e5756ac6c2e628f1632`.

**Provenance.** It was written by the **alpha.2 store code path** before I changed any store source. I used a throwaway integration test, since deleted, which drove the public API of the unmodified crate at commit `e9c9792`:

- `bound()` (node DID, token, challenge, claim);
- four `issue_invitation` and `redeem` pairs;
- `mark_provisioned` for two members and `confirm_member` for one;
- `cancel_member` by administrator operation `cancel-23`;
- an issued invitation for a fifth key, and a sixth revoked by operation `revoke-25`;
- then `PRAGMA wal_checkpoint(TRUNCATE)`.

The result is members in every Step 2 state: `reserved`, `provisioned`, `active`, and `cancelled` at `1700000060`. It also holds a targeted administrator operation stored under the old fingerprint, which exercises the binding change on migrated data.

**The Step 2 binary refuses a v3 file without changing it.** I observed this directly rather than by inference.

1. A temporary test in this tree (deleted afterwards) copied the fixture to a private scratch file and opened it with the new `Store::open`. That migrated it to version 3, and the test then checkpointed the WAL.
2. The alpha.2 sources went into a scratch directory outside the repository: `git archive e9c9792 | tar -x -C <scratch>/alpha2`. No worktree or branch was used. Commit `e9c9792` is the alpha.2 tree this wave started from; `HEAD` will not be alpha.2 once the lead commits.
3. This test went into the extracted tree as `crates/stratum-store/tests/zz_open_v3.rs`:

   ```rust
   #[test]
   fn alpha2_refuses_v3() {
       let path = std::path::PathBuf::from(std::env::var("V3_DB").unwrap());
       let before = std::fs::read(&path).unwrap();
       let rw = stratum_store::Store::open(&path);
       let ro = stratum_store::Store::open_read_only(&path);
       assert!(matches!(rw, Err(stratum_store::OpenError::UnsupportedSchema { found: 3, supported: 2 })));
       assert!(matches!(ro, Err(stratum_store::OpenError::UnsupportedSchema { found: 3, supported: 2 })));
       assert_eq!(std::fs::read(&path).unwrap(), before, "bytes unchanged");
   }
   ```

   It was run with `V3_DB=<scratch>/v3db/stratum.db CARGO_TARGET_DIR=<scratch>/alpha2-target cargo test --offline -p stratum-store --test zz_open_v3 -- --nocapture`, and printed the results of the two opens:

```
alpha.2 Store::open -> Err("database schema version 3 is not supported (this binary supports 2)")
alpha.2 Store::open_read_only -> Err("database schema version 3 is not supported (this binary supports 2)")
bytes unchanged: 118784 bytes
test result: ok. 1 passed; 0 failed
```

This shows the alpha.2 *store library* refusing; it does not exercise the alpha.2 `stratumd` binary or container. Inside the repository, `e3a_23_a_newer_file_is_refused_unchanged` shows the current store refusing version 4 in the same way.

## Tests

| Crate | New or changed targets | Result |
|---|---|---|
| core | `tests/member_state.rs` (5): predicates over every state against a hand-written table; tolerant directory reading; one unknown member beside a valid one. `tests/members.rs` (5): error codes, request order and strictness, response tolerance, `RemovalArchive`, view round trip. `tests/profile.rs` (10, three of them property tests): the E3a.13 raw-byte table (34 targets, including every spelling profile-spike Q3 found the pod server serves), "accepted implies exactly the canonical path" over arbitrary bytes, single-byte edits, the exact card and ACL text, 7 customised cards accepted, 23 hostile or unclear cards refused (two of them DIDs built from a prefix or of another method). `admission.rs` and `error_traits.rs` extended. Unit tests for the tokenizer. Doctests for every new item. | 207 passed, 15 binaries |
| config | `validation.rs`: defaults, inclusive ranges, zero behaviour, `is_over_quota` at and above the limit. `schema.rs`: field set and classes, value types. `public_hash.rs`: canonical text and hash re-pinned; both fields change the hash. Doctests. | 161 passed, 11 binaries |
| store | `migration_v3.rs` (8): E3a.23 on the fixture (states kept, generation 1, `purge_not_before` from cancellation plus grace, audit rows byte for byte, chain verifies from the pre-migration checkpoint, one `store.migrated`, second open a no-op); the 120 s floor; fresh, v1 and v2 schema identical; rollback on a copy failure (a v2 row the v3 `CHECK` refuses) and on a version-update failure (a trigger on `meta`); read-only v2; a Step 2 cancel retried after the upgrade is 409; v4 refused unchanged. `lifecycle.rs` (16): E3a.1 suspend from all six states with audit fields; E3a.7 resume for both remembered states; E3a.17 archive binding (archive, resume, suspend, remove is refused), waiver audited, 120 s floor; revocation on removal and cancellation, bystander untouched; E3a.20 generation-bound invitations, re-admission with pod data present at issue and at redemption, field reset, audit generations, cancelled key without purge; E3a.25 binding to action, member, generation and body plus a stored resend; E3a.3 D07 for redeem and confirm with the original event IDs; E3a.10 capacity over every state, suspension frees nothing, removal frees one; **a re-admission racing another redemption for the last slot, two handles, two threads, a barrier, 30 rounds**; E3a.18 purge refusals, begun, resumed, done, idempotence, the three bases; E3a.21 stale generation, older measurement, change audited, restart keeps the flag; E3a.19 provisioning refuses suspended and removed; generation on every membership record; the member read; default grace equals the config default; the read-only lookup answers a re-signed archive resend after a resume, conflicts on another body, action or generation, and writes nothing. | 136 passed, 5 binaries |
| workspace | `cargo test --workspace --no-fail-fast`, with `STRATUM_TEST_POD_SERVER` set. The e2e (12) and real-pod (2) targets ran against the pod server. | **1014 passed, 0 failed, 0 ignored, 73 binaries** |

## Gate output (read)

All four were run again after the last edit; the output below is from that final run.

`cargo fmt --all -- --check`: exit 0, no output.

`cargo clippy --workspace --all-targets --locked -- -D warnings`: exit 0, no warnings, after `cargo update -w --offline`. Three long scenario tests carry `#[expect(clippy::too_many_lines, reason = "one scenario walked end to end")]`, as the controller's test crates already do.

`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`: exit 0.
```
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 3.76s
   Generated …/doc/stratum_controller/index.html and 10 other files
```

`cargo test --workspace --no-fail-fast`: exit 0, 73 binaries, 1014 passed, 0 failed, 0 ignored.

## Contract questions

Each was decided by the trust boundary and the simpler mechanism, and implemented as described.

1. **Repair eligibility.** The brief said "provisioned or active only". The contract says only that repair and the reconciler refuse `suspended` and `removed`. Step 2's repair main path is `reserved` → `provisioned`, and the reconciler acts on `reserved` members, so excluding `reserved` would break Step 2 (E2.25). `may_provision()` is therefore reserved, provisioned or active, and refuses cancelled, suspended and removed. If "provisioned or active" was meant for something else, it is `matches!` on two variants.
2. **"Bumps the directory revision" in the store.** The revision is in controller memory, per epoch. The store reports which outcomes change the directory, and the controller bumps after commit (see "The directory revision" above). Nothing new is persisted.
3. **"The grace configured at migration".** The store cannot read the configuration before it opens, because the configuration lives inside it. `open_with_grace` takes the grace, and `open` uses `DEFAULT_REMOVAL_GRACE` (30 days), pinned to the config default by a test. No alpha.2 document can contain `removal_grace_days`; it is an unknown key there and fails validation. So on a Step 2 → 3a upgrade the configured grace is always the default, and `open` is exact.
4. **The profile's identifying statement.** The contract says "one further statement naming the owner's `did:nostr`" without naming a predicate. I chose `owl:sameAs <did:nostr:<pk>>`, the back-link the pod server's own `did:nostr` resolver checks for (`solid-pod-rs/src/interop.rs:283`).
5. **"Names the owner".** Without a Turtle parser in the workspace, `card_names_owner` is a strict tokenizer check that fails towards "conflict" (see above). A card it rejects needs `--replace`.
6. **The archive reference format** is the signed manifest's event ID (`EventId`, 64 lowercase hex). Step 2's backup manifest is already a signed NIP-78 event, and the hex form can never be `"waived"`.
7. **Step 2 operations retried after the upgrade are 409.** Binding operation IDs to the generation changes the fingerprint (new tag `operation-member/v2`), so a Step 2 member operation re-signed after the upgrade conflicts instead of replaying. The operation had already committed, so 409 is safe. This is tested.
8. **Cross-generation resends.** D31 proposed returning the stored response marked `historical: true`. The contract says 409, and I implemented 409. An exact resend of the same event ID still replays, but such an event is at most 60 s old.
9. **"Unredeemed" invitations** includes issued invitations that have expired; they are revoked too.
10. **An invitation issued for a key that holds a membership** records the current generation. It admits no one (`redeem` answers `AlreadyMember`, or `Suspended`), and removal revokes it.
11. **A cancelled key presenting its used invitation** was 200 with `state: cancelled` in Step 2. It is now refused as already used, because cancelled is a re-admission candidate (the test edit is listed above). A removed key gets the same, consistent with "indistinguishable from a stranger".
12. **Measurement staleness.** Besides the generation, a measurement completed earlier than the stored one is stale. This covers D41's "old scan finishing late" without a sequence number.
13. **Wire field names the contract leaves open:**
    - `ArchiveResponse {directory, entries, bytes, manifest}`;
    - `MemberView.measurement_ms`, `suspended_at`, `removed_at`, `cancelled_at`;
    - `enforcement: null` unless suspended;
    - requests carry `node` like every other administrator request;
    - `DirectoryMemberState::Unknown` serialises as `"unknown"`.
14. **Directory member `over_quota`.** Per the brief, the directory types stay in the gate and the controller, so the `over_quota` field is Wave 2's to add there. Core provides the tolerant state type, and `Member::over_quota()` provides the value.
15. **Ranges.** `removal_grace_days` has a maximum of 3650 and `pod_bytes_per_tenant` a maximum of `i64::MAX`; the contract gives no maxima.
16. **Purge after a completed purge** may be begun again, and it should find nothing to delete. `finish_purge` twice is harmless. The purge actor is the caller's choice; `Actor::Operator` is the natural one for the offline command.
17. **The time on `member.quota_changed`** is the later of the measurement time and the last audit time, so audit times never go backwards.

## Unfinished

Nothing in scope is unfinished. Wave 2 items are listed under "Not done in other crates". Not run, as instructed: `cargo package`, Docker, any host trial.
