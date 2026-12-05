# Step 3b-2 wave 0: the store (engineer 0b)

Date: 2026-12-05
Scope: `crates/stratum-store`. Contract `docs/expectations/step-3b.md` revision 2 (the 3b-2 parts), plan `docs/evidence/step-3/step-3b2-plan.md` §3.7, Q11, Q13, Q16, Q19, Q20.
Schema: version 4 unchanged. No table, column, index or migration was added; `schema.rs` was not edited.

Files: new `src/application.rs`, `src/installation.rs`, `src/job.rs`, `src/lease.rs`; changed `src/app_key.rs`, `src/lifecycle.rs`, `src/audit.rs`, `src/error.rs`, `src/lib.rs`; new tests `tests/acceptance/catalogue.rs`, `tests/acceptance/jobs.rs`, declared in `tests/acceptance/main.rs`.

---

## What other crates see

### Conventions (read first)

- **Two method shapes.**
  - Administrator and member `POST` paths take `&Mutation` and a `respond` closure, and return `Outcome<T>`. This is the same shape as `suspend_member`.
    - In one immediate transaction they run the replay check, the signer check, the guard, the writes, the audit records, and store `respond`'s response in the replay table.
    - A resend returns `Outcome::Replayed(stored)`, executes nothing and does not call `respond`.
    - The operation ID is bound to the audit action and to the target named below. A different request under the same operation ID is `OperationConflict`.
  - The controller's own transitions (claim, start, result, end, expire, skip, scheduler create) return a plain `Result`. They act as `Actor::System`.
- **A failed guard writes nothing.** No row of any table changes, no audit record is appended and no replay row is written (E3b.30). Every refusal is an `Err` returned before commit, so the transaction rolls back.
- **Identifiers.** Application, installation, job and lease identifiers are 32 lower-case hexadecimal characters.
  - The caller draws them; the store has no random source.
  - Create methods refuse a malformed one with `InvalidId`.
  - Reads take `&str` and answer `None` for an unknown identifier.
  - A lease ID is the signer's `LeaseId` written as 32 hex characters.
- **Lease secrets.** The store takes and keeps the 32-byte SHA-256 of the lease secret, never the secret. No audit record holds the hash.
- **Older files.** Every read returns empty, `None`, `0` or `false` on a handle whose schema is below 4 (a read-only v1–v3 snapshot), as `app_keys()` does.
- **Store types, not node-core types.** The store defines its own state and row types, mirroring the schema's `CHECK` values exactly, as it already does for keys (`KeyDisableReason`). The controller maps them to node-core's `ApplicationState`, `InstallationState`, `GrantState`, `JobState`, `KeyReason` and the ID types once engineer 0a lands them.
  - Every `as_str()` returns the wire and stored name.
  - Every enum is `#[non_exhaustive]`.
- **Directory revision.** As in Step 3a, the store does not hold it. After an `Outcome::Fresh` of `withdraw_installation`, `disable_application`, `consent_installation` and `resume_installation_after_restore`, the caller publishes a new revision. Suspend, resume and remove already do so; their `respond` may reserve the revision while the transaction is open.

### New public types

| Type | Shape |
|---|---|
| `ApplicationState` | `Approved`, `Withdrawn`, `Disabled`; `as_str()` = `approved` / `withdrawn` / `disabled` |
| `NewApplication` | `{ id: String, name: String, version: String, image_id: String, manifest_json: String }` |
| `Application` | accessors `id() name() version() image_id() manifest_json() -> &str`, `state()`, `approved_at() updated_at() -> UnixTime`, `withdrawn_at() disabled_at() -> Option<UnixTime>` |
| `ApplicationListing` | `{ application: Application, installations: u64 }` |
| `ApplicationDisabled` | `{ application: Application, keys: Vec<AppKey>, revoked: Vec<LeaseRef>, cancelled: Vec<JobRef> }` |
| `InstallationState` | `PendingConsent`, `Active`, `Withdrawn`, `Removed` (`pending_consent` …) |
| `WorkspaceMode` | `None`, `Read`, `Write` (`none` / `read` / `write`) |
| `GrantState` | `Offered < Consented < Withdrawn < CleanupReported` (`Ord` by progress) |
| `NewInstallation` | `{ id: String, application: String, schedule_secs: u64, workspace_mode: WorkspaceMode }` |
| `OfferedContainer` | `{ path: String, turtle: String, sha256: [u8; 32] }`: one container's rendered authorisation (node-core `grant::render_offered`) |
| `InstallationKey` | `{ pk: DidNostr, origin: String }` |
| `Installation` | accessors `id() application_id() -> &str`, `owner() -> DidNostr`, `generation() schedule_secs() -> u64`, `workspace_mode()`, `state()`, `app_pk() -> Option<DidNostr>`, `created_at()`, `activated_at() withdrawn_at() removed_at() -> Option<UnixTime>`. `activated_at` is the schedule's activation time |
| `GrantRecord` | `{ container_path, offered_turtle: String, offered_sha256: [u8; 32], state: GrantState, consented_at, withdrawn_at, cleanup_reported_at: Option<UnixTime> }`, always listed in manifest order |
| `KeyAttached` | `{ installation: Installation, key: AppKey, grants: Vec<GrantRecord> }` |
| `Consent` | `{ grant_sha256: [u8; 32], request: Vec<u8>, event: Vec<u8> }` (request body and NIP-98 event, verbatim) |
| `ConsentRecord` | `{ request: Vec<u8>, event: Vec<u8> }` |
| `Consented` | `{ installation: Installation, key: AppKey }` |
| `Withdrawn` | `{ installation, key: Option<AppKey>, cleanup_pending: Vec<String>, revoked: Vec<LeaseRef>, cancelled: Vec<JobRef> }` |
| `CleanupReport` | `{ containers: Vec<String>, event: Vec<u8> }` |
| `CleanupRecorded` | `{ reported: Vec<String>, cleanup_pending: Vec<String> }`: the tenant answer's `grant` is `cleanup_reported` when `cleanup_pending` is empty, else `withdrawn` |
| `Resumed` | `{ installation, key: AppKey }` |
| `InstallationSummary` | `{ installation, application_name, application_version: String, key: Option<AppKey>, grants: Vec<GrantRecord>, jobs: JobCounts }`; `grant_state() -> Option<GrantState>` (least advanced), `cleanup_pending() -> Vec<String>` |
| `InstallationTarget<'a>` | `Create`, `Installation(&'a str)` |
| `JobState` | `Pending`, `Running`, `Succeeded`, `Failed`, `Cancelled`, `Conflict`, `Skipped`; `ALL`, `is_terminal()` |
| `ResultKind` | `Created`, `Existing`, `Conflict`, `InsufficientStorage`, `NotGranted` (`insufficient_storage`, `not_granted`); `names_resource()`, `job_state()` |
| `NewJob` | `{ id: String, installation: String, period: u64 }` |
| `Job` | accessors `id() installation_id()`, `period() generation() attempts() -> u64`, `state()`, `next_eligible_at() -> Option<UnixTime>`, `outcome() -> Option<ResultKind>`, `result_resource() -> Option<&str>`, `result_sha256() -> Option<[u8; 32]>`, `result_length() -> Option<u64>`, `exit_code() -> Option<i64>`, `created_at() updated_at()` |
| `JobCreate` | `Created(Job)`, `Existing(Job)`; `job() -> &Job` |
| `JobRef` | `{ job: String, installation: String, owner: DidNostr }` |
| `JobCounts` | `{ pending, running, succeeded, failed, cancelled, conflict, skipped: u64 }`; `get(JobState)` |
| `LeaseState` | `Claimed`, `Started`, `Ended`, `Revoked`, `Expired`; `ALL`, `is_current()` |
| `Lease` | accessors `id() job_id() installation_id()`, `owner()`, `generation() attempt()`, `state()`, `secret_sha256() -> [u8; 32]`, `deadline()`, `container_name() -> Option<&str>`, `result_body_sha256() -> Option<[u8; 32]>`, `claimed_at()`, `started_at() ended_at() -> Option<UnixTime>` |
| `LeaseRef` | `{ lease, job, installation: String, owner: DidNostr, generation: u64 }`: what to close, drop from the view and stop |
| `ClaimArgs` | `{ lease: String, secret_sha256: [u8; 32], deadline: UnixTime, now: UnixTime, max_current: u64 }` |
| `JobResult` | `{ outcome: ResultKind, resource: Option<String>, sha256: Option<[u8; 32]>, length: Option<u64> }` (the result body without `lease`) |
| `ResultOutcome` | `Recorded { job: Job, ack: Vec<u8> }`, `Identical(Vec<u8>)`, `Conflict` |
| `ExpiryCause` | `Deadline`, `ClaimLost { container_started: bool }` |
| `LeaseViewEntry` | `{ lease: Lease, app_pk: DidNostr, application: String, manifest_json: String }` |
| Constants | `MAX_ATTEMPTS = 3`, `FIRST_RETRY_DELAY = 30 s`, `SECOND_RETRY_DELAY = 120 s`, `MAX_GRANT_CONTAINERS = 8`, `MIN_SCHEDULE_SECS = 300`, `MAX_SCHEDULE_SECS = 604_800` |
| Errors | `ApplicationError`, `InstallationError`, `JobError` (variants below; all `#[non_exhaustive]`, `Clone + PartialEq`) |

### Audit action names (`stratum_store::action`, all reserved)

`APPLICATION_APPROVED` `application.approved`, `APPLICATION_WITHDRAWN` `application.withdrawn`, `APPLICATION_DISABLED` `application.disabled`, `INSTALLATION_CREATED` `installation.created`, `INSTALLATION_WITHDRAWN` `installation.withdrawn`, `INSTALLATION_REMOVED` `installation.removed`, `INSTALLATION_RESUMED` `installation.resumed`, `CONSENT_RECORDED` `consent.recorded`, `GRANT_CLEANUP_REPORTED` `grant.cleanup_reported`, `JOB_CREATED` `job.created`, `JOB_SKIPPED` `job.skipped`, `JOB_SUCCEEDED` `job.succeeded`, `JOB_CONFLICT` `job.conflict`, `JOB_FAILED` `job.failed`, `JOB_CANCELLED` `job.cancelled`, `LEASE_CLAIMED` `lease.claimed`, `LEASE_STARTED` `lease.started`, `LEASE_ENDED` `lease.ended`, `LEASE_EXPIRED` `lease.expired`, `LEASE_REVOKED` `lease.revoked`.

Reserving them makes `append_audit` and `record_operation` refuse these strings. No crate outside the store uses them today (searched).

Every record's detail carries:
- `target`;
- `generation`, where the object has one (installation, job, lease, key);
- `owner`, for installation, job and lease records;
- `event_id` and `operation_id`, when a `Mutation` caused it;
- `cause` (`withdrawal`, `suspension`, `application`, `removal`, `deadline`, `claim_lost`, `restore`) on revocations and expiries.

### Applications (administrator; `Outcome`, signer must be the bound administrator)

| Method | Guard | Audit | On guard failure |
|---|---|---|---|
| `approve_application<F: FnOnce(&Application) -> StoredResponse>(&mut self, mutation: &Mutation, new: &NewApplication, respond: F) -> Result<Outcome<Application>, ApplicationError>` | administrator; id well formed and unused. Replay bound to `application.approved` and the fixed target `application:approve`, so a resend carrying a freshly drawn id still replays. The controller has already validated the manifest and checked the image through the runner | `application.approved` | `NotBound`, `NotAdministrator`, `InvalidId`, `AlreadyExists`, `OperationConflict` |
| `withdraw_application<F: FnOnce(&Application) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, respond: F) -> Result<Outcome<Application>, ApplicationError>` | `approved`; bound to `application.withdrawn` + `application:{id}` | `application.withdrawn` | `UnknownApplication`, `InvalidTransition { from }` |
| `reapprove_application<F>(… same …) -> Result<Outcome<Application>, ApplicationError>` | `withdrawn`; bound to `application.approved` + `application:{id}`; touches no key | `application.approved` (`from = withdrawn`) | `UnknownApplication`, `InvalidTransition { from }` |
| `disable_application<F: FnOnce(&ApplicationDisabled) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, respond: F) -> Result<Outcome<ApplicationDisabled>, ApplicationError>` | `approved` or `withdrawn`; bound to `application.disabled` + `application:{id}`. Same transaction: every undestroyed key of its installations gains `application`; every current lease is revoked; every `pending`/`running` job is cancelled | `key.disabled` (reason `application`) per key, `lease.revoked`, `job.cancelled`, `application.disabled` | `UnknownApplication`, `InvalidTransition { from: Disabled }` |
| `application_operation_response(&self, mutation: &Mutation, id: Option<&str>, action: &str) -> Result<Option<StoredResponse>, ApplicationError>` | read-only replay lookup (`None` = approval) | — | `OperationConflict` |
| `application(&self, id: &str) -> Result<Option<Application>, DatabaseError>` | read | — | — |
| `applications(&self) -> Result<Vec<ApplicationListing>, DatabaseError>` | every application and its installation count (`GET /api/v1/applications`) | — | — |
| `approved_applications(&self) -> Result<Vec<Application>, DatabaseError>` | the catalogue (`GET /api/v1/catalogue`) | — | — |

`clear_app_key_disable_reason` already refuses `application` and `withdrawal` (unchanged), so the application reason is never lifted.

### Installations and grants

| Method | Guard | Audit | On guard failure |
|---|---|---|---|
| `create_installation<F: FnOnce(&Installation) -> StoredResponse>(&mut self, mutation: &Mutation, new: &NewInstallation, respond: F) -> Result<Outcome<Installation>, InstallationError>` | signer is an `active` member; id well formed and unused; schedule 0 or 300–604800; application `approved`. Bound to `installation.created` + the signer's membership and generation. The row is in the signer's generation with no key | `installation.created` (actor the member) | `MemberNotActive`, `InvalidId`, `AlreadyExists`, `InvalidSchedule`, `UnknownApplication`, `ApplicationUnavailable { state }` (→ 409 `application_unavailable`), `OperationConflict` |
| `attach_installation_key(&mut self, id: &str, key: &InstallationKey, offered: &[OfferedContainer], now: UnixTime) -> Result<KeyAttached, InstallationError>` | `pending_consent` with no key; public key unused; owner exists in the installation's generation; 1–8 distinct containers. One transaction: `app_pk`, `app_key` row (disabled, rev 1), grant rows `offered` in the order given. If the owner is suspended, the key also gets `suspension` | `key.created` (actor `system`, detail `grant_offered` = paths) | `UnknownInstallation`, `InvalidTransition { from }`, `KeyAlreadyAttached`, `KeyExists`, `MemberNotActive`, `InvalidGrant` |
| `installations_without_key(&self) -> Result<Vec<Installation>, DatabaseError>` | `pending_consent` with no key: what a restart finishes | — | — |
| `consent_installation<C: FnOnce(&[GrantRecord]) -> [u8; 32], F: FnOnce(&Consented) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, consent: &Consent, combine: C, respond: F) -> Result<Outcome<Consented>, InstallationError>` | signer is the owner, `active` in the installation's generation; `pending_consent`; key and grant rows present; `combine(rows in manifest order) == consent.grant_sha256` (constant-time compare). Bound to `consent.recorded` + `installation:{id}`. Effects: `active`, `activated_at`, request and event stored verbatim, rows `consented`, key enabled at next rev if its reason set is empty | `consent.recorded`, `key.enabled` | `UnknownInstallation`, `NotOwner`, `MemberNotActive`, `InvalidTransition { from }`, `KeyMissing`, `GrantMismatch`, `OperationConflict` |
| `withdraw_installation<F: FnOnce(&Withdrawn) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, respond: F) -> Result<Outcome<Withdrawn>, InstallationError>` | owner, `active` in the generation; `pending_consent` or `active`. Bound to `installation.withdrawn` + `installation:{id}`. Effects: `withdrawn`; key (if any, undestroyed) gains `withdrawal`; current leases revoked; `pending`/`running` jobs cancelled; `offered`/`consented` rows → `withdrawn` (the cleanup list) | `key.disabled` (reason `withdrawal`), `lease.revoked`, `job.cancelled`, `installation.withdrawn` (detail `cleanup_pending`) | `UnknownInstallation`, `NotOwner`, `MemberNotActive`, `InvalidTransition { from }`, `OperationConflict` |
| `report_cleanup<F: FnOnce(&CleanupRecorded) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, report: &CleanupReport, respond: F) -> Result<Outcome<CleanupRecorded>, InstallationError>` | owner, `active` (so refused while suspended); installation `withdrawn`; every named container is one of its rows; at least one named row is `withdrawn`. Bound to `grant.cleanup_reported` + `installation:{id}`. Stores the event per row | `grant.cleanup_reported` (`reported`, `cleanup_pending`) | `UnknownInstallation`, `NotOwner`, `MemberNotActive`, `InvalidTransition { from }`, `UnknownContainer { path }`, `NothingToReport` |
| `resume_installation_after_restore<F: FnOnce(&Resumed) -> StoredResponse>(&mut self, mutation: &Mutation, id: &str, respond: F) -> Result<Outcome<Resumed>, InstallationError>` | owner, `active` in the generation; installation `active`; key holds `restore`. Removes `restore` only; enables when the set empties. Bound to `installation.resumed` + `installation:{id}` | `installation.resumed`, `key.enabled` when enabled | `UnknownInstallation`, `NotOwner`, `MemberNotActive`, `InvalidTransition { from }`, `KeyMissing`, `NotRestored` |
| `installation_operation_response(&self, mutation: &Mutation, target: InstallationTarget<'_>, action: &str) -> Result<Option<StoredResponse>, InstallationError>` | read-only replay lookup, bound as the operation binds it (`run` uses `Installation(id)` with `action::JOB_CREATED`) | — | `OperationConflict` |
| `installation(&self, id: &str) -> Result<Option<Installation>, DatabaseError>` | read | — | — |
| `installations_of(&self, owner: DidNostr, generation: u64) -> Result<Vec<Installation>, DatabaseError>` | the owner's list; pass the member's current generation | — | — |
| `installations(&self) -> Result<Vec<Installation>, DatabaseError>` | all | — | — |
| `scheduled_installations(&self) -> Result<Vec<Installation>, DatabaseError>` | `active`, schedule > 0, owner `active` in the generation, application not `disabled` | — | — |
| `grant_records(&self, id: &str) -> Result<Vec<GrantRecord>, DatabaseError>` | manifest order | — | — |
| `consent_record(&self, id: &str) -> Result<Option<ConsentRecord>, DatabaseError>` | verbatim consent | — | — |
| `installation_summary(&self, id: &str) -> Result<Option<InstallationSummary>, DatabaseError>` | one | — | — |
| `installation_summaries(&self) -> Result<Vec<InstallationSummary>, DatabaseError>` | admin `GET /api/v1/installations` and `verify-restore` (owner, state, key reasons via `key.reasons()`, job counts, grant state) | — | — |

### Jobs

| Method | Guard | Audit | On guard failure |
|---|---|---|---|
| `create_job(&mut self, new: &NewJob, generation: u64, actor: Actor, now: UnixTime) -> Result<JobCreate, JobError>` | installation exists, `active`, in `generation`, owner `active` in it. An existing job for the period → `Existing`, nothing written | `job.created` | `UnknownInstallation`, `GenerationMismatch`, `InstallationNotActive { state }`, `MemberNotActive`, `InvalidId`, `JobExists` (id used) |
| `run_installation<F: FnOnce(&JobCreate) -> StoredResponse>(&mut self, mutation: &Mutation, new: &NewJob, respond: F) -> Result<Outcome<JobCreate>, JobError>` | the member's `run`: signer is the owner; installation `active`; owner `active`. Bound to `job.created` + `installation:{id}` (the period is in the body digest). `Existing` writes no audit record but stores the response | `job.created` (only when created) | `UnknownInstallation`, `NotOwner`, `InstallationNotActive`, `MemberNotActive`, `InvalidId`, `JobExists`, `OperationConflict` |
| `skip_periods(&mut self, skips: &[NewJob], generation: u64, now: UnixTime) -> Result<Vec<Job>, JobError>` | per entry: no job → new `skipped` job; `pending` job that never had a lease → `skipped`; otherwise left. All-or-nothing | `job.skipped` | as `create_job` |
| `job(&self, id: &str) -> Result<Option<Job>, DatabaseError>` | read | — | — |
| `jobs_of(&self, installation: &str) -> Result<Vec<Job>, DatabaseError>` | newest period first | — | — |
| `pending_jobs_of(&self, installation: &str) -> Result<Vec<Job>, DatabaseError>` | oldest first | — | — |
| `last_period(&self, installation: &str) -> Result<Option<u64>, DatabaseError>` | highest period with a job, any state: the scheduler's "last seen" | — | — |
| `eligible_jobs(&self, now: UnixTime, limit: usize) -> Result<Vec<Job>, DatabaseError>` | `pending`, eligible at `now`, attempts < 3, installation `active` in the job's generation, owner `active`, key enabled, application not `disabled`; oldest first. The claim re-checks it all | — | — |

### Leases

| Method | Guard | Audit | On guard failure |
|---|---|---|---|
| `claim_lease(&mut self, job: &str, args: &ClaimArgs) -> Result<Lease, JobError>` | one transaction: lease id well formed and unused; job `pending`, eligible, attempts < 3; installation `active`, in the job's generation; owner `active` in it; application not `disabled`; key attached, enabled, undestroyed, not destroy-pending, same generation; `deadline > now`; current leases `< max_current` (`runner.max_concurrent_jobs`, counted here so two owners cannot race past it). Lease `claimed` with attempt = counted + 1; job `running` | `lease.claimed` (detail `deadline`, `period`) | `InvalidId`, `UnknownJob`, `JobNotPending { state }`, `AttemptsExhausted`, `NotYetEligible { at }`, `InstallationNotActive`, `GenerationMismatch`, `MemberNotActive`, `ApplicationDisabled`, `KeyNotEnabled`, `InvalidDeadline`, `AtCapacity { current }`, `LeaseExists` |
| `start_lease(&mut self, lease: &str, container_name: &str, now: UnixTime) -> Result<Lease, JobError>` | lease `claimed`, job `running`, owner `active` in the lease's generation. Stores the container name; counts the attempt | `lease.started` (detail `container`) | `UnknownLease`, `LeaseNotCurrent { state }`, `JobNotRunning { state }`, `MemberNotActive` |
| `record_result<F: FnOnce(&Job) -> Vec<u8>>(&mut self, lease: &str, result: &JobResult, body_sha256: [u8; 32], now: UnixTime, respond: F) -> Result<ResultOutcome, JobError>` | (1) lease already holds a result: same `body_sha256` → `Identical(stored ack)`, different → `Conflict`, both write nothing and do not call `respond`; (2) result fields inconsistent with outcome → `InvalidResult`; (3) lease not `started`, job not `running` or lease generation ≠ owner's → `Conflict`, nothing written; (4) else lease `ended` with the body hash and ack, job → `ResultKind::job_state()` | `job.succeeded` / `job.conflict` / `lease.ended` + `job.failed` (detail: lease, attempt, outcome, resource, sha256, length; never the body or body hash) | `UnknownLease`, `InvalidResult`; refusals are `Ok(Conflict)` |
| `end_lease_without_result(&mut self, lease: &str, exit_code: Option<i64>, now: UnixTime) -> Result<Job, JobError>` | lease `started`, job `running`. Lease `ended`; job `pending` with `next_eligible_at` now+30 s (after attempt 1) or +120 s (after attempt 2), or `failed` at 3 | `lease.ended` (`exit_code`), `job.failed` when final | `UnknownLease`, `LeaseNotCurrent`, `JobNotRunning` |
| `expire_lease(&mut self, lease: &str, cause: ExpiryCause, now: UnixTime) -> Result<Job, JobError>` | `Deadline`: lease `claimed`/`started` and `now >= deadline`. `ClaimLost { container_started }`: lease `claimed` only; counts the attempt in the same transaction when `container_started`. Job `running` → `pending` (backoff) or `failed` | `lease.expired` (`cause`, `counted`), `job.failed` when final | `UnknownLease`, `LeaseNotCurrent`, `JobNotRunning`, `DeadlineNotReached { deadline }` |
| `expire_leases_after_restore(&mut self, now: UnixTime, operation_id: &str) -> Result<Vec<LeaseRef>, DatabaseError>` | every current lease → `expired`, job → `pending`/`failed` by counted attempts; actor `operator`; a second call writes nothing | `lease.expired` (`cause = restore`, `operation_id`), `job.failed` when final | — |
| `lease(&self, id: &str) -> Result<Option<Lease>, DatabaseError>` | read | — | — |
| `leases_of_job(&self, job: &str) -> Result<Vec<Lease>, DatabaseError>` | oldest first | — | — |
| `current_leases(&self) -> Result<Vec<Lease>, DatabaseError>` | `claimed`/`started` | — | — |
| `current_leases_of(&self, owner: DidNostr) -> Result<Vec<Lease>, DatabaseError>` | the owner's current | — | — |
| `current_lease_count(&self) -> Result<u64, DatabaseError>` | for readiness; the claim counts again itself | — | — |
| `leases_past_deadline(&self, now: UnixTime) -> Result<Vec<Lease>, DatabaseError>` | current with `deadline <= now` | — | — |
| `lease_view(&self, ended_since: UnixTime) -> Result<Vec<LeaseViewEntry>, DatabaseError>` | plan Q13: current leases plus `ended` leases with `ended_at >= ended_since` (pass `now − 300 s`), with `app_pk` and the manifest joined. Revoked and expired leases leave at once. The controller reads `containers` and `max_body_bytes` from `manifest_json` | — | — |
| `lease_launchable(&self, lease: &str) -> Result<bool, DatabaseError>` | lease `claimed`, job `running`, installation `active` in its generation, owner `active`, key enabled, application not `disabled`: the re-check under the owner lock before the window opens and before `started` | — | — |

### Changes to existing methods (signatures unchanged)

| Method | Added, in its existing transaction |
|---|---|
| `suspend_member` | after the keys gain `suspension`: every current lease of the member revoked, every `pending`/`running` job cancelled (`lease.revoked`, `job.cancelled`, `cause = suspension`, the suspend's operation ID) |
| `resume_member` | unchanged, except that the key resume (`resume_member_keys`) no longer enables a key whose installation exists and is not `active` (E3b.26; see "Decisions") |
| `remove_member` | after the keys are marked for destruction: anything still current revoked and its jobs cancelled (`cause = removal`); every `pending_consent` or `active` installation of the member's generation → `removed` (`installation.removed`, detail `key`) |

The controller learns what suspend or remove revoked by reading `current_leases_of(owner)` (empty afterwards) and stopping the owner's containers. It does not need a return value.

---

## Decisions I took

1. **Grant rows are written at key attachment, not at create.** The offered Turtle names the application key's `did:nostr`, which exists only after the signer makes the key. So `create_installation` writes the row with no key (intent first, D06), and `attach_installation_key` writes `app_pk`, the `app_key` row and the grant rows in one transaction.
   - The plan's `NewInstallation { …, offered }` would have needed the key before the intent.
   - The contract records the offer "(in `installation.created`)"; here it is recorded in `key.created`, as detail `grant_offered`.
2. **The create answer is rebuilt on replay.** `create_installation`'s stored response is whatever `respond` returns at the intent commit, before the key exists. I recommend that the controller store the installation ID there, and on a replay build the full answer (`app_did`, `grant`) from `installation()` and `grant_records()`, after finishing the attach if the row has no key.
3. **The combined offered hash has one definition.** `consent_installation` takes `combine: FnOnce(&[GrantRecord]) -> [u8; 32]`, applied to the rows in manifest order (insertion order, `ORDER BY rowid`) inside the transaction. The controller passes node-core's combiner, so the store holds no copy of Q11's joining rule.
4. **`count_started_attempt` is folded into `expire_lease(ClaimLost { container_started: true })`.** Counting and expiring in two transactions could count one attempt twice after a crash between them. One transaction cannot. A `claimed` lease is never resumed after a restart, so it is always expired.
5. **`not_granted` fails the job at once**, like `insufficient_storage`: another attempt with the same grant cannot succeed. The contract is silent.
6. **Retry delay for an expiry that did not count:** 30 s, the same as after the first attempt.
7. **Application disable cancels the application's `pending` jobs too,** not only the jobs of revoked leases. `disabled` is terminal, so they could never run.
8. **Removal leaves `withdrawn` installations `withdrawn`.** The table says "any → `removed`", but `withdrawn` is terminal. Only `pending_consent` and `active` move. Grant rows are left as they are: nothing is inferred about an ACL.
9. **A result for a `claimed` lease is `Conflict`.** The contract's transition starts from `started`.
10. **The identical-resubmission check comes before validation,** so a stored result is always answered byte for byte.
11. **Withdrawal and cleanup require the owner to be `active`** in the installation's generation. The gate already refuses a suspended member's tenant routes. The store refuses too, so E3b.24's "refused while suspended" holds at the store.
12. **A key attached while its owner is suspended gets `suspension` at once,** as suspension gave every key the owner had.
13. **`installation.resumed` is a new action name.** It records the owner's resume after a restore, which the key rule says "covers" a removed reason. Every `POST` also needs an action to bind its operation ID to.
14. **`run` on an existing period stores the replay row but writes no audit record:** nothing changed.
15. **`max_concurrent_jobs` is a claim argument (`ClaimArgs::max_current`), counted in the claim transaction.** Owner locks do not serialise claims across owners; `BEGIN IMMEDIATE` does.
16. **The lease view lists only `ended` leases within the window,** not revoked or expired ones. Only an `ended` lease can hold a result to resubmit.
17. **Key helpers added in `app_key.rs`:** `insert_key_in`, `add_reason_in` (the `application` and `withdrawal` paths), `enable_if_clear_in` (consent) and `clear_restore_in` (resume after restore), all `pub(crate)`. Also the one-line E3b.26 fix to `resume_member_keys`, and `fetch_app_key` made `pub(crate)`. Two of these go beyond "the application and withdrawal reason paths": the consent and restore helpers, and the resume fix. See "Needs the lead".

---

## Expectations

Mutations marked † were run and reverted by hand: each made its test fail, and the suite passed again after the revert. Unmarked mutations are what the assertions are written to catch; they were **not** run.

| ID | Tests | Mutation that fails it |
|---|---|---|
| E3b.18 (store half) | `jobs::e3b_18_one_result_one_job_succeeded` | † `record_result` ignoring the stored body hash (re-records the resubmission): the test fails on the second `job.succeeded` and the changed snapshot |
| E3b.19 | `jobs::e3b_19_claim_guards_write_nothing`, `e3b_19_claim_refuses_disabled_key_and_application`, `e3b_19_three_attempts_with_backoff`, `e3b_19_expiry_and_lost_claims`, `e3b_19_insufficient_storage_fails_at_once` | † claim without the capacity check (`AtCapacity` not returned); † an early `Deadline` expiry that writes and commits an audit record (snapshot differs); a backoff of 0 s fails the `next_eligible_at` asserts |
| E3b.20 (store half) | `jobs::e3b_20_one_job_per_period_and_skips`, `e3b_20_skip_is_all_or_nothing_and_run_needs_an_active_installation`, `e3b_20_scheduled_installations` | dropping the existing-period lookup creates a second job (`UNIQUE` error) and fails the test; committing per entry in `skip_periods` leaves the first entry's row and fails the snapshot |
| E3b.24 (store half) | `catalogue::e3b_24_withdrawal_records_cleanup_pending_until_reported` | removing the `MemberNotActive` check from `require_owner` lets cleanup run while suspended |
| E3b.25 (store half) | `catalogue::e3b_25_suspension_revokes_leases_and_cancels_pending_jobs` | † `suspend_member` without `revoke_and_cancel`: the lease stays `claimed` |
| E3b.26 (store half) | `catalogue::e3b_26_resume_enables_only_keys_disabled_only_by_the_suspension` | † removing the installation-active condition from `resume_member_keys`: the never-consented key is enabled |
| E3b.27 (store half) | `catalogue::e3b_27_removal_marks_installations_removed` | `remove_member` without `remove_member_installations` |
| E3b.30 (store half) | `catalogue::e3b_30_application_transitions_are_audited_and_failed_guards_write_nothing`, `e3b_30_application_disable_disables_keys_revokes_leases_and_cancels_jobs`, `e3b_30_installation_create_attach_consent_are_guarded_and_audited`, `e3b_30_withdrawal_before_the_key_is_attached`; `jobs::e3b_30_audit_holds_no_secret_or_body` (and every snapshot check in the other rows) | † a consent that writes the grant rows and **commits** on a hash mismatch fails the snapshot comparison. The same write without the commit does **not** fail the test, because the refusal rolls the transaction back; that rollback is the mechanism E3b.30 relies on. Putting the secret hash into the `lease.claimed` detail fails the secret search |
| E3b.18 (restore half: "leases expire", contract Q35) | `jobs::e3b_18_restore_expires_current_leases` | expiring without the job requeue leaves the job `running` |
| E3b.4a (store half) | `catalogue::e3b_4a_resume_after_restore_removes_restore_only` | dropping the `active` check lets a withdrawn installation resume |
| E3b.12 (store half: the view's content, plan Q13) | `jobs::e3b_12_lease_view_lists_current_and_recently_ended` | dropping the `ended_at >= ?` bound lists the old lease |

"A failed guard writes nothing" is checked by `catalogue::snapshot`. It is a full dump of `application`, `installation`, `grant_record`, `app_key`, `job`, `lease`, `member`, `request` and `audit`, compared before and after every refusal, not only the audit length.

## Check results

All runs with `CARGO_TARGET_DIR` set to the store's own target directory, and `--locked` (it succeeded; the lock was not in flux for this crate).

- `cargo fmt -p stratum-store -- --check`: clean.
- `cargo clippy -p stratum-store --all-targets --locked -- -D warnings`: clean.
- `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-store --no-deps --locked`: clean.
- `cargo test -p stratum-store --locked --no-fail-fast`: unit 11 passed; acceptance 153 passed (132 earlier tests plus 21 new); permissions 1 + 1 passed; doc tests 6 passed; 0 failed.

## Not done

- Nothing in my part is unfinished.
- Not run: any controller or end-to-end test. The controller does not call the new methods yet. The signatures of `suspend_member`, `resume_member` and `remove_member` are unchanged.

## Needs the lead

1. **Restore call (controller, `src/restore.rs`, `finish_staged_store`).** Add `store.expire_leases_after_restore(now, &restore_id)` right after `mark_all_app_keys_restored_with_operation(now, &restore_id)`. Without it, a restored store keeps `claimed` and `started` leases. Not blocking wave 0.
2. **`app_key.rs` beyond the assigned paths.** Please confirm or reassign:
   - `enable_if_clear_in` (consent) and `clear_restore_in` (resume after restore): new `pub(crate)` helpers.
   - The E3b.26 fix in `resume_member_keys`. Before it, a resume enabled a `pending_consent` installation's never-consented key whose only reason was `suspension`; the regression test is `e3b_26_…`.
3. **Controller mapping (wave 0, whoever wires the controller).**
   - Pass node-core's combined hash as `combine` to `consent_installation`. Concretely: map each `GrantRecord` to `stratum_node_core::grant::OfferedContainer` and take the `sha256` of `OfferedGrant::from_containers(..)`. Node-core joins with one blank line, which matches the rule the store's tests use.
   - Map the store's enums to node-core's.
   - Map `JobError` / `InstallationError` / `ApplicationError` variants to wire codes: `ApplicationUnavailable` → 409 `application_unavailable`; `NotOwner` → 403; `ResultOutcome::Conflict` and `JobError::UnknownLease` → 409 on `POST /internal/v1/results`.
4. **Store `Cargo.toml`.** Engineer 0a added `stratum-work-wire` to the store's dependencies. The store does not use it; `--locked` still passes. Drop it unless a later wave needs it.
5. **Plan text.** §3.7's `NewInstallation { …, offered }` and `count_started_attempt` differ from what was built (Decisions 1 and 4). The plan or the controller engineers' briefs should point at this report.
