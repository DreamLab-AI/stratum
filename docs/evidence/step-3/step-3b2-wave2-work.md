# Step 3b-2, wave 2: the work stack end to end

Date: 2026-12-05. Contract: `docs/expectations/step-3b.md` revision 2. Plan: `docs/evidence/step-3/step-3b2-plan.md` §5.3, §6. Harness: `docs/evidence/step-3/step-3b2-wave1-fake.md`.

Status: **done, except one blocked item.**

- `WorkStack` runs every real binary together: `stratumd`, `stratum-gate`, `stratum-signer`, the pod server, `stratum-pod-proxy`, and `stratum-runner` on `stratum-fake-docker`, with `stratum-report` and `stratum-probe` as the job processes. The whole-stack harness test is no longer ignored and passes.
- Nine work scenarios run through the real client. Eight run by default; the ninth waits on the real clock and is ignored by default.
- A reusable secret search covers lease secrets, signer keys, the pod admin key and client keys. A separate search checks that no report body appears outside the pods.
- **One product bug was found and fixed: a node deployed with the work flags could never be claimed.** The fix is three lines in `crates/stratum-controller/src/readiness_work.rs`, a file the integration engineer owns (Disagreements, row 1).
- **One cross-owner coupling in the runner is reported, not fixed** (Needs the lead 2).
- **Blocked: `stratumd` has no test clock.** So "the schedule fires on the test clock" is covered by a real-clock test instead. It passed once in 225 s and is `#[ignore]`d by default (Needs the lead 1).

---

## What other crates see (the harness the enforce and restore engineers use)

All in `crates/stratum-e2e/tests/e2e/support/`.

**`stack.rs`**
```rust
impl Dirs { pub(crate) fn root(&self) -> &Path; }                    // the node's temporary root
impl Run  { pub(crate) fn error_code(&self) -> String; }             // `error.code` of a --json refusal (stderr)
impl Stack {
    pub(crate) fn start_unclaimed_with_controller_args(args: Vec<OsString>) -> Self;
    pub(crate) fn claim_fresh(&mut self, sets: &[&str]);            // origin, backup dir, sets; waits ready
}
```

**`work.rs`**, in addition to wave 1's API:
```rust
impl WorkDirs { pub(crate) fn root(&self) -> &Path; }
pub(crate) fn result_of(json: &Value) -> Value;                     // unwraps a mutation's {"operation_id","result"}
impl WorkStack {
    pub(crate) fn unclaimed_with(images: Vec<JobImage>) -> Self;    // every part up, node unclaimed
    // fresh / fresh_with are now unclaimed_with + node.claim_fresh(sets)
    pub(crate) fn as_member(&self, &Tenant, &[&str]) -> Run;        // through the gate; output kept for the searches
    pub(crate) fn as_admin(&self, &[&str]) -> Run;                  // loopback; output kept
    pub(crate) fn as_admin_member(&self, &[&str]) -> Run;           // the administrator's key on a tenant route
    pub(crate) fn member(&self, name, input: &[u8]) -> Tenant;      // admitted; reports-input/in.txt written
    pub(crate) fn install(&self, &Tenant, application, extra: &[&str]) -> Value; // `app install --yes`; asserts consented and active
    pub(crate) fn show_installation(&self, &Tenant, installation) -> Value;
    pub(crate) fn run_period(&self, &Tenant, installation, period: u64) -> Value; // `app run --period n --yes` → {job, state}
    pub(crate) fn jobs(&self, &Tenant, installation) -> Vec<Value>; // `app jobs`
    pub(crate) fn wait_job(&self, &Tenant, installation, period, timeout, done: impl Fn(&Value) -> bool) -> Value;
    pub(crate) fn audit(&self) -> Vec<(String, BTreeMap<String, String>)>; // live store, read-only
    pub(crate) fn audited(&self, action, needle) -> usize;          // records of `action` whose details mention `needle`
    pub(crate) fn hold_starts(&self);                               // the next start waits at `start_after`
    pub(crate) fn held_secret(&self) -> String;                     // the held container's lease secret; then releases
    pub(crate) fn running_secrets(&self, n, marker: &str) -> Vec<String>; // n containers running together, each with `marker` on stderr
    pub(crate) fn assert_no_secret_anywhere(&self, secrets: &[&str]);          // E3b.30
    pub(crate) fn assert_no_report_body_outside_pods(&self, bodies: &[&[u8]]); // E3b.30
}
```

**Getting a lease secret.** Either call `hold_starts()` then `held_secret()` for one job, or use `running_secrets(n, "paused")` for jobs that run together. The second form needs each pod to hold the report's pause file, `reports-input/stratum-report.pause`. Both read the secret from the fake engine's inspect answer (`Config.Env`, which the contract's trust boundary says the runner can read). The secret never leaves the test process, and every failure message names a secret by index, never by value.

**Do not hold more than one start at a time across owners.** The controller's exit poll takes an unscoped list every 2 s, and the runner's all-owners lock then holds every later create back until the held one finishes (Needs the lead 2). For overlapping jobs, use the pause file.

**`assert_no_secret_anywhere`** searches for:

- each lease secret given;
- every key in the signer's keystore (the node key and every application key);
- the controller's pod admin key (`control/admin-key`);
- every client key in the node's work directory (the members' and the administrator's `*.nsec`, decoded).

Each is tried as the `nsec` text and in six encodings of its bytes: raw, lower and upper hex, base64, base64url, and base64 of the hex.

The haystacks are:

- every log of every part and instance;
- every job's output;
- the fake engine's request record;
- every client run made through the helpers above, answers and error bodies included;
- every audit record;
- every file under the node's root and the work stack's root. That covers the store and its WAL, run, control, pod data, backups, logs, the lease bridge, the engine state and the cgroup files.

Only the files that legitimately hold a key are skipped: the keystore, `control/admin-key` and `*.nsec`. Every hit is named.

**`assert_no_report_body_outside_pods`** searches the logs, the engine record, the client runs and the audit for each result body. It leaves out the pod data, where the body legitimately lives.

## Disagreements found

| # | Disagreement | Side that was wrong | Contract sentence | Fix | Test |
|---|---|---|---|---|---|
| 1 | **On a node started with `--runner-socket` and `--proxy-socket-dir`, `/readyz` answers `degraded` before the claim.** So `stratum setup` refuses it for ever. Before the claim the controller itself refuses every lease-view poll: `api/proxy.rs` answers 503 because there is no canonical origin, and `visit.answered` never runs. `readiness_work::respond` then counts the proxy as unreachable and overwrites `unconfigured` with `degraded`. Production Compose gives `node` both flags from first boot (plan §3.10) | **Controller** (`readiness_work.rs`) | E3b.35a: "the node is `degraded` if any is unreachable". The proxy is reachable here; the controller refuses it. Step 1's setup claims only an `unconfigured` node | **Edit to an integration-owned file**, re-read immediately before editing: `crates/stratum-controller/src/readiness_work.rs`, `respond`. An unreachable proxy no longer degrades a body whose `status` is `unconfigured`. The runner check is unchanged: the runner is reachable before the claim, and an unreachable signer already degrades an unconfigured node. `api/proxy.rs` was left alone, because recording an answer on the 503 would move `last_answer`, which feeds the 310 s fallback | `e3b_35a_a_node_with_work_flags_is_unconfigured_until_claimed_then_ready` (failed before the fix; M6) |
| 2 | `WorkStack` started the runner and the proxy after the claim, so an unreachable runner still degraded the unconfigured node | Harness (mine) | as row 1 | `start_unclaimed_with_controller_args` and `claim_fresh` split the claim out; `WorkStack::unclaimed_with` claims last. `Stack::fresh_with_controller_args` is removed (unused) | `support::work::tests::work_stack_starts_every_part_and_restarts_each_at_a_named_point` (no longer ignored) |
| 3 | `WorkStack::approve` read `state` at the top level of `stratum --json application add`, which prints `{"operation_id", "result": {…}}` | Harness (mine); the client's report shape is not contractual | — | `result_of` | the same test |

Nothing else disagreed. Install, ACL materialisation, consent, claim, the proxy holding the lease, create, the limits check, the window, `started`, the job's reads and writes through the proxy, the gate and the pod server, the result report, the exit poll and the scheduler all worked across the real binaries.

## Decisions I took

1. **Jobs are created by a manual run for a named period.** The contract names this as "how the crash tests get a fixed period", and there is no clock to drive (Needs the lead 1). The scheduled path has one real-clock test, ignored by default.
2. **E3b.19 is asserted for the first attempt only.** The next attempts are 30 s and 120 s away on the real clock. The test asserts:
   - the exit code is recorded and the job is `pending` with one attempt;
   - `next_eligible_at` is at least 20 s ahead;
   - one `lease.ended` and one claim, and no `job.failed`.
3. **`not_granted` comes from the member narrowing the grant after consent**: `reports/.acl` is rewritten to the owner only. That is the contract's cause: "the grant is missing or narrower than the manifest".
4. **"The lease view as the administrator sees it"** is read as two views, taken while a job holds a lease (its start held at the engine). No route shows the administrator the leases themselves.
   - `stratum installations`: owner, application, state, key reasons, grant, enforcement and job counts.
   - `member show`: the `authorisation`, `keys` and `work` parts.
5. **E3b.17's "at once" comes from the report's own pause file.** Both jobs read their input and then wait together. Holding both starts at the engine is not possible (Needs the lead 2).
6. **The readiness fix is keyed on the body's own `status`,** so the edit is three lines and takes no extra lock.

## Expectations

Each mutation was applied, the named test failed, and the source was restored and checked by SHA-256 against a saved copy.

| ID | Tests (`step3b2_work.rs` unless marked) | Mutation that fails them |
|---|---|---|
| E3b.35a (first boot) | `e3b_35a_a_node_with_work_flags_is_unconfigured_until_claimed_then_ready` | **M6**: the readiness fix reverted → `degraded` before the claim |
| E3b.7 (real pod) | `e3b_7_install_keeps_another_members_inherited_access_and_never_grants_control`: a root `acl:default` Read grant to B is materialised on both containers. B still reads and still cannot write, and no authorisation naming the application key has `Control` | **M5**: client `materialise` drops the inherited copies → "ACL keeps B" fails |
| E3b.8b, E3b.18 (no crash) | `e3b_8b_a_job_writes_its_result_into_the_members_pod_once_and_the_record_shows_it`: one result at `reports/<installation>-0.json`, readable by the member. Its hash and length are in the job record; it names the installation and period, has null bounds, and hashes the listing the member reads. One attempt, one `lease.claimed`, exactly one `job.succeeded`. Both searches run | **M2**: report resource without the period → resource assertion. **M3**: the proxy logs the presented secret → the search names the proxy's log |
| E3b.8b (refused by the pod server) | `e3b_8b_a_job_the_pod_server_refuses_reports_not_granted_and_fails_at_once`: `failed`, `not_granted`, one attempt, no resource, one `job.failed`, no `job.succeeded`; `app jobs` shows `not_granted`; secret search | **M1**: the report treats 403 as an error → the job goes back to `pending` with exit 1 |
| E3b.17 (routing) | `e3b_17_two_members_running_one_application_at_once_each_get_only_their_own_result`: one image, two members. Both jobs run together (both paused, both secrets read). The pod data directory holds exactly the two result files, one under each pod, each named after its own installation. Each hashes its own input. The other's result is unreadable; `app show` of the other's installation exits 12 with `forbidden`; `app list` shows only one's own. Both searches run | **M7**: the launch gives every job the pod of the first owner it launched for → B's job never succeeds. **M2** failed the earlier version of this test |
| E3b.20 | `e3b_20_a_period_runs_once_and_a_second_run_of_it_returns_the_same_job`: a second run of period 0 returns the same `succeeded` job. Period 1 is a new job with its own resource. One `job.created` and one `job.succeeded` each. **Ignored by default:** `e3b_20_a_scheduled_period_gets_one_job_when_it_ends_and_it_runs` (real clock, 300 s schedule): the job for period 0 appears only after the anchor plus 300 s and runs, with `period_start` and `period_end` the period's bounds. It is the only job, and a manual run returns it. **Run once: passed in 225 s** | **M2** fails the first (period 1 meets period 0's resource → `conflict`) |
| E3b.19 (first attempt) | `e3b_19_a_job_that_exits_non_zero_ends_its_attempt_and_backs_off` (probe `exit-with 3`) | **M4**: `FIRST_RETRY_DELAY` set to 0 → `next_eligible_at` only 2 s ahead |
| E3b.6 (administrator) | `e3b_6_the_administrator_sees_installations_and_jobs_but_no_result_and_cannot_run_one`: during the held start, `installations` shows one `running` job, no key reasons, grant `consented` and no enforcement. Afterwards it shows one `succeeded` job and no result body. The administrator's key on `app run` exits 12, and no job is created | **M8**: the summary's `running` count set to 0 → fails. The administrator's refusal comes from the gate (not a member) before the controller, so a controller mutation cannot fail that assertion |
| E3b.30 (searches) | Both searches in the scenarios above; `support::work::tests::e3b_30_the_secret_search_finds_a_planted_lease_secret_and_a_signer_key` plants three things, each found: a lease secret in the lease bridge, a signer key in base64 in a log, and the administrator's key in hex in the state directory. It also checks that the decoded `nsec` gives back the administrator's own DID | **M3** |

## Not done

1. **The schedule firing on a test clock**: there is none (Needs the lead 1). It is covered by the ignored real-clock test, which passed once.
2. **E3b.19 beyond the first attempt**, end to end. It needs 30 s and 120 s of real time, or the test clock.

## Needs the lead

1. **A test clock for `stratumd serve`.** `crates/stratum-controller/src/main.rs` builds `ServeOptions` with `SystemClock`, and nothing replaces it, so the brief's "drive the controller's test clock" has nothing to drive in the binary.
   - **What it would be:** a hidden `serve --test-clock-file <path>` with a file-backed `Clock` that reads Unix seconds and drives `monotonic()` too, as `ManualClock` does. `MonoNanos::now()` would stay real.
   - **How to gate it:**
     - (a) a `testing` cargo feature, with `stratum-e2e` building `stratumd` with it. This needs `Cargo.toml` edits.
     - (b) `#[cfg(debug_assertions)]` in `main.rs`. No `Cargo.toml` change; release images would not carry it, and the e2e suite builds debug.

     Either is a decision for you, because the clock feeds NIP-98 freshness and the 310 s fallback.
   - **What it blocks:** scheduled periods within the 20 s budget; E3b.19's later attempts; and, for the enforce and restore engineers, every wait on the 310 s fallback after a controller start and on the 30 s settle after start.
2. **The runner couples owners through its all-owners lock.** In `crates/stratum-runner/src/service.rs`, `Runner::list(None)` takes `self.all.write()`, while every owner's create holds `self.all` for reading until it finishes. Tokio's `RwLock` is fair, so:
   - an unscoped list queues behind any in-flight create;
   - every later create, of any owner, then queues behind the list.

   The controller's exit poll sends an unscoped list every 2 s while any lease is current. So a create or start that takes long for member A holds member B's create back. If that exceeds the controller's 10 s call timeout, B's create becomes "outcome unknown" and waits for its `not_after` and a later list.

   Observed here with A's start held at the engine: B's create never reached the engine, and both controller calls timed out after 10 s. The snapshot is deliberate (rule 3 needs a list with no create in flight), and with real starts of about a second it is mild. It is still a fault path where one member degrades another, and it is not in the contract. Options:
   - list per owner in the controller's poll;
   - or have the runner take the list's snapshot without excluding creates of owners it has already listed.
3. **Please review my edit to `crates/stratum-controller/src/readiness_work.rs`** (`respond`, three lines plus documentation; Disagreements row 1). It is the integration engineer's file.
4. **The client's `--json` report shape differs between commands.**
   - `application add` prints `{"operation_id", "result": {…}}`.
   - `app run` prints the answer's members with `operation_id` merged in.
   - `member suspend` prints the answer alone.

   This is not contractual, but scripts will trip on it.
5. FYI: `cargo fmt -p stratum-controller -- --check` reported diffs in files other engineers are editing (`src/convert.rs`, `src/lib.rs`, `src/work/enforce.rs`, `src/work/scheduler.rs`, `tests/step3b2/integration.rs`, `tests/step3b2/work.rs`). I did not touch them.
6. FYI: the shared disk filled during a mutation build (`No space left on device`). I removed my own mutation target and incremental cache; nothing else.

## Checks

Run with this wave's own target directory (`CARGO_INCREMENTAL=0` for the final runs) and `STRATUM_TEST_POD_SERVER` set to the pinned pod server.

| Command | Result |
|---|---|
| `rustfmt --edition 2021 --check` on every file I touched (`readiness_work.rs`, `step3b2_work.rs`, `support/work.rs`, `support/stack.rs`) | clean |
| `cargo clippy -p stratum-e2e -p stratum-controller --all-targets --locked -- -D warnings` | clean (exit 0) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p stratum-controller --no-deps` | clean |
| `cargo test -p stratum-controller --locked --no-fail-fast` (after the readiness edit) | unit 94, acceptance 87, real_pod 2, step2 90 (1 ignored), step3b2 51, doc 5 (1 ignored): all passed, 0 failed |
| `cargo test -p stratum-e2e --locked --no-fail-fast`, final run 1 | 88 passed, 0 failed, 2 ignored (E3b.11a's long run; the real-clock schedule); 3 min 29 s |
| the same, final run 2 | 88 passed, 0 failed, 2 ignored; 3 min 14 s |
| `cargo test -p stratum-e2e --locked --test e2e e3b_20_a_scheduled -- --ignored` | 1 passed, 225 s |
| Mutations M1 to M8 | each failed its tests; each source restored and checked by SHA-256 |

Each new scenario takes 4 s to 15 s on its own. Run in parallel, the work tests finish within about 25 s.
